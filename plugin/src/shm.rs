//! RAII shared memory segment for zero-copy RGB/depth transport.
//! - Windows: named section (`Local\bae_dp2_<pid>_<req_id>`) backed by the paging file.
//! - macOS: regular `0o600` file-backed `mmap(MAP_SHARED)` unlinked on drop.

#[cfg(windows)]
use std::ffi::c_void;
use std::ptr;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
};

pub fn alloc_shm_name(req_id: u64) -> String {
    #[cfg(windows)]
    {
        format!("Local\\bae_dp2_{}_{}", std::process::id(), req_id)
    }
    #[cfg(target_os = "macos")]
    {
        let dir = crate::log::app_data_dir()
            .map(|d| d.join("shm"))
            .unwrap_or_else(std::env::temp_dir);
        let _ = std::fs::create_dir_all(&dir);
        let base = std::fs::canonicalize(&dir).unwrap_or(dir);
        base.join(format!("bae_dp2_{}_{}.shm", std::process::id(), req_id))
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::env::temp_dir()
            .join(format!("bae_dp2_{}_{}.shm", std::process::id(), req_id))
            .to_string_lossy()
            .into_owned()
    }
}

pub struct SharedBuffer {
    pub size: usize,
    #[cfg(windows)]
    handle: HANDLE,
    #[cfg(target_os = "macos")]
    unlink_path: std::ffi::CString,
    ptr: *mut u8,
}

impl SharedBuffer {
    #[cfg(windows)]
    pub fn create(name: &str, size: usize) -> Result<Self, String> {
        if size == 0 {
            return Err("shared memory size must be > 0".into());
        }
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let size_high = ((size as u64) >> 32) as u32;
        let size_low = (size as u64 & 0xFFFF_FFFF) as u32;
        // SAFETY: Valid UTF-16 name and paging-file backed section parameters.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                size_high,
                size_low,
                wide.as_ptr(),
            )
        };
        if handle.is_null() {
            return Err(format!(
                "CreateFileMappingW failed for `{name}`: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: Valid handle created above with PAGE_READWRITE and requested size.
        let view: MEMORY_MAPPED_VIEW_ADDRESS =
            unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size) };
        if view.Value.is_null() {
            let err = std::io::Error::last_os_error();
            // SAFETY: Closing freshly created handle on failure path.
            unsafe { CloseHandle(handle) };
            return Err(format!("MapViewOfFile failed for `{name}`: {err}"));
        }
        Ok(Self {
            size,
            handle,
            ptr: view.Value.cast::<u8>(),
        })
    }

    #[cfg(target_os = "macos")]
    pub fn create(name: &str, size: usize) -> Result<Self, String> {
        use std::ffi::CString;
        use std::path::Path;

        if size == 0 {
            return Err("shared memory size must be > 0".into());
        }
        let path = Path::new(name);
        if !path.is_absolute() {
            return Err(format!("macOS SHM path must be absolute: `{name}`"));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create SHM dir failed: {e}"))?;
            if let Ok(c_dir) = CString::new(parent.to_string_lossy().as_bytes()) {
                // SAFETY: Restrict SHM parent directory to current user when we own it.
                unsafe {
                    let _ = libc::chmod(c_dir.as_ptr(), 0o700);
                }
            }
        }
        let c_path =
            CString::new(name).map_err(|_| "SHM path contains NUL byte".to_owned())?;
        // O_EXCL | O_NOFOLLOW ensures we never follow a symlink or clobber an existing file.
        // SAFETY: Valid NUL-terminated path and POSIX open flags.
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(format!(
                "open SHM file `{name}` failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        // Explicitly enforce 0o600 independent of process umask.
        // SAFETY: Valid freshly opened file descriptor.
        let _ = unsafe { libc::fchmod(fd, 0o600) };
        let size_off = libc::off_t::try_from(size)
            .map_err(|_| "shared memory size overflows off_t".to_owned())?;
        // SAFETY: Valid writable fd sized to `size`.
        if unsafe { libc::ftruncate(fd, size_off) } != 0 {
            let err = std::io::Error::last_os_error();
            unsafe {
                libc::close(fd);
                libc::unlink(c_path.as_ptr());
            }
            return Err(format!("ftruncate SHM file `{name}` failed: {err}"));
        }
        // SAFETY: Valid fd backed by `size` bytes; MAP_SHARED exposes changes to daemon.
        let mapped = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        // Closing fd after mmap keeps the mapping valid until munmap.
        unsafe { libc::close(fd) };
        if mapped == libc::MAP_FAILED || mapped.is_null() {
            let err = std::io::Error::last_os_error();
            unsafe { libc::unlink(c_path.as_ptr()) };
            return Err(format!("mmap SHM file `{name}` failed: {err}"));
        }
        Ok(Self {
            size,
            unlink_path: c_path,
            ptr: mapped.cast::<u8>(),
        })
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    pub fn create(_name: &str, _size: usize) -> Result<Self, String> {
        Err("shared memory is only implemented on Windows and macOS".into())
    }

    pub fn write_f32(&mut self, offset: usize, src: &[f32]) -> Result<(), String> {
        let byte_len = std::mem::size_of_val(src);
        let end = offset
            .checked_add(byte_len)
            .ok_or("shared memory offset overflow")?;
        if end > self.size || !offset.is_multiple_of(4) {
            return Err("shared memory write out of bounds or unaligned".into());
        }
        // SAFETY: Range checked inside mapped writable buffer; non-overlapping copy.
        unsafe {
            ptr::copy_nonoverlapping(src.as_ptr().cast::<u8>(), self.ptr.add(offset), byte_len);
        }
        Ok(())
    }

    pub fn read_f32(&self, offset: usize, count: usize) -> Result<Vec<f32>, String> {
        let byte_len = count
            .checked_mul(4)
            .ok_or("shared memory read size overflow")?;
        let end = offset
            .checked_add(byte_len)
            .ok_or("shared memory offset overflow")?;
        if end > self.size || !offset.is_multiple_of(4) {
            return Err("shared memory read out of bounds or unaligned".into());
        }
        let mut out = vec![0.0f32; count];
        // SAFETY: Range checked inside mapped buffer; copying out to owned Vec.
        unsafe {
            ptr::copy_nonoverlapping(self.ptr.add(offset), out.as_mut_ptr().cast::<u8>(), byte_len);
        }
        Ok(out)
    }
}

impl Drop for SharedBuffer {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: View and handle are owned exclusively by this struct and released once.
        unsafe {
            if !self.ptr.is_null() {
                let view = MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.ptr.cast::<c_void>(),
                };
                UnmapViewOfFile(view);
                self.ptr = ptr::null_mut();
            }
            if !self.handle.is_null() {
                CloseHandle(self.handle);
                self.handle = ptr::null_mut();
            }
        }
        #[cfg(target_os = "macos")]
        // SAFETY: Mapping and backing file path are owned exclusively and released once.
        unsafe {
            if !self.ptr.is_null() {
                libc::munmap(self.ptr.cast::<libc::c_void>(), self.size);
                self.ptr = ptr::null_mut();
            }
            let _ = libc::unlink(self.unlink_path.as_ptr());
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn macos_file_backed_shm_roundtrip_permissions_and_unlink() {
        let name = alloc_shm_name(999_991);
        let path = std::path::Path::new(&name);
        {
            let mut buf = SharedBuffer::create(&name, 256).expect("create macOS SHM");
            let meta = std::fs::metadata(path).expect("SHM file must exist before drop");
            assert!(meta.is_file());
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            assert_eq!(meta.len(), 256);

            let input = [1.25f32, -0.5, 42.0, 0.0];
            buf.write_f32(0, &input).unwrap();
            let got = buf.read_f32(0, input.len()).unwrap();
            assert_eq!(got, input);
        }
        assert!(!path.exists(), "SHM file must be unlinked on Drop");
    }
}

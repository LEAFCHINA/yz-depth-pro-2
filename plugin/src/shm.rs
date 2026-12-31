//! RAII Windows Named Shared Memory segment for zero-copy RGB/depth transport.

use std::ffi::c_void;
use std::ptr;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MapViewOfFile, MEMORY_MAPPED_VIEW_ADDRESS,
    PAGE_READWRITE, UnmapViewOfFile,
};

pub struct SharedBuffer {
    pub size: usize,
    #[cfg(windows)]
    handle: HANDLE,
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

    #[cfg(not(windows))]
    pub fn create(_name: &str, _size: usize) -> Result<Self, String> {
        Err("named shared memory is only supported on Windows".into())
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
    }
}

//! Pure-Rust pixel conversion, LRU raw-depth cache, and VFX post-processing.
//! Supports AE 8bpc (0..=255), 16bpc (0..=32768), and 32f straight ARGB worlds.

use std::collections::VecDeque;

use crate::params::{DepthMapping, FovMode, InputColorSpace, OutputMode, Params, TemporalMode};

const AE_16BIT_MAX: f32 = 32768.0;
const FINITE_SKY_METERS: f32 = 10000.0;
pub const CACHE_CAPACITY: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitDepth {
    Eight,
    Sixteen,
    Float32,
}

impl BitDepth {
    pub fn from_smart_bitdepth(bits: i16) -> Self {
        match bits {
            16 => Self::Sixteen,
            32 => Self::Float32,
            _ => Self::Eight,
        }
    }

    pub fn from_world_flags(world_flags: i32) -> Self {
        // Matches bae-aex-runner/src/host.rs:
        // ARGB128 sets PF_WorldFlag_RESERVED1 (33554432), ARGB64 sets PF_WorldFlag_DEEP (1).
        const RESERVED1: i32 = 33_554_432;
        const DEEP: i32 = 1;
        if world_flags & RESERVED1 != 0 {
            Self::Float32
        } else if world_flags & DEEP != 0 {
            Self::Sixteen
        } else {
            Self::Eight
        }
    }

    pub fn bpp(self) -> usize {
        match self {
            Self::Eight => 4,
            Self::Sixteen => 8,
            Self::Float32 => 16,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub pixels_hash: [u8; 32],
    pub width: u32,
    pub height: u32,
    pub tier: String,
    pub max_long_side: u32,
    pub temporal_mode: u8,
    pub causal_session_id: String,
    pub causal_frame_index: i64,
    pub cache_size: u32,
    pub fov_mode: u8,
    pub manual_focal_bits: u32,
}

impl CacheKey {
    pub fn build(
        rgb: &[f32],
        width: u32,
        height: u32,
        params: &Params,
        session_id: &str,
        frame_index: i64,
    ) -> Self {
        let byte_len = std::mem::size_of_val(rgb);
        // SAFETY: f32 slice has no padding and is valid for read-only byte hashing.
        let raw_bytes = unsafe { std::slice::from_raw_parts(rgb.as_ptr().cast::<u8>(), byte_len) };
        let hash = blake3::hash(raw_bytes);
        let is_causal = params.temporal_mode == TemporalMode::Causal;
        let is_manual_fov = params.fov_mode == FovMode::Manual;
        Self {
            pixels_hash: *hash.as_bytes(),
            width,
            height,
            tier: params.tier.as_str().to_owned(),
            max_long_side: params.max_long_side,
            temporal_mode: if is_causal { 1 } else { 0 },
            causal_session_id: if is_causal {
                session_id.to_owned()
            } else {
                String::new()
            },
            causal_frame_index: if is_causal { frame_index } else { 0 },
            cache_size: if is_causal { params.kv_cache_frames } else { 0 },
            fov_mode: if is_manual_fov { 1 } else { 0 },
            manual_focal_bits: if is_manual_fov {
                params.manual_focal_px.to_bits()
            } else {
                0
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct CachedDepth {
    pub inverse_depth: Vec<f32>,
    pub focal_length_px: f32,
    pub width: u32,
    pub height: u32,
}

pub struct DepthLruCache {
    capacity: usize,
    entries: VecDeque<(CacheKey, CachedDepth)>,
}

impl DepthLruCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    pub fn get(&mut self, key: &CacheKey) -> Option<CachedDepth> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(pos)?;
        let val = entry.1.clone();
        self.entries.push_back(entry);
        Some(val)
    }

    pub fn insert(&mut self, key: CacheKey, value: CachedDepth) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            self.entries.remove(pos);
        }
        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back((key, value));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[inline]
pub fn linear_to_srgb(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
fn to_display_rgb(x: f32, apply_lin_to_srgb: bool) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let clamped = x.clamp(0.0, 1.0);
    if apply_lin_to_srgb {
        linear_to_srgb(clamped)
    } else {
        clamped
    }
}

/// Unpacks an AE straight ARGB buffer into contiguous RGB `f32` in `[0.0, 1.0]`.
///
/// # Safety
/// `data` must cover `height` rows spaced by `rowbytes` bytes, each holding `width` pixels.
pub unsafe fn unpack_rgb_f32(
    data: *const u8,
    rowbytes: isize,
    width: u32,
    height: u32,
    depth: BitDepth,
    colorspace: InputColorSpace,
) -> Vec<f32> {
    let apply_lin = match colorspace {
        InputColorSpace::Auto => depth == BitDepth::Float32,
        InputColorSpace::Srgb => false,
        InputColorSpace::Linear => true,
    };
    let mut rgb = vec![0.0f32; (width as usize) * (height as usize) * 3];
    for y in 0..height as usize {
        // SAFETY: Caller guarantees row lies within valid pixel world memory.
        let row = unsafe { data.offset(y as isize * rowbytes) };
        let dst = &mut rgb[y * width as usize * 3..(y + 1) * width as usize * 3];
        match depth {
            BitDepth::Eight => {
                for x in 0..width as usize {
                    // SAFETY: ARGB u8 pixel at offset x * 4.
                    let px = unsafe { row.add(x * 4) };
                    let r = unsafe { *px.add(1) } as f32 / 255.0;
                    let g = unsafe { *px.add(2) } as f32 / 255.0;
                    let b = unsafe { *px.add(3) } as f32 / 255.0;
                    dst[x * 3] = to_display_rgb(r, apply_lin);
                    dst[x * 3 + 1] = to_display_rgb(g, apply_lin);
                    dst[x * 3 + 2] = to_display_rgb(b, apply_lin);
                }
            }
            BitDepth::Sixteen => {
                for x in 0..width as usize {
                    // SAFETY: ARGB u16 pixel (AE 0..=32768) at offset x * 8.
                    let px = unsafe { row.add(x * 8).cast::<u16>() };
                    let r = (unsafe { *px.add(1) } as f32 / AE_16BIT_MAX).clamp(0.0, 1.0);
                    let g = (unsafe { *px.add(2) } as f32 / AE_16BIT_MAX).clamp(0.0, 1.0);
                    let b = (unsafe { *px.add(3) } as f32 / AE_16BIT_MAX).clamp(0.0, 1.0);
                    dst[x * 3] = to_display_rgb(r, apply_lin);
                    dst[x * 3 + 1] = to_display_rgb(g, apply_lin);
                    dst[x * 3 + 2] = to_display_rgb(b, apply_lin);
                }
            }
            BitDepth::Float32 => {
                for x in 0..width as usize {
                    // SAFETY: ARGB f32 pixel at offset x * 16.
                    let px = unsafe { row.add(x * 16).cast::<f32>() };
                    let r = unsafe { *px.add(1) };
                    let g = unsafe { *px.add(2) };
                    let b = unsafe { *px.add(3) };
                    dst[x * 3] = to_display_rgb(r, apply_lin);
                    dst[x * 3 + 1] = to_display_rgb(g, apply_lin);
                    dst[x * 3 + 2] = to_display_rgb(b, apply_lin);
                }
            }
        }
    }
    rgb
}

/// Google Turbo colormap polynomial approximation (Anton Mikhailov, Apache-2.0).
#[inline]
pub fn turbo_colormap(x: f32) -> [f32; 3] {
    let x = if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 };
    let r = 0.135_721_38
        + x * (4.615_392_7
            + x * (-42.660_324 + x * (132.131_09 + x * (-152.942_4 + x * 59.286_38))));
    let g = 0.091_402_61
        + x * (2.194_188_4
            + x * (4.842_966_6 + x * (-14.185_033 + x * (4.277_298_5 + x * 2.829_566))));
    let b = 0.106_673_3
        + x * (12.641_946
            + x * (-60.582_05 + x * (110.362_76 + x * (-89.903_11 + x * 27.348_25))));
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

/// Maps one focal-normalized `inverse_depth` value to RGB according to `params`.
#[inline]
pub fn map_depth_pixel(
    inv_depth: f32,
    focal_length_px: f32,
    img_width: u32,
    params: &Params,
) -> [f32; 3] {
    let inv = if inv_depth.is_finite() && inv_depth > 0.0 {
        inv_depth
    } else {
        0.0
    };
    let near = params.near_clip_m.max(0.01);
    let far = params.far_clip_m.max(near + 0.001);
    let w = img_width.max(1) as f32;
    let f = if focal_length_px.is_finite() && focal_length_px > 0.0 {
        focal_length_px
    } else {
        w
    };

    match params.output_mode {
        OutputMode::RawInverseF32 => [inv, inv, inv],
        OutputMode::MetricMetersF32 => {
            let z = if inv > 0.0 {
                (f / (w * inv)).clamp(0.0, FINITE_SKY_METERS)
            } else {
                FINITE_SKY_METERS
            };
            [z, z, z]
        }
        OutputMode::Normalized | OutputMode::Turbo => {
            let mut t = match params.depth_mapping {
                DepthMapping::InverseNearWhite => {
                    let inv_near = f / (w * near);
                    let inv_far = f / (w * far);
                    let denom = (inv_near - inv_far).max(1e-7);
                    ((inv - inv_far) / denom).clamp(0.0, 1.0)
                }
                DepthMapping::LinearMetricZ => {
                    if inv <= 0.0 {
                        0.0
                    } else {
                        let z = f / (w * inv);
                        (1.0 - (z - near) / (far - near)).clamp(0.0, 1.0)
                    }
                }
            };
            if params.gamma > 0.0 && (params.gamma - 1.0).abs() > 1e-5 {
                t = t.powf(1.0 / params.gamma).clamp(0.0, 1.0);
            }
            if params.invert {
                t = 1.0 - t;
            }
            if params.output_mode == OutputMode::Turbo {
                turbo_colormap(t)
            } else {
                [t, t, t]
            }
        }
    }
}

/// Writes post-processed depth into `out_data`, aligning `output` origin against `input` origin.
///
/// # Safety
/// Both `in_data` and `out_data` must be valid buffers for the declared widths, heights,
/// rowbytes, and `depth`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn write_depth_output(
    cached: &CachedDepth,
    params: &Params,
    depth: BitDepth,
    in_data: *const u8,
    in_rowbytes: isize,
    in_origin: [i32; 2],
    out_data: *mut u8,
    out_rowbytes: isize,
    out_origin: [i32; 2],
    out_width: u32,
    out_height: u32,
) {
    let raw_norm_far = params.far_clip_m.max(params.near_clip_m + 0.001);
    for y in 0..out_height as usize {
        // SAFETY: Caller guarantees row lies within output buffer.
        let out_row = unsafe { out_data.offset(y as isize * out_rowbytes) };
        let src_y = out_origin[1] + y as i32 - in_origin[1];
        let y_ok = src_y >= 0 && (src_y as u32) < cached.height;
        let in_row = if y_ok && !in_data.is_null() {
            // SAFETY: y_ok guarantees row is within input bounds.
            unsafe { in_data.offset(src_y as isize * in_rowbytes) }
        } else {
            std::ptr::null()
        };

        for x in 0..out_width as usize {
            let src_x = out_origin[0] + x as i32 - in_origin[0];
            let in_bounds = y_ok && src_x >= 0 && (src_x as u32) < cached.width;
            let mut rgb = if in_bounds {
                let idx = (src_y as usize) * (cached.width as usize) + (src_x as usize);
                map_depth_pixel(
                    cached.inverse_depth[idx],
                    cached.focal_length_px,
                    cached.width,
                    params,
                )
            } else {
                [0.0, 0.0, 0.0]
            };

            // Clamp raw float modes only when serializing into integer 8bpc/16bpc buffers.
            if depth != BitDepth::Float32 {
                if params.output_mode == OutputMode::MetricMetersF32 {
                    for c in &mut rgb {
                        *c = (*c / raw_norm_far).clamp(0.0, 1.0);
                    }
                } else {
                    for c in &mut rgb {
                        *c = c.clamp(0.0, 1.0);
                    }
                }
            }

            match depth {
                BitDepth::Eight => {
                    let a = if params.preserve_alpha {
                        if !in_row.is_null() && in_bounds {
                            // SAFETY: Straight ARGB u8 alpha byte at offset 0.
                            unsafe { *in_row.add(src_x as usize * 4) }
                        } else {
                            0
                        }
                    } else {
                        255
                    };
                    // SAFETY: Output ARGB u8 pixel at x * 4.
                    let px = unsafe { out_row.add(x * 4) };
                    unsafe {
                        *px = a;
                        *px.add(1) = (rgb[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        *px.add(2) = (rgb[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        *px.add(3) = (rgb[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    }
                }
                BitDepth::Sixteen => {
                    let a = if params.preserve_alpha {
                        if !in_row.is_null() && in_bounds {
                            // SAFETY: Straight ARGB u16 alpha at offset 0.
                            unsafe { *in_row.add(src_x as usize * 8).cast::<u16>() }
                        } else {
                            0
                        }
                    } else {
                        32768
                    };
                    // SAFETY: Output ARGB u16 pixel (AE 0..=32768) at x * 8.
                    let px = unsafe { out_row.add(x * 8).cast::<u16>() };
                    unsafe {
                        *px = a;
                        *px.add(1) =
                            (rgb[0] * AE_16BIT_MAX + 0.5).clamp(0.0, AE_16BIT_MAX) as u16;
                        *px.add(2) =
                            (rgb[1] * AE_16BIT_MAX + 0.5).clamp(0.0, AE_16BIT_MAX) as u16;
                        *px.add(3) =
                            (rgb[2] * AE_16BIT_MAX + 0.5).clamp(0.0, AE_16BIT_MAX) as u16;
                    }
                }
                BitDepth::Float32 => {
                    let a = if params.preserve_alpha {
                        if !in_row.is_null() && in_bounds {
                            // SAFETY: Straight ARGB f32 alpha at offset 0.
                            unsafe { *in_row.add(src_x as usize * 16).cast::<f32>() }
                        } else {
                            0.0
                        }
                    } else {
                        1.0
                    };
                    // SAFETY: Output ARGB f32 pixel at x * 16.
                    let px = unsafe { out_row.add(x * 16).cast::<f32>() };
                    unsafe {
                        *px = if a.is_finite() { a } else { 0.0 };
                        *px.add(1) = if rgb[0].is_finite() { rgb[0] } else { 0.0 };
                        *px.add(2) = if rgb[1].is_finite() { rgb[1] } else { 0.0 };
                        *px.add(3) = if rgb[2].is_finite() { rgb[2] } else { 0.0 };
                    }
                }
            }
        }
    }
}

/// Copies source pixels straight through to output (graceful fallback on error).
///
/// # Safety
/// Buffers must be valid for their declared extents, rowbytes, and `depth`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn copy_passthrough(
    in_data: *const u8,
    in_rowbytes: isize,
    in_width: u32,
    in_height: u32,
    in_origin: [i32; 2],
    out_data: *mut u8,
    out_rowbytes: isize,
    out_width: u32,
    out_height: u32,
    out_origin: [i32; 2],
    depth: BitDepth,
) {
    let bpp = depth.bpp();
    for y in 0..out_height as usize {
        // SAFETY: Output row lies inside allocated output world.
        let out_row = unsafe { out_data.offset(y as isize * out_rowbytes) };
        let src_y = out_origin[1] + y as i32 - in_origin[1];
        if in_data.is_null() || src_y < 0 || (src_y as u32) >= in_height {
            // SAFETY: Zeroing transparent row inside output bounds.
            unsafe { std::ptr::write_bytes(out_row, 0, out_width as usize * bpp) };
            continue;
        }
        // SAFETY: Input row lies within valid input bounds.
        let in_row = unsafe { in_data.offset(src_y as isize * in_rowbytes) };
        for x in 0..out_width as usize {
            let src_x = out_origin[0] + x as i32 - in_origin[0];
            // SAFETY: Copying one pixel or writing transparent zero.
            unsafe {
                let dst_px = out_row.add(x * bpp);
                if src_x >= 0 && (src_x as u32) < in_width {
                    std::ptr::copy_nonoverlapping(in_row.add(src_x as usize * bpp), dst_px, bpp);
                } else {
                    std::ptr::write_bytes(dst_px, 0, bpp);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_to_srgb_endpoints_and_monotonic() {
        assert_eq!(linear_to_srgb(-0.5), 0.0);
        assert_eq!(linear_to_srgb(f32::NAN), 0.0);
        assert_eq!(linear_to_srgb(0.0), 0.0);
        assert_eq!(linear_to_srgb(1.0), 1.0);
        assert_eq!(linear_to_srgb(2.0), 1.0);
        let mid = linear_to_srgb(0.18);
        assert!((mid - 0.461_356).abs() < 1e-3);
        assert!(linear_to_srgb(0.001) < linear_to_srgb(0.01));
    }

    #[test]
    fn depth_mapping_handles_sky_near_far_gamma_invert_and_raw_f32() {
        let mut p = Params {
            near_clip_m: 1.0,
            far_clip_m: 10.0,
            ..Params::default()
        };
        let w = 1000u32;
        let f = 1000.0f32; // inv = 1/z

        // Sky (inv = 0.0) -> 0.0 normalized, FINITE_SKY_METERS in metric raw, 0.0 in raw inv.
        assert_eq!(map_depth_pixel(0.0, f, w, &p), [0.0, 0.0, 0.0]);
        assert_eq!(map_depth_pixel(1.0, f, w, &p), [1.0, 1.0, 1.0]);
        assert!((map_depth_pixel(0.55, f, w, &p)[0] - 0.5).abs() < 1e-4);

        p.invert = true;
        assert_eq!(map_depth_pixel(0.0, f, w, &p), [1.0, 1.0, 1.0]);
        assert_eq!(map_depth_pixel(1.0, f, w, &p), [0.0, 0.0, 0.0]);
        p.invert = false;

        p.depth_mapping = DepthMapping::LinearMetricZ;
        // z = 5.5m is midpoint of [1, 10]
        assert!((map_depth_pixel(1.0 / 5.5, f, w, &p)[0] - 0.5).abs() < 1e-4);
        assert_eq!(map_depth_pixel(0.0, f, w, &p), [0.0, 0.0, 0.0]);

        p.gamma = 2.0;
        let g = map_depth_pixel(1.0 / 5.5, f, w, &p)[0];
        assert!((g - 0.5f32.sqrt()).abs() < 1e-3);

        p.output_mode = OutputMode::RawInverseF32;
        assert_eq!(map_depth_pixel(0.42, f, w, &p), [0.42, 0.42, 0.42]);
        assert_eq!(map_depth_pixel(f32::NAN, f, w, &p), [0.0, 0.0, 0.0]);

        p.output_mode = OutputMode::MetricMetersF32;
        assert!((map_depth_pixel(0.25, f, w, &p)[0] - 4.0).abs() < 1e-4);
        assert_eq!(map_depth_pixel(0.0, f, w, &p), [FINITE_SKY_METERS; 3]);
    }

    #[test]
    fn turbo_stays_in_unit_range() {
        for i in 0..=100 {
            let rgb = turbo_colormap(i as f32 / 100.0);
            for c in rgb {
                assert!((0.0..=1.0).contains(&c) && c.is_finite());
            }
        }
    }

    #[test]
    fn roundtrip_16bit_ae_range_and_alpha() {
        let src: [u16; 8] = [16384, 32768, 0, 16384, 32768, 16384, 16384, 16384];
        let rgb = unsafe {
            unpack_rgb_f32(
                src.as_ptr().cast(),
                16,
                2,
                1,
                BitDepth::Sixteen,
                InputColorSpace::Auto,
            )
        };
        assert!((rgb[0] - 1.0).abs() < 1e-4);
        assert!((rgb[1] - 0.0).abs() < 1e-4);
        assert!((rgb[2] - 0.5).abs() < 1e-4);

        let cached = CachedDepth {
            inverse_depth: vec![1.0, 0.0],
            focal_length_px: 2.0,
            width: 2,
            height: 1,
        };
        let params = Params {
            near_clip_m: 1.0,
            far_clip_m: 10.0,
            preserve_alpha: true,
            ..Params::default()
        };
        let mut out = [0u16; 8];
        unsafe {
            write_depth_output(
                &cached,
                &params,
                BitDepth::Sixteen,
                src.as_ptr().cast(),
                16,
                [0, 0],
                out.as_mut_ptr().cast(),
                16,
                [0, 0],
                2,
                1,
            );
        }
        assert_eq!(out[0], 16384);
        assert_eq!(out[1], 32768);
        assert_eq!(out[4], 32768);
        assert_eq!(out[5], 0);
    }

    #[test]
    fn turbo_argb_channel_order_padded_stride_and_roi_origin() {
        // 3x2 input with padded stride (8bpc: 12B used + 4B padding = 16B/row).
        let in_stride = 16usize;
        let mut in8 = vec![0u8; in_stride * 2];
        // Pixel (1, 1) -> alpha = 123, RGB arbitrary.
        let p11 = in_stride + 4;
        in8[p11] = 123;
        in8[p11 + 1] = 10;
        in8[p11 + 2] = 20;
        in8[p11 + 3] = 30;

        let cached = CachedDepth {
            inverse_depth: vec![
                0.0, 0.0, 0.0, // row 0
                0.0, 0.7, 0.0, // row 1 (pixel (1,1) = 0.7)
            ],
            focal_length_px: 3.0,
            width: 3,
            height: 2,
        };
        let params = Params {
            output_mode: OutputMode::Turbo,
            near_clip_m: 1.0,
            far_clip_m: 10.0,
            preserve_alpha: true,
            ..Params::default()
        };
        let expected_t = map_depth_pixel(0.7, 3.0, 3, &params);
        // Confirm test actually distinguishes R, G, and B channels.
        assert!((expected_t[0] - expected_t[1]).abs() > 0.05);
        assert!((expected_t[1] - expected_t[2]).abs() > 0.05);

        // 8bpc output ROI 1x1 at origin (1, 1) with padded stride (16B).
        let mut out8 = vec![0xEEu8; 16];
        unsafe {
            write_depth_output(
                &cached,
                &params,
                BitDepth::Eight,
                in8.as_ptr(),
                in_stride as isize,
                [0, 0],
                out8.as_mut_ptr(),
                16,
                [1, 1],
                1,
                1,
            );
        }
        assert_eq!(out8[0], 123, "A channel");
        assert_eq!(out8[1], (expected_t[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8, "R channel");
        assert_eq!(out8[2], (expected_t[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8, "G channel");
        assert_eq!(out8[3], (expected_t[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8, "B channel");
        assert_eq!(out8[4], 0xEE, "padding untouched");

        // 32f straight ARGB with padded stride (64B/row) and ROI origin offset.
        let mut in32 = [0.0f32; 16 * 2]; // 4 f32/px * 3 = 12 + 4 pad per row
        in32[16 + 4] = 0.75; // alpha at (1, 1)
        let mut out32 = vec![-1.0f32; 8];
        unsafe {
            write_depth_output(
                &cached,
                &params,
                BitDepth::Float32,
                in32.as_ptr().cast(),
                (16 * 4) as isize,
                [0, 0],
                out32.as_mut_ptr().cast(),
                32,
                [1, 1],
                1,
                1,
            );
        }
        assert!((out32[0] - 0.75).abs() < 1e-6, "A channel");
        assert!((out32[1] - expected_t[0]).abs() < 1e-6, "R channel");
        assert!((out32[2] - expected_t[1]).abs() < 1e-6, "G channel");
        assert!((out32[3] - expected_t[2]).abs() < 1e-6, "B channel");
        assert_eq!(out32[4], -1.0, "padding untouched");
    }

    #[test]
    fn lru_cache_evicts_oldest_and_ignores_postprocess_params() {
        let mut cache = DepthLruCache::new(2);
        let rgb = [0.1f32, 0.2, 0.3];
        let mut p1 = Params::default();
        let mut p2 = p1;
        p2.gamma = 2.2;
        p2.invert = true;
        p2.output_mode = OutputMode::Turbo;
        let k1 = CacheKey::build(&rgb, 1, 1, &p1, "s1", 0);
        let k2 = CacheKey::build(&rgb, 1, 1, &p2, "s1", 99);
        assert_eq!(k1, k2, "post-process & single-mode frame index must reuse cache");

        p1.temporal_mode = TemporalMode::Causal;
        let k3 = CacheKey::build(&rgb, 1, 1, &p1, "s1", 1);
        let k4 = CacheKey::build(&rgb, 1, 1, &p1, "s1", 2);
        let dummy = CachedDepth {
            inverse_depth: vec![0.5],
            focal_length_px: 1.0,
            width: 1,
            height: 1,
        };
        cache.insert(k1.clone(), dummy.clone());
        cache.insert(k3.clone(), dummy.clone());
        let _ = cache.get(&k1); // touch k1 so k3 is oldest
        cache.insert(k4.clone(), dummy);
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k3).is_none());
        assert!(cache.get(&k4).is_some());
        cache.clear();
        assert!(cache.get(&k1).is_none());
    }
}

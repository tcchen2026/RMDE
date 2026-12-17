// SPDX-License-Identifier: Apache-2.0
use super::*;

unsafe extern "C" {
    fn rmde_vp8_encoder(w: u32, h: u32, kbps: u32) -> *mut c_void;
    fn rmde_vp8_encoder_free(ctx: *mut c_void);
    fn rmde_vp8_encode(
        ctx: *mut c_void,
        src: *const u8,
        ms: u32,
        speed: i32,
        kbps: u32,
        out: *mut *const u8,
    ) -> usize;
}

pub struct Encoder {
    ctx: NonNull<c_void>,
    size: Size,
    image: Vec<u8>,
    started: bool,
}

impl Encoder {
    pub fn new(size: Size, kbps: u32) -> Result<Self> {
        if !video::valid_size(size) || !(16..=80_000).contains(&kbps) {
            return Err("invalid VP8 encoder configuration".into());
        }
        // SAFETY: the dimensions and bitrate are bounded. The returned context
        // is exclusively owned here and released by Drop.
        let ptr = unsafe { rmde_vp8_encoder(size.0.into(), size.1.into(), kbps) };
        let ctx = NonNull::new(ptr).ok_or("VP8 encoder initialization failed")?;
        Ok(Self {
            ctx,
            size,
            image: vec![0; i420_len(size)],
            started: false,
        })
    }

    /// Encode one packed little-endian RGB565 image. The input may be reduced
    /// by a factor of two or four for sustained overload.
    pub fn encode(
        &mut self,
        rgb565: &[u8],
        source: Size,
        ms: u32,
        speed: i32,
        kbps: u32,
    ) -> Result<Vec<u8>> {
        if !video::valid_size(source)
            || rgb565.len() != source.0 as usize * source.1 as usize * 2
            || !(1..=1000).contains(&ms)
            || !(-16..=0).contains(&speed)
            || !(16..=80_000).contains(&kbps)
        {
            return Err("invalid VP8 encoder input".into());
        }
        let scale = [1, 2, 4]
            .into_iter()
            .find(|&s| (source.0.div_ceil(s), source.1.div_ceil(s)) == self.size)
            .ok_or("invalid VP8 scale")?;
        convert(rgb565, source, scale as usize, &mut self.image);
        let mut data = std::ptr::null();
        // SAFETY: the input is exactly the packed I420 size for this context.
        // The packet remains valid through the copy, before the next call.
        let bytes = unsafe {
            let len = rmde_vp8_encode(
                self.ctx.as_ptr(),
                self.image.as_ptr(),
                ms,
                speed,
                kbps,
                &mut data,
            );
            if len == 0 || len > video::MAX_FRAME || data.is_null() {
                return Err("VP8 encoding failed or exceeded the frame limit".into());
            }
            std::slice::from_raw_parts(data, len).to_vec()
        };
        let key = video::check_frame(&bytes, self.size)?;
        if !self.started && !key {
            return Err("missing initial VP8 keyframe".into());
        }
        self.started = true;
        Ok(bytes)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: the context is initialized and uniquely owned.
        unsafe { rmde_vp8_encoder_free(self.ctx.as_ptr()) }
    }
}

#[inline]
fn sample(src: &[u8], index: usize) -> (i32, i32, i32) {
    let i = index * 2;
    let p = i32::from(u16::from_le_bytes([src[i], src[i + 1]]));
    let (r, g, b) = (p >> 11, (p >> 5) & 63, p & 31);
    (
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    )
}

// BT.601 studio range. Average chroma over each 2x2 luma group, replicating
// the edge for odd image sizes. Downscaling samples the four corners.
fn convert(src: &[u8], source: Size, scale: usize, image: &mut [u8]) {
    let (sw, sh) = (source.0 as usize, source.1 as usize);
    let (w, h) = (sw.div_ceil(scale), sh.div_ceil(scale));
    let (y_plane, uv) = image.split_at_mut(w * h);
    let (u, v) = uv.split_at_mut(uv.len() / 2);
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let (mut rs, mut gs, mut bs) = (0, 0, 0);
            for row in [y, (y + 1).min(h - 1)] {
                let top = row * scale * sw;
                for col in [x, (x + 1).min(w - 1)] {
                    let left = col * scale;
                    let (mut r, mut g, mut b) = sample(src, top + left);
                    if scale > 1 {
                        let right = (left + scale - 1).min(sw - 1);
                        let bottom = ((row + 1) * scale - 1).min(sh - 1) * sw;
                        for index in [top + right, bottom + left, bottom + right] {
                            let (red, green, blue) = sample(src, index);
                            r += red;
                            g += green;
                            b += blue;
                        }
                        (r, g, b) = ((r + 2) >> 2, (g + 2) >> 2, (b + 2) >> 2);
                    }
                    y_plane[row * w + col] = (16 + ((66 * r + 129 * g + 25 * b + 128) >> 8)) as u8;
                    rs += r;
                    gs += g;
                    bs += b;
                }
            }
            let i = y / 2 * w.div_ceil(2) + x / 2;
            u[i] = (128 + ((-38 * rs - 74 * gs + 112 * bs + 512) >> 10)) as u8;
            v[i] = (128 + ((112 * rs - 94 * gs - 18 * bs + 512) >> 10)) as u8;
        }
    }
}

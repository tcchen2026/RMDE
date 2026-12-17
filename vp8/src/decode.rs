// SPDX-License-Identifier: Apache-2.0
use super::*;

unsafe extern "C" {
    fn rmde_vp8_decoder() -> *mut c_void;
    fn rmde_vp8_decoder_free(ctx: *mut c_void);
    fn rmde_vp8_decode(
        ctx: *mut c_void,
        src: *const u8,
        len: u32,
        w: u32,
        h: u32,
        dst: *mut u8,
    ) -> i32;
}

pub struct Decoder {
    ctx: NonNull<c_void>,
    size: Size,
    image: Vec<u8>,
    started: bool,
}

impl Decoder {
    pub fn new(size: Size) -> Result<Self> {
        if !video::valid_size(size) {
            return Err("invalid VP8 image size".into());
        }
        // SAFETY: the returned context is exclusively owned here.
        let ctx = NonNull::new(unsafe { rmde_vp8_decoder() })
            .ok_or("VP8 decoder initialization failed")?;
        Ok(Self {
            ctx,
            size,
            image: vec![0; i420_len(size)],
            started: false,
        })
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<&[u8]> {
        if !video::check_frame(data, self.size)? && !self.started {
            return Err("VP8 stream must start with a keyframe".into());
        }
        self.started = false;
        // SAFETY: input length fits u32. The shim checks the decoded format and
        // both dimensions before copying exactly i420_len(size) output bytes.
        if unsafe {
            rmde_vp8_decode(
                self.ctx.as_ptr(),
                data.as_ptr(),
                data.len() as u32,
                self.size.0.into(),
                self.size.1.into(),
                self.image.as_mut_ptr(),
            )
        } == 0
        {
            return Err("invalid VP8 bitstream".into());
        }
        self.started = true;
        Ok(&self.image)
    }

    pub fn bgra(&self, display: Size) -> Result<Vec<u8>> {
        if !self.started || !video::valid_size(display) {
            return Err("invalid VP8 presentation".into());
        }
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let (dw, dh) = (display.0 as usize, display.1 as usize);
        let (luma, uv) = self.image.split_at(w * h);
        let (u, v) = uv.split_at(uv.len() / 2);
        let mut out = vec![0; dw * dh * 4];
        for (row, buf) in out.chunks_exact_mut(4 * dw).enumerate() {
            let y = row * h / dh;
            for (col, pixel) in buf.chunks_exact_mut(4).enumerate() {
                let x = col * w / dw;
                let i = y / 2 * w.div_ceil(2) + x / 2;
                let y = 298 * (i32::from(luma[y * w + x]) - 16) + 128;
                let (cb, cr) = (i32::from(u[i]) - 128, i32::from(v[i]) - 128);
                let channel = |c: i32| ((y + c) >> 8).clamp(0, 255) as u8;
                pixel.copy_from_slice(&[
                    channel(516 * cb),
                    channel(-100 * cb - 208 * cr),
                    channel(409 * cr),
                    255,
                ]);
            }
        }
        Ok(out)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: the context is initialized and uniquely owned.
        unsafe { rmde_vp8_decoder_free(self.ctx.as_ptr()) }
    }
}

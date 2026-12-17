// SPDX-License-Identifier: Apache-2.0
//! Each reader owns its native decoder. Only the active stream identity and
//! fully decoded overlays live under the shared connection lock.
use super::{Model, Window};
use rdproto::{
    video::{self, Fragment, Region, Stream},
    wire::{Packet, Result},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Overlay {
    region: Region,
    pixels: Vec<u8>,
    covered: Vec<bool>,
    remaining: usize,
}

impl Overlay {
    fn new(region: Region, pixels: Vec<u8>) -> Self {
        let remaining =
            usize::from(region.width.div_ceil(64)) * usize::from(region.height.div_ceil(32));
        Self {
            region,
            pixels,
            covered: vec![true; remaining],
            remaining,
        }
    }

    // The last preview stays visible until each cell has an exact replacement.
    pub(super) fn repair(slot: &mut Option<Self>, x: usize, y: usize) {
        let Some(overlay) = slot else { return };
        let r = overlay.region;
        let (Some(x), Some(y)) = (x.checked_sub(r.x as usize), y.checked_sub(r.y as usize)) else {
            return;
        };
        if x < r.width as usize && y < r.height as usize {
            let i = y / 32 * usize::from(r.width.div_ceil(64)) + x / 64;
            if std::mem::take(&mut overlay.covered[i]) {
                overlay.remaining -= 1;
                if overlay.remaining == 0 {
                    *slot = None;
                }
            }
        }
    }

    pub(super) fn paint(
        &self,
        window: &Window,
        out: &mut [u8],
        stride: usize,
        origin: (i32, i32),
        clip: (i32, i32, i32, i32),
    ) {
        let r = self.region;
        let (x, y) = (window.x + i32::from(r.x), window.y + i32::from(r.y));
        let (l, t, right, bottom) = clip;
        let left = l.max(x);
        let right = right.min(x + i32::from(r.width));
        if left >= right {
            return;
        }
        for row in t.max(y)..bottom.min(y + i32::from(r.height)) {
            let sy = (row - y) as usize;
            let mut col = left;
            while col < right {
                let sx = (col - x) as usize;
                let full = self.remaining == self.covered.len();
                let end = if full {
                    right
                } else {
                    right.min(col + 64 - (col - x) % 64)
                };
                if full || self.covered[sy / 32 * usize::from(r.width.div_ceil(64)) + sx / 64] {
                    let src = (sy * r.width as usize + sx) * 4;
                    let dst = (row - origin.1) as usize * stride + (col - origin.0) as usize * 4;
                    let n = (end - col) as usize * 4;
                    out[dst..dst + n].copy_from_slice(&self.pixels[src..src + n]);
                }
                col = end;
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Reader {
    current: Option<Sequence>,
}

struct Sequence {
    region: Region,
    frame: u32,
    total: usize,
    data: Vec<u8>,
    decoder: Option<rdvp8::Decoder>,
}

impl Reader {
    pub fn handles(kind: u8) -> bool {
        matches!(kind, video::DATA | video::END)
    }

    /// Stage one fragment. The final sequence stays unacknowledged while the
    /// owning reader decodes without holding the connection lock.
    pub fn push(
        &mut self,
        model: &mut Model,
        lane: u32,
        packet: Packet,
    ) -> Result<Option<Pending>> {
        if !model.vp8
            || model.generation == 0
            || lane != 0 && model.lane_token.is_none()
            || model.lanes.get(&lane).copied().unwrap_or(0).checked_add(1) != Some(packet.seq)
        {
            return Err("unexpected VP8 media or sequence gap".into());
        }
        let fragment = if packet.kind == video::DATA {
            Some(Fragment::parse(&packet.payload)?)
        } else {
            None
        };
        let stream = match &fragment {
            Some(f) => f.region.stream,
            None => Stream::parse(&packet.payload)?,
        };
        if model.video_current(stream)? {
            if let Some(f) = fragment {
                let window = &model.windows[&stream.window];
                if !f.region.fits(window.width, window.height) {
                    return Err("invalid VP8 region".into());
                }
                if model.active_video.is_none() {
                    if stream.generation <= model.video_generation || f.frame != 1 || f.offset != 0
                    {
                        return Err("invalid VP8 stream start".into());
                    }
                    model.video_generation = stream.generation;
                    model.active_video = Some((lane, stream));
                    self.current = Some(Sequence {
                        region: f.region,
                        frame: 1,
                        total: f.total,
                        data: Vec::new(),
                        decoder: None,
                    });
                }
                if model.active_video != Some((lane, stream)) {
                    return Err("overlapping VP8 streams".into());
                }
                let seq = self.current.as_mut().ok_or("missing VP8 stream")?;
                if seq.append(&f)? {
                    return Ok(Some(Pending {
                        region: f.region,
                        lane,
                        sequence: packet.seq,
                    }));
                }
            } else {
                if model.active_video != Some((lane, stream)) {
                    return Err("unexpected VP8 end".into());
                }
                model.active_video = None;
                self.current = None;
            }
        } else if self
            .current
            .as_ref()
            .is_some_and(|seq| seq.region.stream == stream)
        {
            self.current = None;
        }
        model.video_applied(lane, packet.seq);
        Ok(None)
    }

    pub fn decode(&mut self) -> Result<Vec<u8>> {
        self.current.as_mut().ok_or("missing VP8 frame")?.decode()
    }
}

pub(crate) struct Pending {
    region: Region,
    lane: u32,
    sequence: u32,
}

impl Pending {
    pub fn finish(self, model: &mut Model, pixels: Result<Vec<u8>>) -> Result<()> {
        // A SCENE may have revoked the window while decoding.
        if model.active_video == Some((self.lane, self.region.stream)) {
            model.present_video(self.region, pixels?)?;
        }
        model.video_applied(self.lane, self.sequence);
        Ok(())
    }
}

impl Sequence {
    fn append(&mut self, f: &Fragment<'_>) -> Result<bool> {
        if self.data.is_empty() {
            self.total = f.total;
        }
        if f.region != self.region
            || f.frame != self.frame
            || f.total != self.total
            || f.offset != self.data.len()
        {
            return Err("discontinuous VP8 fragments".into());
        }
        self.data.extend_from_slice(f.bytes);
        Ok(self.data.len() == self.total)
    }

    fn decode(&mut self) -> Result<Vec<u8>> {
        if self.decoder.is_none() {
            if !video::check_frame(&self.data, self.region.coded)? {
                return Err("VP8 stream missing keyframe".into());
            }
            self.decoder = Some(rdvp8::Decoder::new(self.region.coded)?);
        }
        let decoder = self.decoder.as_mut().unwrap();
        decoder.decode(&self.data)?;
        self.frame = self
            .frame
            .checked_add(1)
            .ok_or("VP8 frame sequence wrapped")?;
        self.data.clear();
        decoder.bgra((self.region.width, self.region.height))
    }
}

impl Model {
    fn video_applied(&mut self, lane: u32, seq: u32) {
        self.lanes.insert(lane, seq);
        if lane == 0 {
            self.sequence = seq;
        }
        self.media_frames += 1;
    }

    // A stream may start only after its window's SCENE was acknowledged.
    fn video_current(&self, stream: Stream) -> Result<bool> {
        match self.windows.get(&stream.window) {
            Some(w) if w.epoch >= stream.epoch => Ok(w.epoch == stream.epoch),
            None if stream.window <= self.max_window_id => Ok(false),
            _ => Err("VP8 before window SCENE".into()),
        }
    }

    pub(super) fn video_scene(&mut self) {
        if self
            .active_video
            .is_some_and(|(_, stream)| self.video_current(stream) != Ok(true))
        {
            self.active_video = None;
        }
    }

    pub(crate) fn video_lane_closed(&mut self, lane: u32) {
        if self.active_video.is_some_and(|(owner, _)| owner == lane) {
            self.active_video = None;
        }
    }

    fn present_video(&mut self, region: Region, pixels: Vec<u8>) -> Result<()> {
        let window = self
            .windows
            .get_mut(&region.stream.window)
            .ok_or("unknown VP8 window")?;
        if window.epoch != region.stream.epoch || !region.fits(window.width, window.height) {
            return Err("stale VP8 presentation".into());
        }
        let x = window.x + i32::from(region.x);
        let y = window.y + i32::from(region.y);
        window.overlay = Some(Overlay::new(region, pixels));
        self.damage(x, y, region.width as usize, region.height as usize);
        Ok(())
    }
}

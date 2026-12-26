// SPDX-License-Identifier: Apache-2.0
use crate::clipboard::Clipboard;
use crate::protocol::{self as wire, number, object, u16_at, u32_at, Packet, Result};
use crate::tile;
use crate::cursor::Cursors;
use rdproto::{cells, cursor, history};
use rdproto::draw::{self, Draw};
use rdproto::scene::{self, Glass};
use compose::{intersect, paint, reach, union, Bounds, Chrome, Field as Wallpaper, Layer, Target};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[path = "compose.rs"]
mod compose;
#[path = "model/video.rs"]
pub(crate) mod video;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// What a text field holds (ime-v1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Text,
    Password,
    Number,
    Email,
    Url,
    Terminal,
}

impl Purpose {
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Password => "password",
            Self::Number => "number",
            Self::Email => "email",
            Self::Url => "url",
            Self::Terminal => "terminal",
        }
    }
}

/// ime-v1: the text field taking input, with its cursor rectangle in
/// desktop coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub rect: (i32, i32, i32, i32),
    pub purpose: Purpose,
}

pub struct Frame<'a> {
    pub bgra: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub dirty: Option<Rect>,
    pub media_frames: u64,
    pub media_sequences: &'a BTreeMap<u32, u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Window {
    pub id: u32,
    pub epoch: u32,
    pub x: i32,
    pub y: i32,
    pub width: usize,
    pub height: usize,
    pub alpha: bool,
    pub format: tile::PixelFormat,
    /// chrome-v1: the floating shape this entry is part of.
    chrome: Option<Chrome>,
    glass: Glass,
    pub raw: Vec<u8>,
    bgra: Vec<u8>,
    seen: Vec<bool>,
    /// The area of a DRAW whose rest is still to come.
    held: Option<Bounds>,
    overlay: Option<video::Overlay>,
}

impl Window {
    /// A cell's canonical bytes where they are, unless it still shows a
    /// placeholder.
    fn view(&self, cell: usize) -> Option<cells::View<'_>> {
        let (cols, step) = (self.width.div_ceil(64), self.format.bytes_per_pixel(self.alpha));
        let start = (cell / cols * 32 * self.width + cell % cols * 64) * step;
        (*self.seen.get(cell)?).then(|| cells::View { bytes: &self.raw[start..], stride: self.width * step })
    }

    /// The same as bytes of its own.
    pub fn cell(&self, cell: usize) -> Option<Vec<u8>> {
        let view = self.view(cell)?;
        let (cols, step) = (self.width.div_ceil(64), self.format.bytes_per_pixel(self.alpha));
        let (w, h) = ((self.width - cell % cols * 64).min(64), (self.height - cell / cols * 32).min(32));
        Some(view.bytes.chunks(view.stride).take(h).flat_map(|row| &row[..w * step]).copied().collect())
    }

    fn replace_cell(&mut self, x: usize, y: usize, raw: &[u8]) {
        let step = self.format.bytes_per_pixel(self.alpha);
        let w = (self.width - x).min(64);
        let h = (self.height - y).min(32);
        for row in 0..h {
            let start = ((y + row) * self.width + x) * step;
            self.raw[start..start + w * step]
                .copy_from_slice(&raw[row * w * step..(row + 1) * w * step]);
        }
        video::Overlay::repair(&mut self.overlay, x, y);
        self.expand(x, y, w, h);
        self.seen[y / 32 * self.width.div_ceil(64) + x / 64] = true;
    }

    /// Refreshes the BGRA cache from the canonical bytes in a rectangle.
    fn expand(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let step = self.format.bytes_per_pixel(self.alpha);
        for row in y..y + h {
            let start = row * self.width + x;
            tile::expand_into(
                &self.raw[start * step..(start + w) * step],
                self.alpha,
                self.format,
                &mut self.bgra[start * 4..(start + w) * 4],
            );
        }
    }

    /// The area on the desktop of what a DRAW left to its next part.
    fn release(&mut self) -> Option<Bounds> {
        let (left, top, right, bottom) = self.held.take()?;
        Some((self.x + left, self.y + top, self.x + right, self.y + bottom))
    }

    /// Cells a drawing op wrote whole are now valid XOR bases; partly
    /// written cells keep what they had.
    fn cover(&mut self, r: rddraw::Rect) {
        let (left, top) = (r.x as usize, r.y as usize);
        let (right, bottom) = (left + r.w as usize, top + r.h as usize);
        let cols = self.width.div_ceil(64);
        for row in top.div_ceil(32)..self.height.div_ceil(32) {
            if (row * 32 + 32).min(self.height) > bottom {
                break;
            }
            for col in left.div_ceil(64)..cols {
                if (col * 64 + 64).min(self.width) > right {
                    break;
                }
                self.seen[row * cols + col] = true;
                video::Overlay::repair(&mut self.overlay, col * 64, row * 32);
            }
        }
    }
}

impl Layer for Window {
    fn bounds(&self) -> Bounds {
        (self.x, self.y, self.x + self.width as i32, self.y + self.height as i32)
    }
    fn alpha(&self) -> bool {
        self.alpha
    }
    fn glass(&self) -> Glass {
        self.glass
    }
    fn chrome(&self) -> Option<Chrome> {
        self.chrome
    }
    fn pixels(&self) -> &[u8] {
        &self.bgra
    }
    fn overlay(&self, target: &mut Target, area: Bounds) {
        if let Some(overlay) = &self.overlay {
            overlay.paint((self.x, self.y), target, area);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Model {
    pub generation: u64,
    pub profile: wire::Profile,
    pub width: u32,
    pub height: u32,
    pub media_frames: u64,
    pub windows: BTreeMap<u32, Window>,
    /// What the host had it keep, by slot: a cell's kind and bytes.
    history: BTreeMap<usize, ((usize, usize, tile::PixelFormat, bool), Vec<u8>)>,
    /// What joint packets have taught, by slot.
    taught: [Option<cells::State>; cells::SLOTS],
    pub clipboard: Clipboard,
    pub sharing: Option<crate::clipboard::Sharing>,
    pub wheel: bool,
    pub repeat: bool,
    pub resize: bool,
    /// draw-v1: DRAW may arrive.
    pub draw: bool,
    /// ime-v1: IME may arrive, and COMMAND `text` may go.
    pub ime: bool,
    /// chrome-v1: SCENE entries may float and join frames.
    pub chrome: bool,
    /// Requested at connect time, then intersected with WELCOME.
    pub glass: bool,
    pub vp8: bool,
    active_video: Option<(u32, rdproto::video::Stream)>,
    video_generation: u32,
    pub files: bool,
    pub max_bps: u32,
    last_file: u32,
    /// The last IME's field: its window, and the cursor in that window.
    field: Option<(u32, Field)>,
    /// cursor-v1, when negotiated: what the pointer looks like.
    pub cursor: Option<Cursors>,
    cache_limit: usize,
    scene_revision: u32,
    sequence: u32,
    /// lanes-v1: the token screen lanes present, when negotiated.
    pub lane_token: Option<String>,
    /// The host's TCP congestion control, sent over non-local links (B1).
    pub tcp_congestion: Option<String>,
    /// Each lane's last media sequence, including control (0).
    lanes: BTreeMap<u32, u32>,
    /// Screen frames that arrived before the SCENE they need, oldest first.
    waiting: VecDeque<Waiting>,
    waiting_bytes: usize,
    /// Each screen lane's sequence as last acknowledged.
    acked: BTreeMap<u32, u32>,
    max_window_id: u32,
    order: Vec<u32>,
    wallpaper: Wallpaper,
    desktop: Vec<u8>,
    /// 64x64 blocks still to compose.
    stale: BTreeSet<usize>,
    /// Composed but not yet taken by `frame()`, as (left, top, right, bottom).
    damage: Option<(usize, usize, usize, usize)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Applied {
    Welcome,
    Existing { generation: u64, attached: bool },
    LoggedOut,
    Media(u32),
    Other,
    Clipboard,
    FileOffer(rdproto::files::Offer),
    FileCancel(u32),
    Revoked(String),
    /// lanes-v1: the host stopped using this screen lane.
    LaneClosed(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Waiting {
    lane: u32,
    sequence: u32,
    /// WINDOW_TILE or DRAW.
    kind: u8,
    data: Vec<u8>,
}

impl Model {
    pub fn apply(&mut self, packet: Packet) -> Result<Applied> {
        match packet.kind {
            wire::WELCOME => {
                if self.generation != 0 {
                    return Err("second WELCOME".into());
                }
                let v = object(&packet.payload)?;
                let generation = number(&v, "generation")?;
                let width = number(&v, "width")?;
                let height = number(&v, "height")?;
                let cache = number(&v, "window_cache_bytes")?;
                let extensions = match v.get("extensions") {
                    None => Vec::new(),
                    Some(value) => value
                        .as_array()
                        .ok_or("invalid WELCOME extensions")?
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .ok_or_else(|| "invalid WELCOME extension".to_string())
                        })
                        .collect::<Result<Vec<_>>>()?,
                };
                let profile = if extensions.contains(&wire::PROFILE_EXTENSION) {
                    wire::Profile::parse(v["profile"].as_str().ok_or("invalid WELCOME profile")?)
                        .ok_or("invalid WELCOME profile")?
                } else {
                    wire::Profile::Low
                };
                let max_bps = if extensions.contains(&wire::PROFILE_EXTENSION) {
                    let cap = number(&v, "max_bps")?;
                    if !(4096..=u64::from(profile.max_bps(10_000_000, 10_000_000))).contains(&cap) {
                        return Err("invalid WELCOME profile budget".into());
                    }
                    cap as u32
                } else {
                    profile.max_bps(10_000_000, 10_000_000)
                };
                if generation == 0
                    || !canvas(width, height)
                    || v["render_mode"] != wire::RENDER_MODE
                    || v["pixel_format"] != profile.pixel_format().name()
                    || v["window_tile"] != serde_json::json!([64, 32])
                    || !(16 * 1024 * 1024..=512 * 1024 * 1024).contains(&cache)
                {
                    return Err("invalid WELCOME negotiation".into());
                }
                let lane_token = if extensions.contains(&"lanes-v1") {
                    let token = v["lane_token"]
                        .as_str()
                        .filter(|t| t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()));
                    Some(token.ok_or("invalid WELCOME lane token")?.to_owned())
                } else {
                    None
                };
                // A kernel name (TCP_CA_NAME_MAX), shown to the user as is.
                let tcp_congestion = match v.get("tcp_congestion") {
                    None => None,
                    Some(value) => Some(
                        value
                            .as_str()
                            .filter(|n| {
                                (1..16).contains(&n.len())
                                    && n.bytes().all(|b| {
                                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'
                                    })
                            })
                            .ok_or("invalid WELCOME tcp_congestion")?
                            .to_owned(),
                    ),
                };
                self.generation = generation;
                self.profile = profile;
                self.max_bps = max_bps;
                self.wheel = extensions.contains(&"wheel-v1");
                self.repeat = extensions.contains(&"repeat-v1");
                self.resize = extensions.contains(&rdproto::desktop::EXTENSION);
                self.draw = extensions.contains(&draw::EXTENSION);
                self.ime = extensions.contains(&"ime-v1");
                self.chrome = extensions.contains(&scene::EXTENSION);
                self.glass &= extensions.contains(&scene::GLASS_EXTENSION);
                self.vp8 &= extensions.contains(&rdproto::video::EXTENSION);
                self.files &= extensions.contains(&rdproto::files::EXTENSION);
                if !extensions.contains(&wire::CLIPBOARD_EXTENSION) {
                    self.sharing = None;
                }
                self.cursor = extensions.contains(&cursor::EXTENSION).then(Cursors::default);
                self.lane_token = lane_token;
                self.tcp_congestion = tcp_congestion;
                self.resize_canvas(width as u32, height as u32);
                self.cache_limit = (cache as usize).min(wire::CACHE_BYTES);
                self.lanes.insert(0, 0);
                Ok(Applied::Welcome)
            }
            wire::REPLY if self.generation == 0 && packet.seq == 0 => {
                let value = object(&packet.payload)?;
                if value["logged_out"] == true {
                    return Ok(Applied::LoggedOut);
                }
                let generation = number(&value, "takeover")?;
                let attached = value["attached"].as_bool().ok_or("missing viewer state")?;
                if attached && generation == 0 {
                    return Err("invalid takeover generation".into());
                }
                Ok(Applied::Existing { generation, attached })
            }
            _ if self.generation == 0 => Err("message before WELCOME".into()),
            wire::SCENE | wire::WINDOW_TILE | draw::KIND => {
                if packet.kind == draw::KIND && !self.draw {
                    return Err("DRAW without draw-v1".into());
                }
                if self.sequence.checked_add(1) != Some(packet.seq) {
                    return Err("media sequence gap".into());
                }
                match packet.kind {
                    wire::SCENE => self.scene(&packet.payload)?,
                    wire::WINDOW_TILE => self.tile(&packet.payload)?,
                    _ => self.commands(&packet.payload)?,
                }
                self.sequence = packet.seq;
                self.lanes.insert(0, packet.seq);
                self.media_frames += 1;
                Ok(Applied::Media(packet.seq))
            }
            wire::DESKTOP => {
                let v = object(&packet.payload)?;
                let (width, height) = (number(&v, "width")?, number(&v, "height")?);
                if !self.resize
                    || v["generation"].as_u64() != Some(self.generation)
                    || !canvas(width, height)
                    || !matches!(v["scale"].as_u64(), Some(1 | 2))
                {
                    return Err("invalid DESKTOP".into());
                }
                self.resize_canvas(width as u32, height as u32);
                Ok(Applied::Other)
            }
            wire::FILE if self.files && packet.seq != 0 => {
                let value = object(&packet.payload)?;
                if value["op"] == "cancel" && value["generation"] == self.generation {
                    return Ok(Applied::FileCancel(packet.seq));
                }
                if packet.seq <= self.last_file {
                    return Err("reused file request".into());
                }
                let offer = rdproto::files::Offer::parse(packet.seq, &value, self.generation)?;
                self.last_file = packet.seq;
                Ok(Applied::FileOffer(offer))
            }
            wire::CLIPBOARD if packet.seq != 0 => {
                let sharing = self.sharing.as_mut().ok_or("clipboard sharing disabled")?;
                sharing.apply(packet.seq, &object(&packet.payload)?, self.generation)?;
                Ok(Applied::Other)
            }
            wire::CLIPBOARD => {
                self.clipboard
                    .apply(&object(&packet.payload)?, self.generation)?;
                Ok(if self.clipboard.text.is_some() {
                    Applied::Clipboard
                } else {
                    Applied::Other
                })
            }
            cursor::KIND => {
                let cursors = self.cursor.as_mut().ok_or("CURSOR without cursor-v1")?;
                cursors.apply(&object(&packet.payload)?)?;
                Ok(Applied::Other)
            }
            wire::REPLY | wire::PONG => {
                let v = object(&packet.payload)?;
                if let Some(generation) = v.get("generation") {
                    if generation.as_u64() != Some(self.generation) {
                        return Err("response generation mismatch".into());
                    }
                }
                Ok(Applied::Other)
            }
            wire::REVOKED => {
                let v = object(&packet.payload)?;
                Ok(Applied::Revoked(
                    v["reason"].as_str().unwrap_or("revoked").to_owned(),
                ))
            }
            wire::IME if self.ime => {
                let v = object(&packet.payload)?;
                self.field = match v["active"].as_bool() {
                    Some(false) => None,
                    Some(true) => Some(field(&v).ok_or("invalid IME")?),
                    None => return Err("invalid IME".into()),
                };
                Ok(Applied::Other)
            }
            wire::LANE if self.lane_token.is_some() => {
                let v = object(&packet.payload)?;
                match v["closed"].as_u64().and_then(|n| u32::try_from(n).ok()) {
                    Some(lane) if lane > 0 => {
                        self.forget_lanes(lane + 1);
                        Ok(Applied::LaneClosed(lane))
                    }
                    _ => Err("invalid LANE".into()),
                }
            }
            _ => Err("unexpected server message kind".into()),
        }
    }

    fn scene(&mut self, data: &[u8]) -> Result<()> {
        let (revision, entries) = scene::decode(data, self.cache_limit, self.profile.pixel_format())?;
        if self.scene_revision.checked_add(1) != Some(revision) {
            return Err("scene revision gap".into());
        }
        if !self.chrome && entries.iter().any(|e| e.floating || e.frame || e.active) {
            return Err("SCENE flags without chrome-v1".into());
        }
        if !self.glass && entries.iter().any(|e| e.glass != Glass::None) {
            return Err("SCENE flags without glass-v3".into());
        }
        for e in &entries {
            let (w, h) = (usize::from(e.width), usize::from(e.height));
            if let Some(old) = self.windows.get(&e.id) {
                let format = e.format(self.profile.pixel_format());
                if e.epoch < old.epoch
                    || (e.epoch == old.epoch
                        && (w, h, e.alpha, format) != (old.width, old.height, old.alpha, old.format))
                {
                    return Err("invalid window epoch".into());
                }
            }
        }
        // A window and the frame entries under it are one shape. The lowest
        // of them draws its shadow.
        let mut shapes = vec![None; entries.len()];
        let mut first = 0;
        for (i, e) in entries.iter().enumerate().filter(|(_, e)| !e.frame) {
            let outline = entries[first..=i].iter()
                .map(|e| (e.x, e.y, e.x + i32::from(e.width), e.y + i32::from(e.height)))
                .reduce(union);
            if let Some(outline) = outline.filter(|_| e.floating) {
                for (j, shape) in shapes[first..=i].iter_mut().enumerate() {
                    *shape = Some(Chrome { outline, active: e.active, base: j == 0 });
                }
            }
            first = i + 1;
        }
        // Allocation and mutation start only after the entire scene validates.
        let mut old = std::mem::take(&mut self.windows);
        let order: Vec<_> = entries.iter().map(|e| e.id).collect();
        let reordered = order != self.order;
        if reordered {
            for w in old.values() {
                self.damage(w.footprint());
            }
        }
        for (e, chrome) in entries.iter().zip(shapes) {
            let (width, height) = (usize::from(e.width), usize::from(e.height));
            let (mut window, fresh) = match old.remove(&e.id) {
                Some(w) if w.epoch == e.epoch => (w, false),
                other => {
                    if let Some(w) = other {
                        self.damage(w.footprint());
                    }
                    let format = e.format(self.profile.pixel_format());
                    let window = Window {
                        id: e.id,
                        epoch: e.epoch,
                        x: e.x,
                        y: e.y,
                        width,
                        height,
                        alpha: e.alpha,
                        format,
                        chrome,
                        glass: e.glass,
                        raw: vec![0; width * height * format.bytes_per_pixel(e.alpha)],
                        // An opaque window waits in grey. A translucent one
                        // shows nothing until its pixels arrive.
                        bgra: if e.alpha { vec![0; width * height * 4] } else { [224, 224, 224, 255].repeat(width * height) },
                        overlay: None,
                        held: None,
                        seen: vec![false; width.div_ceil(64) * height.div_ceil(32)],
                    };
                    (window, true)
                }
            };
            let state = |w: &Window| (w.x, w.y, w.chrome, w.glass);
            let (before, footprint) = (state(&window), window.footprint());
            (window.x, window.y, window.chrome, window.glass) = (e.x, e.y, chrome, e.glass);
            if fresh || reordered || before != state(&window) {
                self.damage(footprint);
                self.damage(window.footprint());
            }
            self.windows.insert(e.id, window);
        }
        for window in old.values() {
            self.damage(window.footprint());
        }
        self.order = order;
        self.scene_revision = revision;
        self.max_window_id = self
            .max_window_id
            .max(self.order.iter().copied().max().unwrap_or(0));
        self.video_scene();
        self.release_waiting()
    }

    /// A screen lane's media frame (lanes-v1); the caller then sends
    /// `lane_acks`.
    pub fn apply_lane(&mut self, lane: u32, packet: Packet) -> Result<()> {
        let media = packet.kind == wire::WINDOW_TILE || packet.kind == draw::KIND && self.draw;
        if self.lane_token.is_none() || lane == 0 || !media {
            return Err("unexpected screen lane frame".into());
        }
        let last = self.lanes.entry(lane).or_insert(0);
        if last.checked_add(1) != Some(packet.seq) {
            return Err("lane sequence gap".into());
        }
        *last = packet.seq;
        self.media_frames += 1;
        self.forget_lanes(lane);
        self.lane_frame(Waiting {
            lane,
            sequence: packet.seq,
            kind: packet.kind,
            data: packet.payload,
        })
    }

    /// The host has dropped the screen lanes before this one. What still
    /// waits of them comes again, and must not undo what follows.
    fn forget_lanes(&mut self, before: u32) {
        self.waiting.retain(|frame| frame.lane >= before);
        self.waiting_bytes = self.waiting.iter().map(|frame| frame.data.len()).sum();
    }

    /// A screen frame applies now, waits for its SCENE, or is dropped
    /// because its window or epoch has gone.
    fn lane_frame(&mut self, frame: Waiting) -> Result<()> {
        let data = &frame.data;
        // Both start with the window and its epoch.
        let (header, name) = match frame.kind {
            wire::WINDOW_TILE => (17, "short WINDOW_TILE"),
            _ => (draw::HEADER, "short DRAW"),
        };
        if data.len() < header {
            return Err(name.into());
        }
        let (id, epoch) = (u32_at(data, 0), u32_at(data, 4));
        match self.windows.get(&id) {
            Some(w) if w.epoch == epoch => match frame.kind {
                wire::WINDOW_TILE => self.tile(data),
                _ => self.commands(data),
            },
            Some(w) if epoch < w.epoch => Ok(()),
            None if id <= self.max_window_id => Ok(()),
            _ => {
                // Unacknowledged until applied, so the host's flight limit
                // bounds this; more is the host's bug.
                self.waiting_bytes += data.len();
                if self.waiting_bytes > 4 * 1024 * 1024 {
                    return Err("too many screen frames ahead of their SCENE".into());
                }
                self.waiting.push_back(frame);
                Ok(())
            }
        }
    }

    fn release_waiting(&mut self) -> Result<()> {
        let waiting = std::mem::take(&mut self.waiting);
        self.waiting_bytes = 0;
        for frame in waiting {
            self.lane_frame(frame)?;
        }
        Ok(())
    }

    /// Screen lanes whose acknowledgement moved, as (lane, sequence): each
    /// lane's frames up to the first one still waiting for its SCENE.
    pub fn lane_acks(&mut self) -> Vec<(u32, u32)> {
        let mut acks = Vec::new();
        for (&lane, &last) in self.lanes.range(1..) {
            let ack = match self.waiting.iter().find(|w| w.lane == lane) {
                Some(w) => w.sequence - 1,
                None => last,
            };
            let acked = self.acked.entry(lane).or_insert(0);
            if ack > *acked {
                *acked = ack;
                acks.push((lane, ack));
            }
        }
        acks
    }

    fn tile(&mut self, data: &[u8]) -> Result<()> {
        if data.len() < 17 {
            return Err("short WINDOW_TILE".into());
        }
        let (id, epoch) = (u32_at(data, 0), u32_at(data, 4));
        let (x, y, w, h) = (
            u16_at(data, 8) as usize,
            u16_at(data, 10) as usize,
            u16_at(data, 12) as usize,
            u16_at(data, 14) as usize,
        );
        // The host may go on with tiles instead of the rest of a DRAW.
        if let Some(held) = self.windows.get_mut(&id).and_then(Window::release) {
            self.damage(held);
        }
        let window = self.windows.get_mut(&id).ok_or("unknown window")?;
        if window.epoch != epoch {
            return Err("unknown window epoch".into());
        }
        if x % 64 != 0 || y % 32 != 0 || x >= window.width || y >= window.height {
            return Err("invalid tile bounds".into());
        }
        let step = window.format.bytes_per_pixel(window.alpha);
        let position = (window.x + x as i32, window.y + y as i32);
        if matches!(data[16], cells::TAG | history::KEEP | history::RECALL) {
            // Whole rows of cells, though it can be about any of them.
            if x != 0 || w != window.width || y + h > window.height || h % 32 != 0 && y + h != window.height {
                return Err("invalid tile bounds".into());
            }
            let cols = window.width.div_ceil(64);
            let shape = cells::Shape { width: window.width, height: window.height, format: window.format, alpha: window.alpha };
            let rows = y / 32..(y + h).div_ceil(32);
            let cells = if data[16] == cells::TAG {
                cells::decode(&data[17..], shape, rows, &mut self.taught, |cell| window.view(cell))?
            } else {
                let pairs = history::decode(&data[17..], rows.start * cols..rows.end * cols)?;
                if data[16] == history::KEEP {
                    let kept: Option<Vec<_>> = pairs.iter().map(|&(cell, slot)| Some((slot, (shape.kind(cell), window.cell(cell)?)))).collect();
                    self.history.extend(kept.ok_or("a cell to keep has no pixels")?);
                    return Ok(());
                }
                let recall = |&(cell, slot)| self.history.get(&slot).filter(|kept| kept.0 == shape.kind(cell)).map(|kept| (cell, kept.1.clone()));
                pairs.iter().map(recall).collect::<Option<Vec<_>>>().ok_or("no such cell was kept")?
            };
            for (cell, raw) in &cells {
                window.replace_cell(cell % cols * 64, cell / cols * 32, raw);
            }
            for (cell, _) in cells {
                let (cx, cy) = (cell % cols * 64, cell / cols * 32);
                self.damage_at((position.0 + cx as i32, position.1 + (cy - y) as i32), 64.min(w - cx), 32.min(y + h - cy));
            }
            return Ok(());
        }
        if w != 64.min(window.width - x) || h != 32.min(window.height - y) {
            return Err("invalid tile bounds".into());
        }
        let cell = y / 32 * window.width.div_ceil(64) + x / 64;
        let base = if data[16] & 2 != 0 && window.seen[cell] {
            let mut base = Vec::with_capacity(w * h * step);
            for row in y..y + h {
                let start = (row * window.width + x) * step;
                base.extend_from_slice(&window.raw[start..start + w * step]);
            }
            Some(base)
        } else {
            None
        };
        let raw = tile::decode(data[16], &data[17..], w * h * step, base.as_deref(), step)?;
        window.replace_cell(x, y, &raw);
        self.damage_at(position, w, h);
        Ok(())
    }

    /// DRAW (draw-v1): ops in order on the window's canonical bytes, which
    /// stay the XOR base of later tiles.
    fn commands(&mut self, data: &[u8]) -> Result<()> {
        if data.len() < draw::HEADER {
            return Err("short DRAW".into());
        }
        // Decoded and matched whole first, so a bad DRAW changes nothing.
        let window = self.windows.get_mut(&u32_at(data, 0)).ok_or("unknown window")?;
        let draw = Draw::decode(data, window.format)?;
        if window.epoch != draw.epoch {
            return Err("unknown window epoch".into());
        }
        let mut surface = rddraw::Surface {
            width: window.width,
            height: window.height,
            alpha: window.alpha,
            format: window.format,
            raw: &mut window.raw,
        };
        let changed: Vec<_> = draw.ops.iter().filter_map(|op| surface.apply(op)).collect();
        // Each rectangle on its own: pixels between them that no op wrote
        // may be an unseen cell's placeholder.
        for r in &changed {
            window.cover(*r);
            window.expand(r.x as usize, r.y as usize, r.w as usize, r.h as usize);
        }
        let changed = changed.iter().map(|r| (r.x, r.y, r.x + r.w, r.y + r.h));
        if draw.more {
            window.held = changed.chain(window.held).reduce(union);
            return Ok(());
        }
        let (x, y, held) = (window.x, window.y, window.release());
        for area in changed.map(|(l, t, r, b)| (x + l, y + t, x + r, y + b)).chain(held) {
            self.damage(area);
        }
        Ok(())
    }

    /// The window caches stay; only the canvas is composed again.
    fn resize_canvas(&mut self, width: u32, height: u32) {
        if (width, height) == (self.width, self.height) {
            return;
        }
        (self.width, self.height) = (width, height);
        self.wallpaper = compose::wallpaper(width as i32, height as i32);
        self.desktop = Vec::new();
        self.stale.clear();
        self.damage = None;
        self.damage(self.canvas());
    }

    fn canvas(&self) -> Bounds {
        (0, 0, self.width as i32, self.height as i32)
    }

    fn damage_at(&mut self, (x, y): (i32, i32), width: usize, height: usize) {
        self.damage((x, y, x + width as i32, y + height as i32));
    }

    fn damage(&mut self, area: Bounds) {
        let Some((left, top, right, bottom)) = intersect(area, self.canvas()) else {
            return;
        };
        let cols = (self.width as usize).div_ceil(64);
        for row in top as usize / 64..=(bottom as usize - 1) / 64 {
            for col in left as usize / 64..=(right as usize - 1) / 64 {
                self.stale.insert(row * cols + col);
            }
        }
    }

    /// The active field, placed where its window is now; none while that
    /// window isn't in the scene.
    pub fn field(&self) -> Option<Field> {
        let (id, field) = self.field?;
        let window = self.windows.get(&id)?;
        let (x, y, w, h) = field.rect;
        Some(Field {
            rect: (window.x.saturating_add(x), window.y.saturating_add(y), w, h),
            ..field
        })
    }

    pub fn frame<R>(&mut self, callback: impl FnOnce(&Frame<'_>) -> R) -> Option<R> {
        self.image(true, callback)
    }

    pub fn snapshot<R>(&mut self, callback: impl FnOnce(&Frame<'_>) -> R) -> Option<R> {
        self.image(false, callback)
    }

    pub(crate) fn rect_hash(&self, rect: Rect) -> Result<u64> {
        let right = rect.x.checked_add(rect.width).ok_or("invalid rectangle")?;
        let bottom = rect.y.checked_add(rect.height).ok_or("invalid rectangle")?;
        if self.cache_limit == 0
            || rect.width == 0
            || rect.height == 0
            || right > self.width
            || bottom > self.height
            || u64::from(rect.width) * u64::from(rect.height) > 4096
        {
            return Err("rectangle must fit the canvas and contain 1..4096 pixels".into());
        }
        // A small observer must not compose unrelated storm damage or consume UI damage.
        let (x, y) = (rect.x as i32, rect.y as i32);
        let layers: Vec<_> = self.order.iter().map(|id| &self.windows[id]).collect();
        let area = reach((x, y, right as i32, bottom as i32), layers.iter().rev().copied());
        let area = intersect(area, self.canvas()).unwrap_or(area);
        let stride = (area.2 - area.0) as usize * 4;
        let mut pixels = vec![0; stride * (area.3 - area.1) as usize];
        paint(&layers, &self.wallpaper, &mut Target { out: &mut pixels, x: area.0, y: area.1, stride }, area);
        let mut hash = 0xcbf29ce484222325u64;
        for row in y..bottom as i32 {
            let start = (row - area.1) as usize * stride + (x - area.0) as usize * 4;
            for pixel in pixels[start..][..rect.width as usize * 4].chunks_exact(4) {
                for channel in [2, 1, 0] {
                    hash = (hash ^ u64::from(pixel[channel])).wrapping_mul(0x100000001b3);
                }
            }
        }
        Ok(hash)
    }

    pub fn release_storage(&mut self) {
        *self = Self {
            generation: self.generation,
            width: self.width,
            height: self.height,
            media_frames: self.media_frames,
            ..Self::default()
        };
    }

    fn image<R>(
        &mut self,
        consume_dirty: bool,
        callback: impl FnOnce(&Frame<'_>) -> R,
    ) -> Option<R> {
        if self.cache_limit == 0 {
            return None;
        }
        // The caller owns composition; keep its large canvas out of transient reader arenas.
        if self.desktop.is_empty() {
            self.desktop = vec![0; (self.width * self.height * 4) as usize];
        }
        self.compose();
        let dirty = if consume_dirty {
            self.damage.take()
        } else {
            self.damage
        };
        Some(callback(&Frame {
            bgra: &self.desktop,
            width: self.width,
            height: self.height,
            stride: self.width as usize * 4,
            dirty: dirty.map(|(l, t, r, b)| Rect {
                x: l as u32,
                y: t as u32,
                width: (r - l) as u32,
                height: (b - t) as u32,
            }),
            media_frames: self.media_frames,
            media_sequences: &self.lanes,
        }))
    }

    fn compose(&mut self) {
        if self.stale.is_empty() {
            return;
        }
        let canvas = self.canvas();
        let cols = (self.width as usize).div_ceil(64);
        let rows = (self.height as usize).div_ceil(64);
        let stride = self.width as usize * 4;
        let layers: Vec<_> = self.order.iter().map(|id| &self.windows[id]).collect();
        let frosted = layers.iter().any(|w| w.glass != Glass::None);
        let mut bounds = self.damage;
        let mut scratch = Vec::new();
        while let Some(block) = self.stale.pop_first() {
            let (col, row) = (block % cols, block / cols);
            let (mut right, mut bottom) = (col + 1, row + 1);
            if frosted {
                // Blur adjacent dirty blocks together. One keystroke should
                // never require filtering an entire maximized terminal.
                while right < cols && self.stale.remove(&(row * cols + right)) {
                    right += 1;
                }
                while bottom < rows && (col..right).all(|x| self.stale.contains(&(bottom * cols + x))) {
                    for x in col..right {
                        self.stale.remove(&(bottom * cols + x));
                    }
                    bottom += 1;
                }
            }
            let block = ((col * 64) as i32, (row * 64) as i32, (right * 64) as i32, (bottom * 64) as i32);
            let clip = |area| intersect(area, canvas).unwrap_or(canvas);
            let output = clip(reach(clip(block), layers.iter().copied()));
            let input = clip(reach(output, layers.iter().rev().copied()));
            let (left, top, right, bottom) = (output.0 as usize, output.1 as usize,
                                              output.2 as usize, output.3 as usize);
            bounds = Some(match bounds {
                Some((l, t, r, b)) => (l.min(left), t.min(top), r.max(right), b.max(bottom)),
                None => (left, top, right, bottom),
            });
            if input == output {
                paint(&layers, &self.wallpaper, &mut Target { out: &mut self.desktop, x: 0, y: 0, stride }, output);
            } else {
                // Pixels in the sampling margin depend on data outside it.
                // Copy only the centre, where both passes had complete input.
                let pitch = (input.2 - input.0) as usize * 4;
                scratch.resize(pitch * (input.3 - input.1) as usize, 0);
                paint(&layers, &self.wallpaper,
                    &mut Target { out: &mut scratch, x: input.0, y: input.1, stride: pitch }, input);
                for y in top..bottom {
                    let src = (y - input.1 as usize) * pitch + (left - input.0 as usize) * 4;
                    self.desktop[y * stride + left * 4..y * stride + right * 4]
                        .copy_from_slice(&scratch[src..src + (right - left) * 4]);
                }
            }
        }
        self.damage = bounds;
    }
}

/// An active IME's window and field.
fn field(v: &serde_json::Value) -> Option<(u32, Field)> {
    let window = u32::try_from(v["window"].as_u64()?).ok()?;
    let rect = v["rect"].as_array().filter(|r| r.len() == 4)?;
    let n = |i: usize| rect[i].as_i64().and_then(|n| i32::try_from(n).ok());
    let rect = (n(0)?, n(1)?, n(2).filter(|&w| w > 0)?, n(3).filter(|&h| h > 0)?);
    let name = v["purpose"].as_str()?;
    let purpose = [
        Purpose::Text,
        Purpose::Password,
        Purpose::Number,
        Purpose::Email,
        Purpose::Url,
        Purpose::Terminal,
    ]
    .into_iter()
    .find(|p| p.name() == name)?;
    Some((window, Field { rect, purpose }))
}

/// The sizes WELCOME and DESKTOP may give.
fn canvas(width: u64, height: u64) -> bool {
    (320..=3840).contains(&width) && (200..=2160).contains(&height)
}

#[cfg(test)]
impl Model {
    pub fn scene_revision(&self) -> u32 {
        self.scene_revision
    }

    /// The next frame composes every pixel again.
    pub fn recompose(&mut self) {
        self.damage(self.canvas());
    }
}

#[cfg(test)]
mod tests {
    use super::Rect;

    #[test]
    fn rectangle_hash_matches_golden_rgb_without_allocating_a_canvas_or_consuming_damage() {
        let model = crate::tests::golden();
        let before = model.clone();
        let expected = include_bytes!("../tests/support/golden.bgra");
        for (x, y, width, height) in [
            (0, 0, 1, 1),
            (43, 17, 13, 11),
            (120, 40, 40, 40),
            (0, 0, 64, 64),
            (310, 190, 10, 10),
        ] {
            let rect = Rect {
                x,
                y,
                width,
                height,
            };
            let mut hash = 0xcbf29ce484222325u64;
            for row in y..y + height {
                for col in x..x + width {
                    let pixel = (row * 320 + col) as usize * 4;
                    for channel in [2, 1, 0] {
                        hash = (hash ^ u64::from(expected[pixel + channel]))
                            .wrapping_mul(0x100000001b3);
                    }
                }
            }
            assert_eq!(model.rect_hash(rect).unwrap(), hash);
        }
        assert_eq!(model, before);
        assert!(model.desktop.is_empty());
        for (x, y, width, height) in [
            (0, 0, 0, 1),
            (0, 0, 65, 64),
            (320, 0, 1, 1),
            (0, 200, 1, 1),
            (u32::MAX, 0, 2, 1),
        ] {
            assert!(model
                .rect_hash(Rect {
                    x,
                    y,
                    width,
                    height
                })
                .is_err());
        }
    }

    #[test]
    fn snapshots_compose_once_and_keep_the_renderer_damage() {
        let mut model = crate::tests::golden();
        model.snapshot(|f| assert!(f.dirty.is_some())).unwrap();
        assert!(model.stale.is_empty());
        // A second compose would restore these pixels.
        model.desktop.fill(0);
        model
            .snapshot(|f| assert!(f.bgra.iter().all(|&b| b == 0) && f.dirty.is_some()))
            .unwrap();
        let full = Rect {
            x: 0,
            y: 0,
            width: 320,
            height: 200,
        };
        model.frame(|f| assert_eq!(f.dirty, Some(full))).unwrap();
        model.frame(|f| assert_eq!(f.dirty, None)).unwrap();
        model.damage((70, 40, 80, 50));
        model.snapshot(|_| ()).unwrap();
        let block = Rect {
            x: 64,
            y: 0,
            width: 64,
            height: 64,
        };
        model.frame(|f| assert_eq!(f.dirty, Some(block))).unwrap();
    }
}

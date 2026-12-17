// SPDX-License-Identifier: Apache-2.0
use super::Region;
use rdproto::wire::Result;
use rustix::pipe::{pipe_with, PipeFlags};
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

pub(super) struct Job {
    pub pixels: Vec<u8>,
    pub speed: i32,
    pub kbps: u32,
    pub duration_ms: u32,
}

pub(super) struct Encoded {
    pub data: Vec<u8>,
    pub elapsed: Duration,
}

pub(super) enum Output {
    Picture(Encoded),
    Unchanged,
    Sparse,
}

// A blinking caret or a few changing glyphs must not keep an entire former
// video region lossy. Stop scanning early on ordinary moving pictures.
fn sparse(previous: &[u8], next: &[u8], region: Region) -> bool {
    if previous.is_empty() {
        return false;
    }
    let stride = region.width as usize * 2;
    let cells = usize::from(region.width.div_ceil(64)) * usize::from(region.height.div_ceil(32));
    let mut required = cells.div_ceil(8).max(2);
    for y in (0..region.height as usize).step_by(32) {
        for x in (0..stride).step_by(128) {
            let n = 128.min(stride - x);
            if (y..(y + 32).min(region.height as usize)).any(|row| {
                let i = row * stride + x;
                previous[i..i + n] != next[i..i + n]
            }) {
                required -= 1;
                if required == 0 {
                    return false;
                }
            }
        }
    }
    true
}

pub(super) struct Worker {
    pub wake: File,
    jobs: SyncSender<Job>,
    results: Receiver<Result<Output>>,
    pub busy: bool,
}

impl Worker {
    pub fn start(region: Region) -> io::Result<Self> {
        let (read, write) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?;
        let (wake, mut signal) = (File::from(read), File::from(write));
        let (jobs, requests) = mpsc::sync_channel::<Job>(1);
        let (done, results) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("rmde-vp8".into())
            .spawn(move || {
                let mut encoder = None;
                let mut previous = Vec::new();
                while let Ok(job) = requests.recv() {
                    let start = Instant::now();
                    let result = (|| {
                        if previous == job.pixels {
                            return Ok(Output::Unchanged);
                        }
                        if sparse(&previous, &job.pixels, region) {
                            return Ok(Output::Sparse);
                        }
                        if encoder.is_none() {
                            encoder = Some(rdvp8::Encoder::new(region.coded, job.kbps)?);
                        }
                        let data = encoder.as_mut().unwrap().encode(
                            &job.pixels,
                            (region.width, region.height),
                            job.duration_ms,
                            job.speed,
                            job.kbps,
                        )?;
                        previous = job.pixels;
                        Ok(Output::Picture(Encoded {
                            data,
                            elapsed: start.elapsed(),
                        }))
                    })();
                    // A dropped result receiver revokes this exact prediction chain.
                    if done.send(result).is_err() || signal.write_all(&[1]).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            wake,
            jobs,
            results,
            busy: false,
        })
    }

    pub fn submit(&mut self, job: Job) -> bool {
        if self.busy || self.jobs.try_send(job).is_err() {
            return false;
        }
        self.busy = true;
        true
    }

    pub fn poll(&mut self) -> Option<Result<Output>> {
        if !self.busy {
            return None;
        }
        let mut byte = [0];
        match self.wake.read(&mut byte) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                return None
            }
            _ => {}
        }
        self.busy = false;
        Some(
            self.results
                .try_recv()
                .unwrap_or_else(|_| Err("VP8 worker exited".into())),
        )
    }
}

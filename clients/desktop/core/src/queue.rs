// SPDX-License-Identifier: Apache-2.0
use crate::protocol::{self as wire, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

pub const COMMAND_INTERVAL: Duration = Duration::from_millis(5);
pub const PING_INTERVAL: Duration = Duration::from_secs(5);
const MAX_QUEUED: usize = 1024;

struct Command {
    bytes: Vec<u8>,
    movement: bool,
    clipboard: bool,
}

pub struct Output {
    pub bytes: Vec<u8>,
    pub clipboard: bool,
}

pub struct Outbox {
    commands: VecDeque<Command>,
    applied: Option<u32>,
    /// Screen lanes' newest applied sequences, sent on the control lane.
    lanes: BTreeMap<u32, u32>,
    command_seq: u32,
    pub next_command: Instant,
}

impl Outbox {
    pub fn new(now: Instant) -> Self {
        Self {
            commands: VecDeque::new(),
            applied: None,
            lanes: BTreeMap::new(),
            command_seq: 0,
            next_command: now,
        }
    }

    pub fn command(&mut self, generation: u64, mut value: Value, movement: bool) -> Result<()> {
        value["generation"] = generation.into();
        let clipboard = value["op"] == "clipboard_get";
        let bytes = wire::message(wire::COMMAND, 0, value)?;
        // Transitions are barriers: a later move must not cross a click or key.
        if movement && self.commands.back().is_some_and(|c| c.movement) {
            self.commands.back_mut().unwrap().bytes = bytes;
            return Ok(());
        }
        if self.len() == MAX_QUEUED {
            return Err("outbound queue exceeds 1024 frames".into());
        }
        self.commands.push_back(Command {
            bytes,
            movement,
            clipboard,
        });
        Ok(())
    }

    pub fn batch(&mut self, generation: u64, values: Vec<(Value, bool)>) -> Result<()> {
        let mut staged = Vec::with_capacity(values.len());
        let mut count = self.commands.len();
        let mut tail_move = self.commands.back().is_some_and(|c| c.movement);
        for (mut value, movement) in values {
            if !movement || !tail_move {
                count += 1;
            }
            // Leave room for APPLIED even if the reader has not queued one yet.
            if count >= MAX_QUEUED {
                return Err("input queue full".into());
            }
            tail_move = movement;
            value["generation"] = generation.into();
            let clipboard = value["op"] == "clipboard_get";
            staged.push(Command {
                bytes: wire::message(wire::COMMAND, 0, value)?,
                movement,
                clipboard,
            });
        }
        for command in staged {
            if command.movement && self.commands.back().is_some_and(|c| c.movement) {
                *self.commands.back_mut().unwrap() = command;
            } else {
                self.commands.push_back(command);
            }
        }
        Ok(())
    }

    pub fn acknowledge(&mut self, sequence: u32) -> Result<()> {
        if self.applied.is_none() && self.len() == MAX_QUEUED {
            return Err("outbound queue exceeds 1024 frames".into());
        }
        self.applied = Some(self.applied.unwrap_or(0).max(sequence));
        Ok(())
    }

    pub fn acknowledge_lane(&mut self, lane: u32, sequence: u32) {
        let applied = self.lanes.entry(lane).or_insert(0);
        *applied = (*applied).max(sequence);
    }

    pub fn len(&self) -> usize {
        self.commands.len() + usize::from(self.applied.is_some()) + self.lanes.len()
    }

    pub fn take(&mut self, now: Instant, generation: u64) -> Result<Option<Output>> {
        if let Some((lane, seq)) = self.lanes.pop_first() {
            return wire::message(
                wire::APPLIED,
                seq,
                json!({"generation":generation,"lane":lane}),
            )
            .map(|bytes| {
                Some(Output {
                    bytes,
                    clipboard: false,
                })
            });
        }
        if let Some(seq) = self.applied.take() {
            return wire::message(wire::APPLIED, seq, json!({"generation":generation})).map(
                |bytes| {
                    Some(Output {
                        bytes,
                        clipboard: false,
                    })
                },
            );
        }
        if now < self.next_command || self.commands.is_empty() {
            return Ok(None);
        }
        self.command_seq = self
            .command_seq
            .checked_add(1)
            .ok_or("command sequence exhausted")?;
        let mut command = self.commands.pop_front().unwrap();
        command.bytes[8..12].copy_from_slice(&self.command_seq.to_be_bytes());
        self.next_command = now + COMMAND_INTERVAL;
        Ok(Some(Output {
            bytes: command.bytes,
            clipboard: command.clipboard,
        }))
    }

    pub fn delay(&self, now: Instant) -> Option<Duration> {
        if self.applied.is_some() || !self.lanes.is_empty() {
            Some(Duration::ZERO)
        } else if !self.commands.is_empty() {
            Some(self.next_command.saturating_duration_since(now))
        } else {
            None
        }
    }

    pub fn detach(&mut self, generation: u64) -> Vec<u8> {
        self.commands.clear();
        self.applied = None;
        self.lanes.clear();
        wire::message(
            wire::COMMAND,
            self.command_seq.saturating_add(1),
            json!({"generation":generation,"op":"detach"}),
        )
        .unwrap()
    }
}

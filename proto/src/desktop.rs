// SPDX-License-Identifier: Apache-2.0
//! resize-v1 negotiates a virtual desktop size at login or on request.
use crate::wire::Result;
use serde_json::{json, Value};

pub const EXTENSION: &str = "resize-v1";

/// HELLO's and COMMAND's `desktop_size`, and the fields of DESKTOP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesktopSize {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
}

impl DesktopSize {
    /// Clamp requested dimensions to the protocol bounds and round down to even.
    pub fn fit(width: u32, height: u32) -> Self {
        Self {
            width: width.clamp(640, 3840) & !1,
            height: height.clamp(480, 2160) & !1,
            scale: 1,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if !(640..=3840).contains(&self.width)
            || !(480..=2160).contains(&self.height)
            || self.width % 2 != 0
            || self.height % 2 != 0
            || !(1..=2).contains(&self.scale)
        {
            return Err("invalid desktop size".into());
        }
        Ok(())
    }

    pub fn parse(value: &Value) -> Result<Self> {
        let field = |name: &str| {
            value[name]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| format!("invalid desktop {name}"))
        };
        let size = Self {
            width: field("width")?,
            height: field("height")?,
            scale: field("scale")?,
        };
        size.validate()?;
        Ok(size)
    }

    pub fn json(&self) -> Value {
        json!({"width": self.width, "height": self.height, "scale": self.scale})
    }
}

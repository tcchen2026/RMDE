// SPDX-License-Identifier: Apache-2.0
use crate::wire::Result;
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keyboard {
    pub layout: String,
    pub variant: String,
    pub model: String,
    pub options: String,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            layout: "us".into(),
            variant: String::new(),
            model: "pc105".into(),
            options: String::new(),
        }
    }
}

impl Keyboard {
    pub fn validate(&self) -> Result<()> {
        for name in [&self.layout, &self.variant, &self.model, &self.options] {
            if name.len() > 256
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-,+:".contains(&b))
            {
                return Err("invalid XKB name".into());
            }
        }
        if self.layout.is_empty() || self.model.is_empty() {
            return Err("empty XKB layout or model".into());
        }
        Ok(())
    }

    pub fn parse(value: &Value) -> Result<Self> {
        let fields = value.as_object().ok_or("keyboard must be an object")?;
        let mut result = Self::default();
        for (name, target) in [
            ("layout", &mut result.layout),
            ("variant", &mut result.variant),
            ("model", &mut result.model),
            ("options", &mut result.options),
        ] {
            if let Some(value) = fields.get(name) {
                *target = value.as_str().ok_or("XKB names must be strings")?.into();
            }
        }
        result.validate()?;
        Ok(result)
    }

    pub fn json(&self) -> Value {
        json!({"layout": self.layout, "variant": self.variant, "model": self.model, "options": self.options})
    }
}

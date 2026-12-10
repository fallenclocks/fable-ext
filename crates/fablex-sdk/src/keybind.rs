//! Declarative keybind descriptors and keyboard modifier bitflags aligned with
//! `schemas/manifest.schema.json`.

use std::fmt;

use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

bitflags::bitflags! {
    /// Keyboard modifier flags matching `schemas/manifest.schema.json` (`keybind.modifiers`).
    ///
    /// Serializes to and deserializes from a deduplicated lowercase string array
    /// (`["ctrl", "shift", "alt", "super"]`) in both JSON and TOML.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct Modifiers: u8 {
        /// Control key (`"ctrl"`).
        const CTRL  = 1 << 0;
        /// Shift key (`"shift"`).
        const SHIFT = 1 << 1;
        /// Alt / Option key (`"alt"`).
        const ALT   = 1 << 2;
        /// Super / Windows / Command key (`"super"`).
        const SUPER = 1 << 3;
    }
}

impl Serialize for Modifiers {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut items: [&'static str; 4] = [""; 4];
        let mut count = 0usize;
        if self.contains(Self::CTRL) {
            items[count] = "ctrl";
            count += 1;
        }
        if self.contains(Self::SHIFT) {
            items[count] = "shift";
            count += 1;
        }
        if self.contains(Self::ALT) {
            items[count] = "alt";
            count += 1;
        }
        if self.contains(Self::SUPER) {
            items[count] = "super";
            count += 1;
        }

        let mut seq = serializer.serialize_seq(Some(count))?;
        for item in &items[..count] {
            seq.serialize_element(item)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Modifiers {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ModifiersVisitor;

        impl<'de> Visitor<'de> for ModifiersVisitor {
            type Value = Modifiers;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an array of unique lowercase modifier strings (\"ctrl\", \"shift\", \"alt\", \"super\")")
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut mods = Modifiers::empty();
                while let Some(raw) = seq.next_element::<String>()? {
                    let flag = match raw.as_str() {
                        "ctrl" => Modifiers::CTRL,
                        "shift" => Modifiers::SHIFT,
                        "alt" => Modifiers::ALT,
                        "super" => Modifiers::SUPER,
                        other => {
                            return Err(de::Error::unknown_variant(
                                other,
                                &["ctrl", "shift", "alt", "super"],
                            ));
                        }
                    };
                    if mods.contains(flag) {
                        return Err(de::Error::custom(format!("duplicate modifier '{raw}'")));
                    }
                    mods |= flag;
                }
                Ok(mods)
            }
        }

        deserializer.deserialize_seq(ModifiersVisitor)
    }
}

/// Validation errors for [`KeybindDescriptor`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeybindError {
    /// Keybind identifier failed `^[a-z0-9][a-z0-9_.-]{0,63}$`.
    #[error("invalid keybind id '{id}': {reason}")]
    InvalidId {
        /// The rejected keybind identifier.
        id: String,
        /// Explanation of the constraint violated.
        reason: &'static str,
    },

    /// Keybind label was empty or exceeded 128 characters.
    #[error("invalid keybind label: must be between 1 and 128 Unicode characters (got {len})")]
    InvalidLabel {
        /// Observed Unicode character count.
        len: usize,
    },

    /// Default key name was empty or exceeded 32 characters.
    #[error("invalid default_key: must be between 1 and 32 Unicode characters (got {len})")]
    InvalidDefaultKey {
        /// Observed Unicode character count.
        len: usize,
    },
}

/// Declarative keybind definition matching `schemas/manifest.schema.json` (`$defs.keybind`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeybindDescriptor {
    /// Stable mod-local keybind identifier (`^[a-z0-9][a-z0-9_.-]{0,63}$`).
    pub id: String,
    /// Human-readable label shown in the overlay keybind menu (1..=128 Unicode chars).
    pub label: String,
    /// Default key name (e.g., `"F8"`, `"Insert"`, `"K"`, 1..=32 Unicode chars).
    pub default_key: String,
    /// Optional modifier keys required with `default_key` (defaults to empty).
    #[serde(default)]
    pub modifiers: Modifiers,
    /// Whether this keybind may also be bound to a controller chord (defaults to `false`).
    #[serde(default)]
    pub allow_gamepad_chord: bool,
}

impl KeybindDescriptor {
    /// Validates all field invariants against `schemas/manifest.schema.json` (`$defs.keybind`).
    pub fn validate(&self) -> Result<(), KeybindError> {
        let id_bytes = self.id.as_bytes();
        if id_bytes.is_empty() || id_bytes.len() > 64 {
            return Err(KeybindError::InvalidId {
                id: self.id.clone(),
                reason: "id must be between 1 and 64 ASCII characters",
            });
        }
        if !matches!(id_bytes[0], b'a'..=b'z' | b'0'..=b'9') {
            return Err(KeybindError::InvalidId {
                id: self.id.clone(),
                reason: "id must start with a lowercase ASCII letter or digit",
            });
        }
        if !id_bytes[1..]
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
        {
            return Err(KeybindError::InvalidId {
                id: self.id.clone(),
                reason: "id may only contain lowercase ASCII letters, digits, '_', '.', or '-'",
            });
        }

        let label_len = self.label.chars().count();
        if label_len == 0 || label_len > 128 {
            return Err(KeybindError::InvalidLabel { len: label_len });
        }

        let key_len = self.default_key.chars().count();
        if key_len == 0 || key_len > 32 {
            return Err(KeybindError::InvalidDefaultKey { len: key_len });
        }

        Ok(())
    }
}

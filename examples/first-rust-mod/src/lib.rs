//! Playtime Tracker: the finished mod from the "Your first Rust mod" tutorial.
//!
//! Build and run it in the mock game (a quick check; then try it in Fable with `fablex dev`):
//!   cargo build --manifest-path examples/first-rust-mod/Cargo.toml
//!   fablex run examples/first-rust-mod

use fablex_sdk::{export_fablex_plugin, FablexLogLevel, FablexPlugin, HostApi, KeptHost, SdkError};
use serde::{Deserialize, Serialize};

const MOD_ID: &str = "first-rust-mod";
const COSAVE_KEY: &str = "total_seconds";

/// Settings from `config.defaults.toml` (and the player's `_config/first-rust-mod.toml`).
#[derive(Debug, Deserialize)]
#[serde(default)]
struct Settings {
    milestone_seconds: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            milestone_seconds: 60.0,
        }
    }
}

/// Sent to other mods (Lua or native) on the `first-rust-mod.milestone` topic.
#[derive(Debug, Serialize)]
struct Milestone {
    total_seconds: f32,
}

/// Counts play time across sessions.
#[derive(Debug, Default)]
pub struct PlaytimeTracker {
    host: Option<KeptHost>,
    settings: Settings,
    /// False in the main menu, where no save is loaded.
    playing: bool,
    total_seconds: f32,
    next_milestone: f32,
}

impl PlaytimeTracker {
    /// Adds a frame's time; returns the milestone reached, if any.
    fn advance(&mut self, dt_seconds: f32) -> Option<f32> {
        self.total_seconds += dt_seconds;
        if self.total_seconds < self.next_milestone {
            return None;
        }
        let reached = self.next_milestone;
        self.next_milestone += self.settings.milestone_seconds.max(0.1);
        Some(reached)
    }
}

impl FablexPlugin for PlaytimeTracker {
    fn mod_id(&self) -> &str {
        MOD_ID
    }

    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        self.settings = host.config::<Settings>().unwrap_or_default();
        self.host = Some(host.keep()?);
        Ok(())
    }

    /// Runs after each save the player loads, so the co-save has that save's data.
    fn on_world_ready(&mut self) -> Result<(), SdkError> {
        let Some(host) = &self.host else {
            return Ok(());
        };
        let api = host.api()?;
        // Pick up where the last session in this save stopped.
        self.total_seconds = match api.cosave()?.get(COSAVE_KEY)? {
            Some(bytes) => String::from_utf8_lossy(&bytes).parse().unwrap_or(0.0),
            None => 0.0,
        };
        self.next_milestone = self.total_seconds + self.settings.milestone_seconds;
        self.playing = true;
        api.log(
            FablexLogLevel::Info,
            &format!("Playtime Tracker ready ({:.0} s played so far)", self.total_seconds),
        )?;
        Ok(())
    }

    fn on_tick(&mut self, dt_seconds: f32) -> Result<(), SdkError> {
        if !self.playing {
            return Ok(());
        }
        let Some(reached) = self.advance(dt_seconds) else {
            return Ok(());
        };
        let Some(host) = &self.host else {
            return Ok(());
        };
        let api = host.api()?;
        api.log(FablexLogLevel::Info, &format!("Milestone: {reached:.0} s played"))?;
        api.emit_event(
            "first-rust-mod.milestone",
            &Milestone {
                total_seconds: reached,
            },
        )?;
        api.cosave()?
            .set(COSAVE_KEY, self.total_seconds.to_string().as_bytes())?;
        Ok(())
    }
}

export_fablex_plugin!(PlaytimeTracker);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn milestones_fire_once_per_interval() {
        let mut t = PlaytimeTracker {
            settings: Settings {
                milestone_seconds: 1.0,
            },
            next_milestone: 1.0,
            ..PlaytimeTracker::default()
        };
        let hits: Vec<f32> = (0..150).filter_map(|_| t.advance(1.0 / 60.0)).collect();
        assert_eq!(hits, vec![1.0, 2.0]);
    }
}

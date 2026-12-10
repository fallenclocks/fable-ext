//! __NAME__ (`__MOD_ID__`): a FableExt native plugin in Rust.
//!
//! Build:   cargo build
//! Run:     fablex run .        (finds target/debug automatically)

use fablex_sdk::{export_fablex_plugin, FablexLogLevel, FablexPlugin, HostApi, KeptHost, SdkError};

/// The plugin. FableExt creates one with `Default` when it loads the DLL.
#[derive(Debug, Default)]
pub struct __STRUCT__Plugin {
    /// Host handle kept from `on_register` so later callbacks can log and send events.
    host: Option<KeptHost>,
}

impl FablexPlugin for __STRUCT__Plugin {
    fn mod_id(&self) -> &str {
        "__MOD_ID__"
    }

    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        host.log(FablexLogLevel::Info, "Hello from __MOD_ID__!")?;
        self.host = Some(host.keep()?);
        Ok(())
    }

    fn on_world_ready(&mut self) -> Result<(), SdkError> {
        if let Some(host) = &self.host {
            host.log(FablexLogLevel::Info, "The world is ready.");
        }
        Ok(())
    }
}

export_fablex_plugin!(__STRUCT__Plugin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_id_matches_manifest() {
        assert_eq!(__STRUCT__Plugin::default().mod_id(), "__MOD_ID__");
    }
}

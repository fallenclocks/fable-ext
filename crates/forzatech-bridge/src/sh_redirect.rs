//! FableExt's VFS redirects as a Sledgehammer file-open policy.
//!
//! On `[core] runtime = "sledgehammer"`, `sledgehammer-io` owns the `CreateFileW` and
//! DirectStorage `IDStorageFactory::OpenFile` detours and asks a
//! [`RedirectPolicy`] what to open. [`VfsRedirectPolicy`] answers from the same
//! [`VfsOverrideTable`] FableExt's own detours use, with the same suffix matching, hit
//! counters and recon lines, so mods see identical redirects on both paths.

use std::sync::Arc;

use sledgehammer_io::files::{OpenApi, OpenRequest, RedirectPolicy, WidePath};

use crate::recon::ReconLogger;
use crate::vfs::VfsOverrideTable;

/// Answers Sledgehammer's file-open hooks from FableExt's [`VfsOverrideTable`].
#[derive(Debug)]
pub struct VfsRedirectPolicy {
    vfs: Arc<VfsOverrideTable>,
    recon: Option<Arc<ReconLogger>>,
}

impl VfsRedirectPolicy {
    /// A policy over `vfs`. With `recon`, opens and redirects are written to the recon
    /// log while recon is on, as FableExt's own detours do.
    #[must_use]
    pub fn new(vfs: Arc<VfsOverrideTable>, recon: Option<Arc<ReconLogger>>) -> Self {
        Self { vfs, recon }
    }
}

fn record(recon: &ReconLogger, api: OpenApi, line: String) {
    match api {
        OpenApi::CreateFileW => recon.record_vfs(line),
        _ => recon.record_directstorage(line),
    }
}

fn api_label(api: OpenApi) -> &'static str {
    match api {
        OpenApi::CreateFileW => "CreateFileW",
        _ => "IDStorageFactory::OpenFile",
    }
}

impl RedirectPolicy for VfsRedirectPolicy {
    fn redirect(&self, request: &OpenRequest<'_>, open: &mut dyn FnMut(WidePath<'_>)) {
        let raw = request.path();
        let api = request.api();
        // Level 0 save-folder trigger (F-27): zero heap allocation on the hot path.
        if api == OpenApi::CreateFileW {
            let _ = fablex_bridge_api::level0_save_observer()
                .observe_wide(raw, request.access().writes());
        }
        // Hot path: no heap allocation unless recon logging is switched on.
        let recon = self.recon.as_deref().filter(|r| r.is_enabled());
        if let Some(recon) = recon {
            let verb = if api == OpenApi::CreateFileW {
                "CreateFileW open"
            } else {
                "IDStorageFactory::OpenFile"
            };
            record(
                recon,
                api,
                format!("{verb} {}", String::from_utf16_lossy(raw)),
            );
        }
        let _ = self.vfs.resolve_wide(raw, |target| {
            let Some(path) = WidePath::from_nul_terminated(target.disk_path_wide()) else {
                return;
            };
            if let Some(recon) = recon {
                record(
                    recon,
                    api,
                    format!(
                        "{} redirect {} -> {}",
                        api_label(api),
                        String::from_utf16_lossy(raw),
                        target.disk_path().display()
                    ),
                );
            }
            open(path);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::{OverrideSource, VPath};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn policy_with(vpath: &str, disk: &str) -> (VfsRedirectPolicy, Arc<VfsOverrideTable>) {
        let vfs = Arc::new(VfsOverrideTable::new(None));
        vfs.mount(
            &VPath::new(vpath).unwrap(),
            &OverrideSource::FilePath(disk.into()),
        )
        .unwrap();
        (VfsRedirectPolicy::new(Arc::clone(&vfs), None), vfs)
    }

    fn ask(policy: &VfsRedirectPolicy, api: OpenApi, path: &str) -> Vec<String> {
        let raw = wide(path);
        let mut opened = Vec::new();
        policy.redirect(&OpenRequest::new(api, &raw), &mut |p| {
            opened.push(String::from_utf16_lossy(p.units()));
        });
        opened
    }

    #[test]
    fn redirects_a_mounted_suffix_on_both_apis() {
        let (policy, vfs) = policy_with("data/world/weather.bxml", "/mods/a/weather.bxml");
        for api in [OpenApi::CreateFileW, OpenApi::DirectStorageOpenFile] {
            let opened = ask(&policy, api, r"C:\Game\Data\World\weather.bxml");
            assert_eq!(opened.len(), 1, "{api:?}");
            assert!(opened[0].ends_with("weather.bxml"), "{opened:?}");
            assert!(opened[0].contains("mods"), "{opened:?}");
        }
        assert_eq!(
            vfs.hit_count(&VPath::new("data/world/weather.bxml").unwrap()),
            2
        );
    }

    #[test]
    fn leaves_other_paths_alone() {
        let (policy, _vfs) = policy_with("data/world/weather.bxml", "/mods/a/weather.bxml");
        assert!(ask(
            &policy,
            OpenApi::CreateFileW,
            r"C:\Game\Data\World\other.bxml"
        )
        .is_empty());
        assert!(ask(&policy, OpenApi::CreateFileW, "").is_empty());
    }

    #[test]
    fn matches_fablex_own_resolution() {
        let (policy, vfs) = policy_with("media/hero.bin", "/mods/b/hero.bin");
        for path in [
            r"\\?\C:\Game\Media\Hero.bin",
            "C:/Game/media/hero.bin",
            r"media\hero.bin",
            r"C:\Game\media\hero.bin.bak",
        ] {
            let expected = vfs.resolve_open_path(path).map(|p| p.display().to_string());
            let opened = ask(&policy, OpenApi::CreateFileW, path).pop();
            assert_eq!(opened, expected, "{path}");
        }
    }
}

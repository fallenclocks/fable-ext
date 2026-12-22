//! FableExt's VFS redirects as a Sledgehammer file-open policy.
//!
//! On `[core] runtime = "sledgehammer"`, `sledgehammer-io` owns the `CreateFileW` and
//! DirectStorage `IDStorageFactory::OpenFile` detours and asks a
//! [`RedirectPolicy`] what to open. [`VfsRedirectPolicy`] answers from the same
//! [`VfsOverrideTable`] FableExt's own detours use, with the same suffix matching, hit
//! counters and recon lines, so mods see identical redirects on both paths.

use std::sync::Arc;

use sledgehammer_io::files::{OpenApi, OpenRequest, RedirectPolicy, WidePath};

use crate::game_folder::{may_change_file, reads_file};
use crate::recon::ReconLogger;
use crate::vfs::{tl_in_hook_active, NotRedirected, VfsOverrideTable};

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
        // FableExt itself is reading one of the game's own files.
        if tl_in_hook_active() {
            return;
        }
        let raw = request.path();
        let api = request.api();
        // Level 0 save-folder trigger (F-27): zero heap allocation on the hot path.
        let writes = request.access().writes();
        if api == OpenApi::CreateFileW && (writes || reads_file(request.access().desired_access)) {
            let _ = fablex_bridge_api::level0_save_observer().observe_wide(raw, writes);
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
        let access = request.access();
        let may_change = may_change_file(access.desired_access, access.creation_disposition);
        let outcome = self.vfs.resolve_open(raw, may_change, |target| {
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
        if let (Some(recon), Some(note)) =
            (recon, outcome.err().and_then(NotRedirected::recon_note))
        {
            record(
                recon,
                api,
                format!(
                    "{} {note} {}",
                    api_label(api),
                    String::from_utf16_lossy(raw)
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::{OverrideSource, VPath};
    use sledgehammer_io::files::OpenAccess;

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
    fn fableext_reads_the_games_own_file_past_a_redirect() {
        let (policy, _) = policy_with("data/prices.bxml", "/mods/a/prices.bxml");
        let open = || ask(&policy, OpenApi::CreateFileW, r"C:\Game\Data\prices.bxml").len();
        crate::game_folder::without_redirects(|| assert_eq!((open(), open()), (0, 0)));
        assert_eq!(open(), 1);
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

    /// `#392`: a write, a delete or a truncating open must never reach a mod's file.
    #[test]
    fn opens_that_could_change_the_file_keep_their_own_path() {
        const READ: u32 = 0x8000_0000;
        let (policy, vfs) = policy_with("data/settings.xml", "/mods/a/settings.xml");
        let raw = wide(r"C:\Game\Data\settings.xml");
        let redirected = |desired_access, creation_disposition| {
            let request = OpenRequest::new(OpenApi::CreateFileW, &raw).with_access(OpenAccess {
                desired_access,
                creation_disposition,
            });
            let mut opened = false;
            policy.redirect(&request, &mut |_| opened = true);
            opened
        };
        assert!(redirected(READ, 3));
        for (access, disposition) in [
            (0x4000_0000, 2),        // GENERIC_WRITE, CREATE_ALWAYS
            (READ | 0x4000_0000, 3), // read and write
            (READ, 5),               // TRUNCATE_EXISTING
            (0x0001_0000, 3),        // DELETE
        ] {
            assert!(
                !redirected(access, disposition),
                "{access:#x} {disposition}"
            );
        }
        let hits = vfs.hit_count(&VPath::new("data/settings.xml").unwrap());
        assert_eq!(hits, 1, "only the read counts as served");
    }

    #[test]
    fn recon_names_the_opens_that_were_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("game/Fable.exe");
        let vfs = Arc::new(
            VfsOverrideTable::new(None)
                .within(crate::game_folder::GameFolders::for_game(Some(&exe), None)),
        );
        vfs.mount(
            &VPath::new("data/settings.xml").unwrap(),
            &OverrideSource::FilePath("/mods/a/settings.xml".into()),
        )
        .unwrap();
        let recon = Arc::new(ReconLogger::new(true, Some(tmp.path())));
        let policy = VfsRedirectPolicy::new(vfs, Some(Arc::clone(&recon)));

        let inside = tmp.path().join("game/data/settings.xml");
        let outside = tmp.path().join("other/data/settings.xml");
        assert_eq!(
            ask(&policy, OpenApi::CreateFileW, inside.to_str().unwrap()).len(),
            1
        );
        assert!(ask(&policy, OpenApi::CreateFileW, outside.to_str().unwrap()).is_empty());
        let raw = wide(inside.to_str().unwrap());
        let write = OpenRequest::new(OpenApi::CreateFileW, &raw).with_access(OpenAccess {
            desired_access: 0x4000_0000,
            creation_disposition: 2,
        });
        policy.redirect(&write, &mut |_| panic!("a write must not be redirected"));

        recon.flush_vfs_events();
        let log = format!("{:?}", recon.events());
        assert!(log.contains("outside the game folder"), "{log}");
        assert!(log.contains("opens it for writing"), "{log}");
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

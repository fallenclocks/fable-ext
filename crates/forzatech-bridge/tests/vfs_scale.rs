//! Scale checks for the VFS redirect table: boot mounts every replaced file in one batch,
//! and the cost must grow linearly with the file count.
//!
//! `cargo test -p forzatech-bridge --release --test vfs_scale -- --ignored --nocapture`
//! prints the 1k / 5k / 20k benchmark.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use fablex_bridge_api::{OverrideSource, VPath};
use forzatech_bridge::vfs::VfsOverrideTable;

fn batch(n: usize) -> Vec<(VPath, OverrideSource)> {
    (0..n)
        .map(|i| {
            (
                VPath::new(format!("Media/Characters/Body/mesh_{i:06}.modelbin")).unwrap(),
                OverrideSource::FilePath(PathBuf::from(format!("C:/mods/body/{i:06}.modelbin"))),
            )
        })
        .collect()
}

fn mount_batch(n: usize) -> (VfsOverrideTable, Duration) {
    let mounts = batch(n);
    let vfs = VfsOverrideTable::new(None);
    let start = Instant::now();
    let handles = vfs.mount_many(mounts.iter().map(|(v, s)| (v, s))).unwrap();
    let took = start.elapsed();
    assert_eq!(handles.len(), n);
    assert_eq!(vfs.mounted_vpath_count(), n);
    (vfs, took)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[test]
fn twenty_thousand_files_mount_in_one_batch_quickly() {
    // One-at-a-time mounting took about 465 s for 20k files in a release build. A batch
    // takes well under a second there; the bound is loose for slow debug CI runners.
    let (vfs, took) = mount_batch(20_000);
    assert!(
        took < Duration::from_secs(20),
        "20k batch mount took {took:?}"
    );

    let hit = wide(r"C:\Games\Fable\Media\Characters\Body\mesh_012345.modelbin");
    let got = vfs.resolve_wide(&hit, |t| t.disk_path().to_path_buf());
    assert_eq!(got, Some(PathBuf::from("C:/mods/body/012345.modelbin")));
    let miss = wide(r"C:\Games\Fable\Media\Textures\rock.swatchbin");
    assert!(vfs.resolve_wide(&miss, |_| ()).is_none());
}

#[test]
fn batch_unmount_removes_everything_in_one_pass() {
    let mounts = batch(5_000);
    let vfs = VfsOverrideTable::new(None);
    let handles = vfs.mount_many(mounts.iter().map(|(v, s)| (v, s))).unwrap();
    let start = Instant::now();
    vfs.unmount_many(&handles).unwrap();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(vfs.mounted_vpath_count(), 0);
}

#[test]
#[ignore = "benchmark: run with --release --ignored --nocapture"]
fn bench_mount_scaling() {
    for n in [1_000usize, 5_000, 20_000] {
        let (vfs, took) = mount_batch(n);
        let path = wide(r"C:\Games\Fable\Media\Characters\Body\mesh_000500.modelbin");
        let miss = wide(r"C:\Games\Fable\Media\Textures\World\rock_00123.swatchbin");
        let start = Instant::now();
        for _ in 0..100_000 {
            std::hint::black_box(vfs.resolve_wide(&path, |t| t.disk_path_wide().len()));
            std::hint::black_box(vfs.resolve_wide(&miss, |t| t.disk_path_wide().len()));
        }
        let lookup = start.elapsed() / 200_000;
        println!("{n:>6} files: batch mount {took:?}, average lookup {lookup:?}");
    }
}

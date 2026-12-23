//! Background flight-recorder chunk writer (`_runtime/flight/`) and `.fablex-repro`
//! (`fablex.repro/1`, Appendix B.8) packer/loader (`F-77`).
//!
//! * [`FlightChunkWriter`] implements [`fablex_bridge_api::RecordSink`] using a bounded channel
//!   and a dedicated worker thread so the game's render thread never blocks on disk I/O. It
//!   rotates chunk files every `chunk_frames` (default 1800 frames = ~30 s at 60 FPS) and
//!   retains at most [`MAX_RETAINED_CHUNKS`] (2 chunks = ~60 s).
//! * [`collect_flight_chunks`] reads existing `_runtime/flight/chunk_*.jsonl` files as-is for
//!   crash bundles so the crash path does zero work.
//! * [`pack_repro_zip`] / [`load_repro_zip`] create and load Appendix B.8 `.fablex-repro`
//!   archives containing ONLY `manifest.json`, `bridge.jsonl`, `cosave.fablex`, `log.jsonl`,
//!   `settings.toml`, and optional `causal.json` — never game files or mod files.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};

use fablex_bridge_api::{FlightRecord, RecordSink};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Appendix B.8 schema identifier for `.fablex-repro` archives.
pub const REPRO_SCHEMA: &str = "fablex.repro/1";

/// Default number of frames per chunk (~30 seconds at 60 FPS).
pub const DEFAULT_CHUNK_FRAMES: u64 = 1_800;

/// Maximum number of flight chunks retained under `_runtime/flight/` (~60 seconds).
pub const MAX_RETAINED_CHUNKS: usize = 2;

/// Bounded queue depth between bridge calls and the background chunk writer thread.
const CHANNEL_CAPACITY: usize = 4_096;

/// Allowed member filenames inside a `fablex.repro/1` archive (never game or mod files).
const ALLOWED_REPRO_MEMBERS: &[&str] = &[
    "manifest.json",
    "bridge.jsonl",
    "cosave.fablex",
    "log.jsonl",
    "settings.toml",
    "causal.json",
];

enum WriterMsg {
    Record(FlightRecord),
    Flush(mpsc::Sender<()>),
    Shutdown,
}

/// Worker-thread JSONL chunk writer keeping the last [`MAX_RETAINED_CHUNKS`] chunks under
/// `<flight_dir>/chunk_<seq:06>.jsonl`.
pub struct FlightChunkWriter {
    flight_dir: PathBuf,
    tx: Mutex<Option<SyncSender<WriterMsg>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for FlightChunkWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlightChunkWriter")
            .field("flight_dir", &self.flight_dir)
            .finish_non_exhaustive()
    }
}

impl FlightChunkWriter {
    /// Spawns a background worker writing flight chunks into `flight_dir` (e.g. `_runtime/flight`).
    /// Removes the chunks of the last session: their higher numbers would make them look newer.
    pub fn spawn(flight_dir: impl Into<PathBuf>, chunk_frames: u64) -> io::Result<Self> {
        let flight_dir = flight_dir.into();
        fs::create_dir_all(&flight_dir)?;
        prune_old_chunks(&flight_dir, 0);
        let chunk_frames = chunk_frames.max(1);
        let (tx, rx) = mpsc::sync_channel::<WriterMsg>(CHANNEL_CAPACITY);
        let dir_clone = flight_dir.clone();
        let worker = thread::Builder::new()
            .name("fablex-flight-writer".to_owned())
            .spawn(move || run_chunk_worker(&dir_clone, chunk_frames, rx))?;
        Ok(Self {
            flight_dir,
            tx: Mutex::new(Some(tx)),
            worker: Mutex::new(Some(worker)),
        })
    }

    /// Directory where chunk files are written.
    #[must_use]
    pub fn flight_dir(&self) -> &Path {
        &self.flight_dir
    }

    /// Waits for all queued records to be flushed to disk by the worker thread.
    pub fn flush(&self) {
        let sender = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(tx) = sender {
            let (ack_tx, ack_rx) = mpsc::channel();
            if tx.send(WriterMsg::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
        }
    }

    /// Flushes and cleanly terminates the background worker thread.
    pub fn shutdown(&self) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(WriterMsg::Shutdown);
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for FlightChunkWriter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl RecordSink for FlightChunkWriter {
    fn push(&self, record: FlightRecord) {
        let guard = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref tx) = *guard {
            // Never block the game's render/gameplay thread if the disk falls behind.
            if let Err(TrySendError::Full(_)) = tx.try_send(WriterMsg::Record(record)) {
                // Drop overflow line rather than stalling the frame.
            }
        }
    }
}

fn chunk_path(flight_dir: &Path, chunk_index: u64) -> PathBuf {
    flight_dir.join(format!("chunk_{chunk_index:06}.jsonl"))
}

fn prune_old_chunks(flight_dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(flight_dir) else {
        return;
    };
    let mut chunks: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("chunk_") && n.ends_with(".jsonl"))
        })
        .collect();
    chunks.sort();
    while chunks.len() > keep {
        let oldest = chunks.remove(0);
        let _ = fs::remove_file(oldest);
    }
}

fn run_chunk_worker(flight_dir: &Path, chunk_frames: u64, rx: mpsc::Receiver<WriterMsg>) {
    let mut active_chunk_id: Option<u64> = None;
    let mut writer: Option<BufWriter<File>> = None;
    let mut header_line: Option<String> = None;

    let open_chunk = |chunk_id: u64, hdr: Option<&str>| -> Option<BufWriter<File>> {
        let path = chunk_path(flight_dir, chunk_id);
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&path)
            .ok()?;
        let mut bw = BufWriter::new(file);
        if let Some(h) = hdr {
            let _ = bw.write_all(h.as_bytes());
            let _ = bw.write_all(b"\n");
        }
        prune_old_chunks(flight_dir, MAX_RETAINED_CHUNKS);
        Some(bw)
    };

    loop {
        // The process can end at any moment, and the last records matter most. So nothing stays
        // in the buffer while there is time to write it.
        let msg = match rx.try_recv() {
            Ok(msg) => msg,
            Err(_) => {
                if let Some(ref mut w) = writer {
                    let _ = w.flush();
                }
                let Ok(msg) = rx.recv() else {
                    break;
                };
                msg
            }
        };
        match msg {
            WriterMsg::Record(rec) => {
                let Ok(line) = serde_json::to_string(&rec) else {
                    continue;
                };
                if matches!(
                    rec.event,
                    fablex_bridge_api::BridgeEvent::SessionHeader { .. }
                ) {
                    header_line = Some(line.clone());
                }
                let target_chunk = rec.frame / chunk_frames;
                if active_chunk_id != Some(target_chunk) {
                    if let Some(ref mut w) = writer {
                        let _ = w.flush();
                    }
                    // On chunk 0, SessionHeader is written directly as the first record; on
                    // rotated chunks (> 0) prepend the cached header so each chunk is self-contained.
                    let prepend = (target_chunk > 0)
                        .then_some(header_line.as_deref())
                        .flatten();
                    writer = open_chunk(target_chunk, prepend);
                    active_chunk_id = Some(target_chunk);
                }
                if let Some(ref mut w) = writer {
                    let _ = w.write_all(line.as_bytes());
                    let _ = w.write_all(b"\n");
                }
            }
            WriterMsg::Flush(ack) => {
                if let Some(ref mut w) = writer {
                    let _ = w.flush();
                }
                let _ = ack.send(());
            }
            WriterMsg::Shutdown => {
                if let Some(ref mut w) = writer {
                    let _ = w.flush();
                }
                break;
            }
        }
    }
}

/// Reads up to [`MAX_RETAINED_CHUNKS`] newest flight chunks under `<runtime_dir>/flight/` as-is
/// for attaching to a crash bundle (zero work on the crashing process).
#[must_use]
pub fn collect_flight_chunks(runtime_dir: &Path) -> Vec<(String, Vec<u8>)> {
    let flight_dir = runtime_dir.join("flight");
    let Ok(entries) = fs::read_dir(&flight_dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_owned();
            if name.starts_with("chunk_") && name.ends_with(".jsonl") {
                Some((name, e.path()))
            } else {
                None
            }
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if files.len() > MAX_RETAINED_CHUNKS {
        let keep_from = files.len() - MAX_RETAINED_CHUNKS;
        files.drain(..keep_from);
    }
    let mut out = Vec::with_capacity(files.len());
    for (name, path) in files {
        if let Ok(bytes) = fs::read(&path) {
            out.push((name, bytes));
        }
    }
    out
}

/// First and last recorded frame numbers in a `.fablex-repro` manifest (Appendix B.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproFrames {
    /// First recorded frame number.
    pub first: u64,
    /// Last recorded frame number.
    pub last: u64,
}

/// One loaded mod's identity and BLAKE3 digest in a `.fablex-repro` manifest (Appendix B.8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproModEntry {
    /// Lowercase mod identifier.
    pub mod_id: String,
    /// SemVer mod version string.
    pub version: String,
    /// Content digest formatted as `"blake3:<64 lowercase hex>"`.
    pub digest: String,
}

/// Manifest (`manifest.json`) inside a `.fablex-repro` archive (`fablex.repro/1`, Appendix B.8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproManifest {
    /// Must equal [`REPRO_SCHEMA`].
    pub schema: String,
    /// FableExt version string that recorded the session.
    pub fablex_version: String,
    /// Executable SHA-256 hex digest (or empty/zeros for mock builds).
    pub exe_sha256: String,
    /// Deterministic session PRNG seed used to seed every mod's `math.random`.
    pub seed: u64,
    /// Frame span covered by `bridge.jsonl`.
    pub frames: ReproFrames,
    /// Resolved mod load order with each mod's BLAKE3 digest.
    pub load_order: Vec<ReproModEntry>,
    /// Member filenames included in the zip (excluding `manifest.json`).
    pub files: Vec<String>,
}

/// Unpacked contents of a validated `.fablex-repro` archive.
#[derive(Debug, Clone)]
pub struct LoadedRepro {
    /// Parsed Appendix B.8 manifest.
    pub manifest: ReproManifest,
    /// UTF-8 JSONL flight recording (`bridge.jsonl`).
    pub bridge_jsonl: String,
    /// Co-save bytes captured at the start of the recording window (`cosave.fablex`).
    pub cosave_bytes: Vec<u8>,
    /// UTF-8 JSONL session log (`log.jsonl`).
    pub log_jsonl: String,
    /// Runtime settings snapshot (`settings.toml`).
    pub settings_toml: String,
    /// Optional causal fault summary (`causal.json`).
    pub causal_json: Option<String>,
}

/// Computes a deterministic `"blake3:<64hex>"` digest over a mod directory's regular files
/// (sorted relative paths, excluding transient `.git` / `target` folders), streaming file
/// contents so multi-GB asset packs never allocate full-file buffers.
pub fn digest_mod_dir(mod_dir: &Path) -> io::Result<String> {
    let mut rel_paths = Vec::new();
    collect_files_recursive(mod_dir, mod_dir, &mut rel_paths)?;
    rel_paths.sort();
    let mut hasher = blake3::Hasher::new();
    for rel in rel_paths {
        hasher.update(rel.as_bytes());
        hasher.update(&[0u8]);
        let mut file = File::open(mod_dir.join(&rel))?;
        let declared_len = file.metadata()?.len();
        hasher.update(&declared_len.to_le_bytes());
        let read_total = io::copy(&mut file, &mut hasher)?;
        if read_total != declared_len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("file '{rel}' changed size during digest ({read_total} != {declared_len})"),
            ));
        }
    }
    Ok(format!("blake3:{}", hasher.finalize().to_hex()))
}

fn collect_files_recursive(root: &Path, cur: &Path, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(cur)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".git" || name_str == "target" {
            continue;
        }
        if path.is_dir() {
            collect_files_recursive(root, &path, out)?;
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    Ok(())
}

/// Packs a clean-room `fablex.repro/1` archive to `out_path`.
///
/// Writes ONLY `manifest.json`, `bridge.jsonl`, `cosave.fablex`, `log.jsonl`, `settings.toml`,
/// and optional `causal.json` — never game files or mod files.
pub fn pack_repro_zip(
    out_path: &Path,
    mut manifest: ReproManifest,
    bridge_jsonl: &str,
    cosave_bytes: &[u8],
    log_jsonl: &str,
    settings_toml: &str,
    causal_json: Option<&str>,
) -> io::Result<()> {
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    manifest.schema = REPRO_SCHEMA.to_owned();
    let mut files = vec![
        "bridge.jsonl".to_owned(),
        "cosave.fablex".to_owned(),
        "log.jsonl".to_owned(),
        "settings.toml".to_owned(),
    ];
    if causal_json.is_some() {
        files.push("causal.json".to_owned());
    }
    manifest.files = files;

    let file = File::create(out_path)?;
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let manifest_json = serde_json::to_string_pretty(&manifest).map_err(io::Error::other)?;
    writer
        .start_file("manifest.json", opts)
        .map_err(io::Error::other)?;
    writer.write_all(manifest_json.as_bytes())?;

    writer
        .start_file("bridge.jsonl", opts)
        .map_err(io::Error::other)?;
    writer.write_all(bridge_jsonl.as_bytes())?;

    writer
        .start_file("cosave.fablex", opts)
        .map_err(io::Error::other)?;
    writer.write_all(cosave_bytes)?;

    writer
        .start_file("log.jsonl", opts)
        .map_err(io::Error::other)?;
    writer.write_all(log_jsonl.as_bytes())?;

    writer
        .start_file("settings.toml", opts)
        .map_err(io::Error::other)?;
    writer.write_all(settings_toml.as_bytes())?;

    if let Some(causal) = causal_json {
        writer
            .start_file("causal.json", opts)
            .map_err(io::Error::other)?;
        writer.write_all(causal.as_bytes())?;
    }

    writer.finish().map_err(io::Error::other)?;
    Ok(())
}

/// Loads and validates a `.fablex-repro` archive (`fablex.repro/1`), rejecting unknown member
/// files so game or mod assets can never sneak into a repro bundle.
pub fn load_repro_zip(path: &Path) -> Result<LoadedRepro, String> {
    let file =
        File::open(path).map_err(|e| format!("failed to open repro '{}': {e}", path.display()))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("invalid zip archive '{}': {e}", path.display()))?;

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("failed reading zip entry {i}: {e}"))?;
        let name = entry
            .name()
            .map_err(|e| format!("invalid zip entry name {i}: {e}"))?
            .into_owned();
        if !ALLOWED_REPRO_MEMBERS.contains(&name.as_str()) {
            return Err(format!(
                "repro archive '{}' contains unexpected member '{name}' (repro archives must not carry game or mod files)",
                path.display()
            ));
        }
    }

    let read_text = |arch: &mut ZipArchive<File>, name: &str| -> Result<String, String> {
        let mut entry = arch
            .by_name(name)
            .map_err(|e| format!("repro archive missing '{name}': {e}"))?;
        let mut buf = String::new();
        entry
            .read_to_string(&mut buf)
            .map_err(|e| format!("failed reading '{name}': {e}"))?;
        Ok(buf)
    };

    let manifest_raw = read_text(&mut archive, "manifest.json")?;
    let manifest: ReproManifest = serde_json::from_str(&manifest_raw)
        .map_err(|e| format!("invalid repro manifest.json: {e}"))?;
    if manifest.schema != REPRO_SCHEMA {
        return Err(format!(
            "unsupported repro schema '{}' (expected '{REPRO_SCHEMA}')",
            manifest.schema
        ));
    }

    let bridge_jsonl = read_text(&mut archive, "bridge.jsonl")?;
    let cosave_bytes = {
        let mut entry = archive
            .by_name("cosave.fablex")
            .map_err(|e| format!("repro archive missing 'cosave.fablex': {e}"))?;
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed reading 'cosave.fablex': {e}"))?;
        buf
    };
    let log_jsonl = read_text(&mut archive, "log.jsonl")?;
    let settings_toml = read_text(&mut archive, "settings.toml")?;
    let causal_json = match archive.by_name("causal.json") {
        Ok(mut entry) => {
            let mut buf = String::new();
            entry
                .read_to_string(&mut buf)
                .map_err(|e| format!("failed reading 'causal.json': {e}"))?;
            Some(buf)
        }
        Err(_) => None,
    };

    Ok(LoadedRepro {
        manifest,
        bridge_jsonl,
        cosave_bytes,
        log_jsonl,
        settings_toml,
        causal_json,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fablex_bridge_api::{BridgeEvent, GameBuildInfo};
    use tempfile::tempdir;

    #[test]
    fn a_crash_leaves_the_records_of_its_own_session() {
        let tmp = tempdir().unwrap();
        let runtime_dir = tmp.path().join("_runtime");
        let record = |frame| FlightRecord {
            seq: frame,
            frame,
            event: BridgeEvent::Frame { dt_seconds: 0.5 },
        };
        let long = FlightChunkWriter::spawn(runtime_dir.join("flight"), 10).unwrap();
        (0..95).for_each(|frame| long.push(record(frame)));
        long.shutdown();
        // The second session ends without a flush or a shutdown.
        let short = FlightChunkWriter::spawn(runtime_dir.join("flight"), 10).unwrap();
        (0..3).for_each(|frame| short.push(record(frame)));
        let started = std::time::Instant::now();
        loop {
            let chunks = collect_flight_chunks(&runtime_dir);
            let lines: usize = chunks
                .iter()
                .map(|(_, bytes)| bytes.iter().filter(|b| **b == b'\n').count())
                .sum();
            if chunks.len() == 1 && chunks[0].0 == "chunk_000000.jsonl" && lines == 3 {
                break;
            }
            assert!(
                started.elapsed().as_secs() < 10,
                "{lines} lines in {chunks:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn worker_thread_chunk_writer_rotates_and_retains_last_two_chunks() {
        let tmp = tempdir().unwrap();
        let runtime_dir = tmp.path().join("_runtime");
        let flight_dir = runtime_dir.join("flight");
        let writer = FlightChunkWriter::spawn(&flight_dir, 10).unwrap();

        writer.push(FlightRecord {
            seq: 1,
            frame: 0,
            event: BridgeEvent::SessionHeader {
                schema: fablex_bridge_api::FLIGHT_RECORD_SCHEMA.to_owned(),
                build_info: GameBuildInfo::default(),
                capabilities: vec![],
                has_gameplay: true,
                has_actuators: true,
                supported_actuators: vec![],
                known_items: vec![],
                known_stats: vec![],
            },
        });
        for frame in 1..=35u64 {
            writer.push(FlightRecord {
                seq: frame + 1,
                frame,
                event: BridgeEvent::Frame {
                    dt_seconds: 1.0 / 60.0,
                },
            });
        }
        writer.flush();
        writer.shutdown();

        let chunks = collect_flight_chunks(&runtime_dir);
        assert_eq!(chunks.len(), MAX_RETAINED_CHUNKS);
        let names: Vec<&str> = chunks.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["chunk_000002.jsonl", "chunk_000003.jsonl"]);
        // Rotated chunks carry the SessionHeader line so each chunk is self-contained.
        let text = String::from_utf8(chunks[1].1.clone()).unwrap();
        assert!(text.contains(fablex_bridge_api::FLIGHT_RECORD_SCHEMA));
    }

    #[test]
    fn repro_zip_round_trips_and_forbids_game_or_mod_files() {
        let tmp = tempdir().unwrap();
        let repro_path = tmp.path().join("bug.fablex-repro");
        let manifest = ReproManifest {
            schema: REPRO_SCHEMA.to_owned(),
            fablex_version: "0.1.0".to_owned(),
            exe_sha256: "a".repeat(64),
            seed: 7_719_283_744,
            frames: ReproFrames {
                first: 1,
                last: 600,
            },
            load_order: vec![ReproModEntry {
                mod_id: "better_shops".to_owned(),
                version: "1.2.0".to_owned(),
                digest: format!("blake3:{}", "b".repeat(64)),
            }],
            files: vec![],
        };
        pack_repro_zip(
            &repro_path,
            manifest.clone(),
            "{\"seq\":1,\"frame\":0,\"kind\":\"frame\",\"dt_seconds\":0.016}\n",
            b"FXCS",
            "{\"msg\":\"ok\"}\n",
            "[lua]\nframe_budget_ms = 2.0\n",
            Some("{\"schema\":\"fablex.causal-summary/1\"}"),
        )
        .unwrap();

        let loaded = load_repro_zip(&repro_path).unwrap();
        assert_eq!(loaded.manifest.schema, REPRO_SCHEMA);
        assert_eq!(loaded.manifest.seed, 7_719_283_744);
        assert_eq!(
            loaded.manifest.frames,
            ReproFrames {
                first: 1,
                last: 600
            }
        );
        assert_eq!(loaded.cosave_bytes, b"FXCS");
        assert!(loaded.causal_json.is_some());
        assert_eq!(
            loaded.manifest.files,
            vec![
                "bridge.jsonl",
                "cosave.fablex",
                "log.jsonl",
                "settings.toml",
                "causal.json"
            ]
        );
    }
}

//! Real game build identity: PE file version, EXE SHA-256 and Steam build ID.
//!
//! Everything here is plain file parsing, so it is unit-tested on any OS. The runtime calls
//! [`probe_build_identity`] once during Stage 0 and passes the result into
//! [`crate::BridgeConfig::build_info`]. The address library keys its ID table on
//! [`GameBuildInfo::exe_sha256`]; `game_build_range` gating (`FX-E103`) uses
//! [`gating_build_string`].
//!
//! Hashing a large game EXE takes a moment, so the result is cached in
//! `_runtime/cache/build_identity.json` keyed by the EXE's path, size and modified time.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use fablex_bridge_api::GameBuildInfo;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// `VS_FIXEDFILEINFO.dwSignature`.
const VS_FFI_SIGNATURE: u32 = 0xFEEF_04BD;

/// Maximum resource directory slice read from disk when extracting `VERSIONINFO`.
const MAX_RSRC_READ_BYTES: usize = 64 * 1024 * 1024;

/// File name of the build identity cache under `_runtime/cache/`.
pub const BUILD_IDENTITY_CACHE_FILE: &str = "build_identity.json";

#[derive(Debug, Clone)]
struct ProcessExeMemo {
    exe_path: PathBuf,
    stamp: FileStamp,
    exe_version: Option<String>,
    sha256: Option<String>,
}

/// Process-local memo for [`probe_current_process`] keyed by `(exe_path, FileStamp)`.
///
/// The running executable does not change between repeated in-process test boots against fresh
/// temp directories, so memoizing its hash and PE file version avoids reading and SHA-256ing a
/// ~150-200 MB debug test binary on every test case while preserving on-disk cache semantics.
static PROCESS_EXE_MEMO: Mutex<Option<ProcessExeMemo>> = Mutex::new(None);

/// Where each part of a probed [`GameBuildInfo`] came from, for logs and crash reports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildIdentity {
    /// The identity itself.
    pub info: GameBuildInfo,
    /// Absolute path of the executable that was probed.
    pub exe_path: Option<PathBuf>,
    /// Steam `appmanifest_<appid>.acf` the Steam IDs were read from, if any.
    pub appmanifest: Option<PathBuf>,
    /// `true` when the PE `VERSIONINFO` resource was found (otherwise `exe_version` is empty).
    pub has_file_version: bool,
    /// `true` when the SHA-256 came from the on-disk cache rather than a fresh hash.
    pub hash_from_cache: bool,
}

impl BuildIdentity {
    /// Returns `true` when nothing identifying was found (no version, hash or Steam build).
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        !self.has_file_version && self.info.exe_sha256.is_none() && self.info.steam_build_id == 0
    }
}

/// Returns the build string used for `game_build_range` (`FX-E103`) checks.
///
/// Mod authors write ranges against the game's file version (`"1.2.3.4"` is read as
/// `1.2.3`). When no file version is known, `None` disables build gating: the Steam build ID
/// is a different number space (comparing `16543210.0.0` against a file-version range would
/// fail every bounded range), so it is logged but never used for gating.
#[must_use]
pub fn gating_build_string(info: &GameBuildInfo) -> Option<String> {
    let version = info.exe_version.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

/// Probes `exe_path` (file version, SHA-256, Steam app manifest), using and refreshing the
/// cache in `cache_dir` when given.
///
/// Never fails: anything that cannot be read is left empty (`steam_*` zero, `exe_version`
/// empty, `exe_sha256` `None`).
#[must_use]
pub fn probe_build_identity(exe_path: &Path, cache_dir: Option<&Path>) -> BuildIdentity {
    probe_build_identity_inner(exe_path, cache_dir, false)
}

fn probe_build_identity_inner(
    exe_path: &Path,
    cache_dir: Option<&Path>,
    allow_process_memo: bool,
) -> BuildIdentity {
    let mut identity = BuildIdentity {
        info: GameBuildInfo {
            steam_app_id: 0,
            steam_build_id: 0,
            exe_version: String::new(),
            exe_sha256: None,
        },
        exe_path: Some(exe_path.to_path_buf()),
        ..BuildIdentity::default()
    };

    let stamp = file_stamp(exe_path);
    let cached = cache_dir
        .zip(stamp.as_ref())
        .and_then(|(dir, stamp)| read_cache(dir, exe_path, stamp));

    if let Some(hit) = cached {
        identity.info.exe_sha256 = Some(hit.sha256);
        identity.info.exe_version = hit.exe_version.clone();
        identity.has_file_version = !hit.exe_version.is_empty();
        identity.hash_from_cache = true;
    } else {
        let memo_hit = if allow_process_memo {
            stamp.as_ref().and_then(|st| {
                let guard = PROCESS_EXE_MEMO.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .as_ref()
                    .filter(|m| m.exe_path == exe_path && &m.stamp == st)
                    .map(|m| (m.exe_version.clone(), m.sha256.clone()))
            })
        } else {
            None
        };

        let (exe_version, sha256) = if let Some(hit) = memo_hit {
            hit
        } else {
            let ver = read_file_version_from_path(exe_path).ok().flatten();
            let sha = sha256_file_hex(exe_path).ok();
            if allow_process_memo {
                if let Some(st) = stamp.as_ref() {
                    let mut guard = PROCESS_EXE_MEMO.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = Some(ProcessExeMemo {
                        exe_path: exe_path.to_path_buf(),
                        stamp: st.clone(),
                        exe_version: ver.clone(),
                        sha256: sha.clone(),
                    });
                }
            }
            (ver, sha)
        };

        if let Some(v) = exe_version {
            identity.info.exe_version = v;
            identity.has_file_version = true;
        }
        identity.info.exe_sha256 = sha256;
        if let (Some(dir), Some(stamp), Some(hash)) =
            (cache_dir, stamp.as_ref(), identity.info.exe_sha256.as_ref())
        {
            write_cache(dir, exe_path, stamp, hash, &identity.info.exe_version);
        }
    }

    if let Some((manifest_path, manifest)) = find_steam_appmanifest(exe_path) {
        identity.info.steam_app_id = manifest.app_id;
        identity.info.steam_build_id = manifest.build_id;
        identity.appmanifest = Some(manifest_path);
    } else if let Some(app_id) = steam_app_id_from_env() {
        identity.info.steam_app_id = app_id;
    }

    identity
}

/// Probes the current process executable. See [`probe_build_identity`].
#[must_use]
pub fn probe_current_process(cache_dir: Option<&Path>) -> BuildIdentity {
    match std::env::current_exe() {
        Ok(exe) => probe_build_identity_inner(&exe, cache_dir, true),
        Err(_) => BuildIdentity::default(),
    }
}

/// Returns the cached lowercase-hex SHA-256 of the current process executable, hashing it at
/// most once per process while its file stamp is unchanged.
pub fn current_exe_sha256() -> io::Result<String> {
    let exe = std::env::current_exe()?;
    if let Some(st) = file_stamp(&exe) {
        if let Some(sha) = {
            let guard = PROCESS_EXE_MEMO.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .filter(|m| m.exe_path == exe && m.stamp == st)
                .and_then(|m| m.sha256.clone())
        } {
            return Ok(sha);
        }
        let ver = read_file_version_from_path(&exe).ok().flatten();
        let sha = sha256_file_hex(&exe)?;
        let mut guard = PROCESS_EXE_MEMO.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(ProcessExeMemo {
            exe_path: exe,
            stamp: st,
            exe_version: ver,
            sha256: Some(sha.clone()),
        });
        return Ok(sha);
    }
    sha256_file_hex(&exe)
}

/// Lowercase hex SHA-256 of a file, streamed in 1 MiB chunks.
pub fn sha256_file_hex(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(to_hex(&hasher.finalize()))
}

fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Reads the PE `VERSIONINFO` file version of `path` as `"major.minor.build.revision"`.
///
/// Short-circuits non-PE files after reading the 64-byte DOS header, and for well-formed
/// PE32/PE32+ images reads only the resource data directory section rather than scanning the
/// entire executable. Falls back to scanning the whole file for minimal synthetic `MZ` fixtures.
/// Returns `Ok(None)` when there is no version resource.
pub fn read_file_version_from_path(path: &Path) -> io::Result<Option<String>> {
    let mut file = fs::File::open(path)?;
    let mut dos = [0u8; 64];
    let n = read_up_to(&mut file, &mut dos)?;
    if n < 2 || &dos[..2] != b"MZ" {
        return Ok(None);
    }
    if n == 64 {
        let pe_off = u64::from(u32::from_le_bytes([
            dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f],
        ]));
        if let Some(parsed) = try_read_pe_rsrc_version(&mut file, pe_off)? {
            return Ok(parsed);
        }
    }
    let bytes = fs::read(path)?;
    Ok(read_pe_file_version(&bytes))
}

fn read_up_to(file: &mut fs::File, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

/// Attempts to locate and read only the PE resource directory slice.
///
/// Returns `Ok(Some(version_opt))` when `file` is a valid PE32/PE32+ header (so `Ok(Some(None))`
/// definitively means the PE has no `VERSIONINFO`), or `Ok(None)` when `file` does not contain a
/// full PE header and the caller should fall back to scanning raw bytes.
fn try_read_pe_rsrc_version(
    file: &mut fs::File,
    pe_off: u64,
) -> io::Result<Option<Option<String>>> {
    let file_len = file.metadata()?.len();
    if pe_off < 64 || pe_off.saturating_add(24) > file_len {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(pe_off))?;
    let mut coff = [0u8; 24];
    if read_up_to(file, &mut coff)? < 24 || &coff[..4] != b"PE\0\0" {
        return Ok(None);
    }
    let num_sections = usize::from(u16::from_le_bytes([coff[6], coff[7]]));
    let opt_size = usize::from(u16::from_le_bytes([coff[20], coff[21]]));
    if num_sections == 0 || num_sections > 256 || opt_size < 120 {
        return Ok(None);
    }
    let opt_end = pe_off.saturating_add(24).saturating_add(opt_size as u64);
    let sec_bytes_len = num_sections.saturating_mul(40);
    if opt_end.saturating_add(sec_bytes_len as u64) > file_len {
        return Ok(None);
    }

    let mut opt = vec![0u8; opt_size];
    if read_up_to(file, &mut opt)? < opt_size {
        return Ok(None);
    }
    let magic = u16::from_le_bytes([opt[0], opt[1]]);
    let dd_off = match magic {
        0x10b => 96,  // PE32
        0x20b => 112, // PE32+
        _ => return Ok(None),
    };
    let rsrc_dir_off = dd_off + 2 * 8; // IMAGE_DIRECTORY_ENTRY_RESOURCE = 2
    if opt.len() < rsrc_dir_off + 8 {
        return Ok(None);
    }
    let rsrc_rva = u32::from_le_bytes([
        opt[rsrc_dir_off],
        opt[rsrc_dir_off + 1],
        opt[rsrc_dir_off + 2],
        opt[rsrc_dir_off + 3],
    ]);
    let rsrc_size = u32::from_le_bytes([
        opt[rsrc_dir_off + 4],
        opt[rsrc_dir_off + 5],
        opt[rsrc_dir_off + 6],
        opt[rsrc_dir_off + 7],
    ]);
    if rsrc_rva == 0 || rsrc_size == 0 {
        return Ok(Some(None));
    }

    let mut sections = vec![0u8; sec_bytes_len];
    if read_up_to(file, &mut sections)? < sec_bytes_len {
        return Ok(None);
    }
    for sec in sections.as_chunks::<40>().0 {
        let virt_size = u32::from_le_bytes([sec[8], sec[9], sec[10], sec[11]]);
        let virt_addr = u32::from_le_bytes([sec[12], sec[13], sec[14], sec[15]]);
        let raw_size = u32::from_le_bytes([sec[16], sec[17], sec[18], sec[19]]);
        let raw_ptr = u32::from_le_bytes([sec[20], sec[21], sec[22], sec[23]]);
        let span = virt_size.max(raw_size);
        if rsrc_rva >= virt_addr && rsrc_rva < virt_addr.saturating_add(span) {
            let delta = rsrc_rva - virt_addr;
            if delta >= raw_size {
                return Ok(Some(None));
            }
            let start = u64::from(raw_ptr).saturating_add(u64::from(delta));
            let avail = (raw_size - delta).min(rsrc_size) as usize;
            if avail == 0
                || avail > MAX_RSRC_READ_BYTES
                || start.saturating_add(avail as u64) > file_len
            {
                return Ok(None);
            }
            file.seek(SeekFrom::Start(start))?;
            let mut rsrc = vec![0u8; avail];
            let got = read_up_to(file, &mut rsrc)?;
            return Ok(Some(scan_version_info_bytes(&rsrc[..got])));
        }
    }
    Ok(Some(None))
}

/// Finds `VS_FIXEDFILEINFO` in PE image bytes and formats its file version.
///
/// Looks for the UTF-16LE key `VS_VERSION_INFO` followed (on a 4-byte boundary) by the
/// `0xFEEF04BD` signature, which is how every `VERSIONINFO` resource is laid out. This avoids
/// walking the resource directory, which only matters for files with several languages.
#[must_use]
pub fn read_pe_file_version(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return None;
    }
    scan_version_info_bytes(bytes)
}

fn scan_version_info_bytes(bytes: &[u8]) -> Option<String> {
    let key: Vec<u8> = "VS_VERSION_INFO\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut search_from = 0;
    while let Some(rel) = find_subslice(&bytes[search_from..], &key) {
        let key_at = search_from + rel;
        let mut sig_at = key_at + key.len();
        // Value starts at the next 32-bit boundary relative to the file (resource data is
        // 4-byte aligned in practice).
        sig_at = (sig_at + 3) & !3;
        if let Some(sig) = read_u32(bytes, sig_at) {
            if sig == VS_FFI_SIGNATURE {
                let ms = read_u32(bytes, sig_at + 8)?;
                let ls = read_u32(bytes, sig_at + 12)?;
                return Some(format!(
                    "{}.{}.{}.{}",
                    ms >> 16,
                    ms & 0xFFFF,
                    ls >> 16,
                    ls & 0xFFFF
                ));
            }
        }
        search_from = key_at + 2;
    }
    None
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The fields FableExt needs from a Steam `appmanifest_<appid>.acf`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SteamAppManifest {
    /// `"appid"`.
    pub app_id: u32,
    /// `"buildid"`: changes with every depot update.
    pub build_id: u64,
    /// `"installdir"`: the folder name under `steamapps/common/`.
    pub install_dir: String,
}

/// Parses the top-level `appid`, `buildid` and `installdir` keys of an `.acf` (Valve KeyValues).
#[must_use]
pub fn parse_appmanifest(text: &str) -> Option<SteamAppManifest> {
    let mut out = SteamAppManifest::default();
    let mut depth = 0i32;
    let mut have_app = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('{') {
            depth += 1;
            continue;
        }
        if trimmed.starts_with('}') {
            depth -= 1;
            continue;
        }
        // Keys of "AppState" itself are at depth 1.
        if depth != 1 {
            continue;
        }
        let tokens = quoted_tokens(trimmed);
        let [key, value] = tokens.as_slice() else {
            continue;
        };
        match key.to_ascii_lowercase().as_str() {
            "appid" => {
                if let Ok(v) = value.parse() {
                    out.app_id = v;
                    have_app = true;
                }
            }
            "buildid" => out.build_id = value.parse().unwrap_or(0),
            "installdir" => out.install_dir.clone_from(value),
            _ => {}
        }
    }
    have_app.then_some(out)
}

fn quoted_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut tok = String::new();
        let mut escaped = false;
        for c in chars.by_ref() {
            if escaped {
                tok.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                break;
            } else {
                tok.push(c);
            }
        }
        tokens.push(tok);
    }
    tokens
}

/// Finds the Steam app manifest for a game installed at
/// `<library>/steamapps/common/<installdir>/.../<exe>`.
#[must_use]
pub fn find_steam_appmanifest(exe_path: &Path) -> Option<(PathBuf, SteamAppManifest)> {
    let (steamapps, install) = steam_install_dir(exe_path)?;
    scan_steamapps(steamapps, &install.file_name()?.to_string_lossy())
}

/// The `steamapps` folder and the install folder of a game at
/// `<library>/steamapps/common/<installdir>/.../<exe>`.
pub(crate) fn steam_install_dir(exe_path: &Path) -> Option<(&Path, &Path)> {
    for ancestor in exe_path.ancestors().skip(1) {
        let common = ancestor.parent()?;
        let steamapps = common.parent()?;
        let is_common = common
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("common"));
        let is_steamapps = steamapps
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("steamapps"));
        if is_common && is_steamapps {
            return Some((steamapps, ancestor));
        }
    }
    None
}

fn scan_steamapps(steamapps: &Path, install_dir: &str) -> Option<(PathBuf, SteamAppManifest)> {
    let preferred_id = steam_app_id_from_env();
    let mut matches = Vec::new();
    for entry in fs::read_dir(steamapps).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        if let Some(manifest) = parse_appmanifest(&text) {
            if manifest.install_dir.eq_ignore_ascii_case(install_dir) {
                matches.push((entry.path(), manifest));
            }
        }
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(id) = preferred_id {
        if let Some(pos) = matches.iter().position(|(_, m)| m.app_id == id) {
            return Some(matches.swap_remove(pos));
        }
    }
    matches.into_iter().next()
}

/// `SteamAppId` / `SteamGameId`, which Steam sets when it launches a game.
#[must_use]
pub fn steam_app_id_from_env() -> Option<u32> {
    ["SteamAppId", "SteamGameId"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find_map(|v| v.trim().parse::<u32>().ok().filter(|id| *id != 0))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    len: u64,
    modified_unix_nanos: u128,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheEntry {
    exe_path: PathBuf,
    stamp: FileStamp,
    sha256: String,
    exe_version: String,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(FileStamp {
        len: meta.len(),
        modified_unix_nanos: modified.as_nanos(),
    })
}

fn read_cache(dir: &Path, exe_path: &Path, stamp: &FileStamp) -> Option<CacheEntry> {
    let raw = fs::read_to_string(dir.join(BUILD_IDENTITY_CACHE_FILE)).ok()?;
    let entry: CacheEntry = serde_json::from_str(&raw).ok()?;
    (entry.exe_path == exe_path
        && &entry.stamp == stamp
        && entry.sha256.len() == 64
        && entry.sha256.bytes().all(|b| b.is_ascii_hexdigit()))
    .then_some(entry)
}

fn write_cache(dir: &Path, exe_path: &Path, stamp: &FileStamp, sha256: &str, exe_version: &str) {
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let entry = CacheEntry {
        exe_path: exe_path.to_path_buf(),
        stamp: stamp.clone(),
        sha256: sha256.to_owned(),
        exe_version: exe_version.to_owned(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&entry) {
        let _ = fs::write(dir.join(BUILD_IDENTITY_CACHE_FILE), json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal byte blob with an `MZ` header and a `VERSIONINFO` block.
    fn fake_pe_with_version(ms: u32, ls: u32, pad: usize) -> Vec<u8> {
        let mut bytes = b"MZ".to_vec();
        bytes.resize(pad, 0);
        // wLength, wValueLength, wType
        bytes.extend_from_slice(&[0x34, 0x03, 0x34, 0x00, 0x00, 0x00]);
        bytes.extend(
            "VS_VERSION_INFO\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        bytes.extend_from_slice(&VS_FFI_SIGNATURE.to_le_bytes());
        bytes.extend_from_slice(&0x0001_0000u32.to_le_bytes()); // dwStrucVersion
        bytes.extend_from_slice(&ms.to_le_bytes());
        bytes.extend_from_slice(&ls.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 40]);
        bytes
    }

    #[test]
    fn reads_fixed_file_version() {
        let pe = fake_pe_with_version((1 << 16) | 2, (345 << 16) | 6, 0x400);
        assert_eq!(read_pe_file_version(&pe).as_deref(), Some("1.2.345.6"));
        // Unaligned start of the block still resolves.
        let pe = fake_pe_with_version(3 << 16, 7, 0x402);
        assert_eq!(read_pe_file_version(&pe).as_deref(), Some("3.0.0.7"));
    }

    #[test]
    fn rejects_non_pe_and_missing_signature() {
        assert_eq!(read_pe_file_version(b"\x7fELF...."), None);
        let mut bytes = b"MZ".to_vec();
        bytes.extend(
            "VS_VERSION_INFO\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        bytes.extend_from_slice(&[0u8; 32]);
        assert_eq!(read_pe_file_version(&bytes), None);
    }

    #[test]
    fn sha256_matches_known_vector() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("abc.bin");
        fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file_hex(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    const ACF: &str = r#""AppState"
{
	"appid"		"1234560"
	"Universe"		"1"
	"name"		"Example Game"
	"installdir"		"Example Game"
	"buildid"		"16543210"
	"InstalledDepots"
	{
		"1234561"
		{
			"manifest"		"999"
			"buildid"		"1"
		}
	}
}
"#;

    #[test]
    fn parses_appmanifest_top_level_keys_only() {
        let m = parse_appmanifest(ACF).unwrap();
        assert_eq!(m.app_id, 1_234_560);
        assert_eq!(m.build_id, 16_543_210);
        assert_eq!(m.install_dir, "Example Game");
        assert!(parse_appmanifest("\"AppState\"\n{\n}\n").is_none());
    }

    #[test]
    fn probes_exe_inside_steam_library_and_caches_hash() {
        let lib = tempfile::tempdir().unwrap();
        let steamapps = lib.path().join("steamapps");
        let game_dir = steamapps.join("common").join("Example Game").join("bin");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(steamapps.join("appmanifest_1234560.acf"), ACF).unwrap();
        fs::write(
            steamapps.join("appmanifest_42.acf"),
            ACF.replace("1234560", "42")
                .replace("Example Game", "Other Game"),
        )
        .unwrap();
        let exe = game_dir.join("Game.exe");
        fs::write(&exe, fake_pe_with_version(1 << 16, 9, 0x200)).unwrap();

        let cache = lib.path().join("cache");
        let first = probe_build_identity(&exe, Some(&cache));
        assert_eq!(first.info.steam_app_id, 1_234_560);
        assert_eq!(first.info.steam_build_id, 16_543_210);
        assert_eq!(first.info.exe_version, "1.0.0.9");
        assert!(first.has_file_version);
        assert!(!first.hash_from_cache);
        let hash = first.info.exe_sha256.clone().unwrap();
        assert_eq!(hash.len(), 64);
        assert!(first
            .appmanifest
            .as_ref()
            .unwrap()
            .ends_with("appmanifest_1234560.acf"));

        let second = probe_build_identity(&exe, Some(&cache));
        assert!(second.hash_from_cache);
        assert_eq!(second.info, first.info);

        // Changing the EXE invalidates the cache. Use a different size: on Windows a rewrite
        // within the same file-time tick keeps the modified time, so same-size content alone
        // would look unchanged to the (path, size, mtime) key.
        fs::write(&exe, fake_pe_with_version(2 << 16, 0, 0x300)).unwrap();
        let third = probe_build_identity(&exe, Some(&cache));
        assert!(!third.hash_from_cache);
        assert_eq!(third.info.exe_version, "2.0.0.0");
        assert_ne!(third.info.exe_sha256.unwrap(), hash);
    }

    #[test]
    fn exe_outside_steam_has_no_steam_ids() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("host.exe");
        fs::write(&exe, b"not a pe").unwrap();
        let id = probe_build_identity(&exe, None);
        assert_eq!(id.info.steam_build_id, 0);
        assert!(!id.has_file_version);
        assert!(id.info.exe_sha256.is_some());
        assert!(!id.is_unknown());
    }

    #[test]
    fn gating_prefers_file_version_then_steam_build() {
        let mut info = GameBuildInfo {
            steam_app_id: 1,
            steam_build_id: 77,
            exe_version: "1.4.0.2".to_owned(),
            exe_sha256: None,
        };
        assert_eq!(gating_build_string(&info).as_deref(), Some("1.4.0.2"));
        info.exe_version.clear();
        assert_eq!(
            gating_build_string(&info),
            None,
            "Steam build ids never gate"
        );
        info.steam_build_id = 0;
        assert_eq!(gating_build_string(&info), None);
    }

    #[test]
    fn reads_version_from_pe64_rsrc_section_without_full_scan() {
        // Build a minimal valid PE32+ file with a `.rsrc` section pointed to by DataDirectory[2].
        let pe_off: usize = 0x80;
        let opt_size: usize = 240;
        let sec_off = pe_off + 24 + opt_size;
        let rsrc_raw_ptr: usize = 0x400;
        let rsrc_rva: u32 = 0x2000;

        let mut rsrc_payload = Vec::new();
        rsrc_payload.extend_from_slice(&[0x34, 0x03, 0x34, 0x00, 0x00, 0x00]);
        rsrc_payload.extend(
            "VS_VERSION_INFO\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        while !rsrc_payload.len().is_multiple_of(4) {
            rsrc_payload.push(0);
        }
        rsrc_payload.extend_from_slice(&VS_FFI_SIGNATURE.to_le_bytes());
        rsrc_payload.extend_from_slice(&0x0001_0000u32.to_le_bytes());
        rsrc_payload.extend_from_slice(&((2u32 << 16) | 5).to_le_bytes());
        rsrc_payload.extend_from_slice(&((77u32 << 16) | 9).to_le_bytes());
        rsrc_payload.extend_from_slice(&[0u8; 40]);

        let rsrc_size = rsrc_payload.len() as u32;
        let mut pe = vec![0u8; rsrc_raw_ptr + rsrc_payload.len()];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());
        pe[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
        pe[pe_off + 6..pe_off + 8].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections
        pe[pe_off + 20..pe_off + 22].copy_from_slice(&(opt_size as u16).to_le_bytes());
        let opt_off = pe_off + 24;
        pe[opt_off..opt_off + 2].copy_from_slice(&0x020bu16.to_le_bytes()); // PE32+
        let rsrc_dd = opt_off + 112 + 2 * 8;
        pe[rsrc_dd..rsrc_dd + 4].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[rsrc_dd + 4..rsrc_dd + 8].copy_from_slice(&rsrc_size.to_le_bytes());

        pe[sec_off..sec_off + 5].copy_from_slice(b".rsrc");
        pe[sec_off + 8..sec_off + 12].copy_from_slice(&rsrc_size.to_le_bytes());
        pe[sec_off + 12..sec_off + 16].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[sec_off + 16..sec_off + 20].copy_from_slice(&rsrc_size.to_le_bytes());
        pe[sec_off + 20..sec_off + 24].copy_from_slice(&(rsrc_raw_ptr as u32).to_le_bytes());
        pe[rsrc_raw_ptr..rsrc_raw_ptr + rsrc_payload.len()].copy_from_slice(&rsrc_payload);

        let dir = tempfile::tempdir().unwrap();
        let with_rsrc = dir.path().join("with_rsrc.exe");
        fs::write(&with_rsrc, &pe).unwrap();
        assert_eq!(
            read_file_version_from_path(&with_rsrc).unwrap().as_deref(),
            Some("2.5.77.9")
        );

        // Zeroing the resource data directory reports None cleanly without full-file fallback.
        pe[rsrc_dd..rsrc_dd + 8].fill(0);
        let no_rsrc = dir.path().join("no_rsrc.exe");
        fs::write(&no_rsrc, &pe).unwrap();
        assert_eq!(read_file_version_from_path(&no_rsrc).unwrap(), None);
    }

    #[test]
    fn probe_current_process_memoizes_and_preserves_disk_cache_flag() {
        let dir1 = tempfile::tempdir().unwrap();
        let first = probe_current_process(Some(dir1.path()));
        assert!(!first.hash_from_cache);
        let sha = first.info.exe_sha256.clone().unwrap();
        assert_eq!(sha.len(), 64);

        // Second call against the same cache dir hits on-disk cache.
        let second = probe_current_process(Some(dir1.path()));
        assert!(second.hash_from_cache);
        assert_eq!(second.info.exe_sha256.as_deref(), Some(sha.as_str()));

        // Fresh cache dir uses the in-process memo while still reporting hash_from_cache == false.
        let dir2 = tempfile::tempdir().unwrap();
        let third = probe_current_process(Some(dir2.path()));
        assert!(!third.hash_from_cache);
        assert_eq!(third.info.exe_sha256.as_deref(), Some(sha.as_str()));
        assert_eq!(current_exe_sha256().unwrap(), sha);
    }
}

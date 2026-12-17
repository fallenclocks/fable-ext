//! Cross-platform PE64 import-table inspection for native plugin DLL dependencies (`#279`, `#280`).
//!
//! Reads a native plugin's PE32+ Import Directory without executing or loading it, resolves
//! each imported DLL in Windows loader order (the plugin's own folder first per `#279`, then
//! any extra directories such as the game root, then Windows system DLLs / API sets and
//! `System32` when running on Windows), reports missing DLLs with actionable hints, and flags
//! dynamic Visual C++ runtime imports (`VCRUNTIME140*.dll`, `MSVCP140*.dll`) so mod authors
//! can switch to static CRT linking (`/MT` / `+crt-static`).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const MAX_IMPORT_DESCRIPTORS: usize = 512;

/// Well-known Windows OS system DLLs present on every 64-bit Windows installation.
const WINDOWS_SYSTEM_DLLS: &[&str] = &[
    "advapi32.dll",
    "bcrypt.dll",
    "bcryptprimitives.dll",
    "cfgmgr32.dll",
    "combase.dll",
    "comctl32.dll",
    "comdlg32.dll",
    "crypt32.dll",
    "d3d11.dll",
    "d3d12.dll",
    "d3dcompiler_47.dll",
    "dbghelp.dll",
    "dinput8.dll",
    "dnsapi.dll",
    "dwmapi.dll",
    "dxgi.dll",
    "gdi32.dll",
    "gdiplus.dll",
    "imm32.dll",
    "iphlpapi.dll",
    "kernel32.dll",
    "kernelbase.dll",
    "mfplat.dll",
    "msvcrt.dll",
    "mswsock.dll",
    "ncrypt.dll",
    "netapi32.dll",
    "normaliz.dll",
    "ntdll.dll",
    "ole32.dll",
    "oleacc.dll",
    "oleaut32.dll",
    "opengl32.dll",
    "pdh.dll",
    "powrprof.dll",
    "propsys.dll",
    "psapi.dll",
    "rpcrt4.dll",
    "secur32.dll",
    "setupapi.dll",
    "shcore.dll",
    "shell32.dll",
    "shlwapi.dll",
    "ucrtbase.dll",
    "user32.dll",
    "userenv.dll",
    "uxtheme.dll",
    "version.dll",
    "winhttp.dll",
    "winmm.dll",
    "winspool.drv",
    "wintrust.dll",
    "ws2_32.dll",
    "wtsapi32.dll",
    "xinput1_4.dll",
    "xinput9_1_0.dll",
];

/// One imported DLL that could not be found in the loader search directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDll {
    /// DLL file name as recorded in the PE import directory (for example `helper.dll`).
    pub name: String,
    /// Optional plain-language hint (for example Visual C++ redistributable advice).
    pub hint: Option<&'static str>,
}

/// Result of inspecting a native plugin's PE64 import table (`#280`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginDependencyReport {
    /// `true` when the file was a valid PE32+ (64-bit Windows) binary.
    pub parsed: bool,
    /// All imported DLL names found in the PE import directory, in file order.
    pub imports: Vec<String>,
    /// Imported DLLs that could not be found in the plugin folder, extra dirs, or system dirs.
    pub missing: Vec<MissingDll>,
    /// Dynamic Visual C++ runtime DLLs imported by this plugin (`VCRUNTIME140*`, `MSVCP140*`, ...),
    /// reported even when present on the author's own machine so `fablex check` can warn them.
    pub dynamic_vc_runtime: Vec<String>,
}

impl PluginDependencyReport {
    /// Formats missing DLLs (with hints) into a concise human-readable summary for logs.
    #[must_use]
    pub fn format_missing_summary(&self) -> Option<String> {
        if self.missing.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .missing
            .iter()
            .map(|m| match m.hint {
                Some(h) => format!("{} ({h})", m.name),
                None => m.name.clone(),
            })
            .collect();
        Some(parts.join("; "))
    }
}

/// Returns `true` for Windows OS DLLs and API-set contract DLLs (`api-ms-win-*`, `ext-ms-win-*`).
#[must_use]
pub fn is_windows_system_dll(dll_name: &str) -> bool {
    let lower = dll_name.trim().to_ascii_lowercase();
    if lower.starts_with("api-ms-win-") || lower.starts_with("ext-ms-win-") {
        return true;
    }
    WINDOWS_SYSTEM_DLLS.binary_search(&lower.as_str()).is_ok()
}

/// Returns `true` when `dll_name` is a dynamically linked MSVC C/C++ runtime DLL
/// (`VCRUNTIME140*.dll`, `MSVCP140*.dll`, `CONCRT140*.dll`, `VCOMP140*.dll`, etc.).
#[must_use]
pub fn is_dynamic_vc_runtime(dll_name: &str) -> bool {
    let lower = dll_name.trim().to_ascii_lowercase();
    lower.starts_with("vcruntime140")
        || lower.starts_with("msvcp140")
        || lower.starts_with("concrt140")
        || lower.starts_with("vcomp140")
        || lower.starts_with("mfc140")
}

/// Returns a plain-English hint for well-known missing DLLs (`#280`).
#[must_use]
pub fn missing_dll_hint(dll_name: &str) -> Option<&'static str> {
    let lower = dll_name.trim().to_ascii_lowercase();
    if lower.ends_with("d.dll")
        && (lower.starts_with("vcruntime")
            || lower.starts_with("msvcp")
            || lower.starts_with("ucrtbase"))
    {
        return Some(
            "debug Visual C++ runtime DLL (not installed on players' PCs; rebuild in Release with static CRT /MT)",
        );
    }
    if is_dynamic_vc_runtime(&lower) {
        return Some(
            "needs the Microsoft Visual C++ 2015-2022 Redistributable (x64), or rebuild the plugin with static CRT (/MT or +crt-static)",
        );
    }
    None
}

fn read_u16_le(data: &[u8], off: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

#[derive(Clone, Copy)]
struct SectionRange {
    virtual_address: u32,
    virtual_size: u32,
    raw_size: u32,
    raw_ptr: u32,
}

fn rva_to_file_offset(rva: u32, sections: &[SectionRange], file_len: usize) -> Option<usize> {
    for s in sections {
        let span = s.virtual_size.max(s.raw_size);
        if span == 0 {
            continue;
        }
        let end = s.virtual_address.checked_add(span)?;
        if rva >= s.virtual_address && rva < end {
            let delta = rva - s.virtual_address;
            if delta >= s.raw_size {
                return None;
            }
            let off = s.raw_ptr.checked_add(delta)? as usize;
            if off < file_len {
                return Some(off);
            }
        }
    }
    None
}

fn read_cstr(data: &[u8], off: usize, max_len: usize) -> Option<String> {
    let slice = data.get(off..)?;
    let limit = slice.len().min(max_len);
    let end = slice[..limit].iter().position(|&b| b == 0)?;
    if end == 0 {
        return None;
    }
    let text = std::str::from_utf8(&slice[..end]).ok()?;
    Some(text.to_owned())
}

/// Parses the imported DLL names from a PE32+ (Windows x64) file's bytes.
///
/// Returns `None` if `bytes` is not a valid PE32+ binary. Returns `Some(vec![])` if the
/// binary is valid PE32+ with no import directory.
#[must_use]
pub fn parse_pe64_imported_dlls(bytes: &[u8]) -> Option<Vec<String>> {
    if read_u16_le(bytes, 0)? != IMAGE_DOS_SIGNATURE {
        return None;
    }
    let e_lfanew = read_u32_le(bytes, 0x3C)? as usize;
    if e_lfanew > 0x0010_0000 || read_u32_le(bytes, e_lfanew)? != IMAGE_NT_SIGNATURE {
        return None;
    }
    let coff = e_lfanew.checked_add(4)?;
    let num_sections = read_u16_le(bytes, coff + 2)? as usize;
    let opt_size = read_u16_le(bytes, coff + 16)? as usize;
    let opt = coff.checked_add(20)?;
    if opt_size < 112 || opt.checked_add(opt_size)? > bytes.len() {
        return None;
    }
    if read_u16_le(bytes, opt)? != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
        return None;
    }
    let num_dirs = read_u32_le(bytes, opt + 108)? as usize;
    if num_dirs < 2 || opt_size < 128 {
        return Some(Vec::new());
    }
    let import_rva = read_u32_le(bytes, opt + 112 + 8)?;
    let import_size = read_u32_le(bytes, opt + 112 + 12)?;
    if import_rva == 0 || import_size < 20 {
        return Some(Vec::new());
    }

    let sec_table = opt.checked_add(opt_size)?;
    let mut sections = Vec::with_capacity(num_sections.min(128));
    for i in 0..num_sections.min(128) {
        let base = sec_table.checked_add(i * 40)?;
        if base + 40 > bytes.len() {
            break;
        }
        sections.push(SectionRange {
            virtual_size: read_u32_le(bytes, base + 8)?,
            virtual_address: read_u32_le(bytes, base + 12)?,
            raw_size: read_u32_le(bytes, base + 16)?,
            raw_ptr: read_u32_le(bytes, base + 20)?,
        });
    }

    let mut desc_off = rva_to_file_offset(import_rva, &sections, bytes.len())?;
    let mut seen = BTreeSet::new();
    let mut dlls = Vec::new();
    for _ in 0..MAX_IMPORT_DESCRIPTORS {
        if desc_off + 20 > bytes.len() {
            break;
        }
        let oft = read_u32_le(bytes, desc_off)?;
        let tds = read_u32_le(bytes, desc_off + 4)?;
        let fwd = read_u32_le(bytes, desc_off + 8)?;
        let name_rva = read_u32_le(bytes, desc_off + 12)?;
        let ft = read_u32_le(bytes, desc_off + 16)?;
        if oft == 0 && tds == 0 && fwd == 0 && name_rva == 0 && ft == 0 {
            break;
        }
        if name_rva != 0 {
            if let Some(name_off) = rva_to_file_offset(name_rva, &sections, bytes.len()) {
                if let Some(dll_name) = read_cstr(bytes, name_off, 260) {
                    if seen.insert(dll_name.to_ascii_lowercase()) {
                        dlls.push(dll_name);
                    }
                }
            }
        }
        desc_off += 20;
    }

    Some(dlls)
}

fn dir_contains_case_insensitive(dir: &Path, file_name: &str) -> bool {
    if dir.join(file_name).is_file() {
        return true;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.file_type().is_ok_and(|t| t.is_file())
            && e.file_name()
                .to_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
    })
}

fn default_windows_system32() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let sys32 = root.join("System32");
        sys32.is_dir().then_some(sys32)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Inspects a native plugin DLL's PE64 import table against its own folder, `extra_search_dirs`
/// (such as the game root), Windows system DLLs / API sets, and `System32` (on Windows).
#[must_use]
pub fn check_plugin_dependencies(
    dll_path: &Path,
    extra_search_dirs: &[&Path],
) -> PluginDependencyReport {
    let sys32 = default_windows_system32();
    check_plugin_dependencies_with_system_dir(dll_path, extra_search_dirs, sys32.as_deref())
}

/// Same as [`check_plugin_dependencies`] with an explicit optional `system_dir` (for tests).
#[must_use]
pub fn check_plugin_dependencies_with_system_dir(
    dll_path: &Path,
    extra_search_dirs: &[&Path],
    system_dir: Option<&Path>,
) -> PluginDependencyReport {
    let Ok(bytes) = fs::read(dll_path) else {
        return PluginDependencyReport::default();
    };
    let Some(imports) = parse_pe64_imported_dlls(&bytes) else {
        return PluginDependencyReport::default();
    };

    let plugin_dir = dll_path.parent();
    let mut missing = Vec::new();
    let mut dynamic_vc_runtime = Vec::new();

    for dll in &imports {
        if is_dynamic_vc_runtime(dll) {
            dynamic_vc_runtime.push(dll.clone());
        }
        // Loader order matches `#279` (`LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | DEFAULT_DIRS`):
        // 1. Plugin's own folder
        if plugin_dir.is_some_and(|dir| dir_contains_case_insensitive(dir, dll)) {
            continue;
        }
        // 2. Extra directories (for example game root)
        if extra_search_dirs
            .iter()
            .any(|dir| dir_contains_case_insensitive(dir, dll))
        {
            continue;
        }
        // 3. Always-present Windows OS system DLLs and API sets
        if is_windows_system_dll(dll) {
            continue;
        }
        // 4. Actual Windows System32 directory when present
        if system_dir.is_some_and(|dir| dir_contains_case_insensitive(dir, dll)) {
            continue;
        }
        missing.push(MissingDll {
            name: dll.clone(),
            hint: missing_dll_hint(dll),
        });
    }

    PluginDependencyReport {
        parsed: true,
        imports,
        missing,
        dynamic_vc_runtime,
    }
}

/// Builds a minimal synthetic PE32+ DLL image containing an `.idata` section importing the
/// given DLL names. Intended for unit and integration tests of `#280` without shipping binary
/// fixtures.
#[must_use]
pub fn build_synthetic_pe64_with_imports(dll_names: &[&str]) -> Vec<u8> {
    let e_lfanew: usize = 0x80;
    let opt_size: usize = 0xF0; // 240 bytes standard PE32+ optional header (16 data dirs)
    let sec_table_off = e_lfanew + 4 + 20 + opt_size;
    let idata_raw_ptr: usize = 0x200;
    let idata_rva: u32 = 0x2000;

    let mut idata = Vec::new();
    let desc_table_len = (dll_names.len() + 1) * 20;
    idata.resize(desc_table_len, 0u8);

    for (idx, name) in dll_names.iter().enumerate() {
        let name_off = idata.len();
        let name_rva = idata_rva + name_off as u32;
        idata.extend_from_slice(name.as_bytes());
        idata.push(0);
        let d_off = idx * 20;
        // Write Name RVA (offset +12) and a dummy non-zero FirstThunk RVA (+16).
        idata[d_off + 12..d_off + 16].copy_from_slice(&name_rva.to_le_bytes());
        idata[d_off + 16..d_off + 20].copy_from_slice(&idata_rva.to_le_bytes());
    }

    let idata_raw_size = idata.len().max(0x200).next_multiple_of(0x200);
    idata.resize(idata_raw_size, 0);

    let mut img = vec![0u8; idata_raw_ptr + idata_raw_size];
    // DOS header
    img[0..2].copy_from_slice(&IMAGE_DOS_SIGNATURE.to_le_bytes());
    img[0x3C..0x40].copy_from_slice(&(e_lfanew as u32).to_le_bytes());
    // NT signature + COFF header
    img[e_lfanew..e_lfanew + 4].copy_from_slice(&IMAGE_NT_SIGNATURE.to_le_bytes());
    let coff = e_lfanew + 4;
    img[coff..coff + 2].copy_from_slice(&0x8664u16.to_le_bytes()); // AMD64
    img[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes()); // 1 section
    img[coff + 16..coff + 18].copy_from_slice(&(opt_size as u16).to_le_bytes());
    img[coff + 18..coff + 20].copy_from_slice(&0x2022u16.to_le_bytes()); // DLL | EXECUTABLE

    // PE32+ Optional header
    let opt = coff + 20;
    img[opt..opt + 2].copy_from_slice(&IMAGE_NT_OPTIONAL_HDR64_MAGIC.to_le_bytes());
    let size_of_image = idata_rva + idata_raw_size as u32;
    img[opt + 56..opt + 60].copy_from_slice(&size_of_image.to_le_bytes());
    img[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
    if !dll_names.is_empty() {
        // DataDirectory[1] = Import Directory
        img[opt + 112 + 8..opt + 112 + 12].copy_from_slice(&idata_rva.to_le_bytes());
        img[opt + 112 + 12..opt + 112 + 16].copy_from_slice(&(desc_table_len as u32).to_le_bytes());
    }

    // Section header 0: `.idata`
    img[sec_table_off..sec_table_off + 6].copy_from_slice(b".idata");
    img[sec_table_off + 8..sec_table_off + 12].copy_from_slice(&(idata.len() as u32).to_le_bytes());
    img[sec_table_off + 12..sec_table_off + 16].copy_from_slice(&idata_rva.to_le_bytes());
    img[sec_table_off + 16..sec_table_off + 20]
        .copy_from_slice(&(idata_raw_size as u32).to_le_bytes());
    img[sec_table_off + 20..sec_table_off + 24]
        .copy_from_slice(&(idata_raw_ptr as u32).to_le_bytes());

    img[idata_raw_ptr..idata_raw_ptr + idata.len()].copy_from_slice(&idata);
    img
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn system_dll_list_is_sorted_for_binary_search() {
        for w in WINDOWS_SYSTEM_DLLS.windows(2) {
            assert!(w[0] < w[1], "unsorted system dlls: {} vs {}", w[0], w[1]);
        }
    }

    #[test]
    fn parses_missing_helper_local_helper_system_dlls_and_vc_runtime() {
        let tmp = tempdir().unwrap();
        let plugin_dir = tmp.path().join("plugins");
        let empty_sys = tmp.path().join("empty_sys32");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::create_dir_all(&empty_sys).unwrap();

        // 1. System-only DLLs -> zero missing, zero VC warnings.
        let sys_only = plugin_dir.join("sys_only.dll");
        fs::write(
            &sys_only,
            build_synthetic_pe64_with_imports(&[
                "KERNEL32.dll",
                "api-ms-win-crt-runtime-l1-1-0.dll",
                "ntdll.dll",
            ]),
        )
        .unwrap();
        let rep = check_plugin_dependencies_with_system_dir(&sys_only, &[], Some(&empty_sys));
        assert!(rep.parsed);
        assert!(rep.missing.is_empty());
        assert!(rep.dynamic_vc_runtime.is_empty());

        // 2. Plugin importing a helper DLL + VCRUNTIME140.dll (missing helper, missing VC).
        let needy = plugin_dir.join("needy.dll");
        fs::write(
            &needy,
            build_synthetic_pe64_with_imports(&[
                "KERNEL32.dll",
                "my_helper_lib.dll",
                "VCRUNTIME140.dll",
            ]),
        )
        .unwrap();
        let rep2 = check_plugin_dependencies_with_system_dir(&needy, &[], Some(&empty_sys));
        assert_eq!(rep2.missing.len(), 2);
        assert_eq!(rep2.missing[0].name, "my_helper_lib.dll");
        assert!(rep2.missing[0].hint.is_none());
        assert_eq!(rep2.missing[1].name, "VCRUNTIME140.dll");
        assert!(rep2.missing[1]
            .hint
            .unwrap()
            .contains("Visual C++ 2015-2022 Redistributable"));
        assert_eq!(rep2.dynamic_vc_runtime, vec!["VCRUNTIME140.dll"]);

        // 3. Placing `my_helper_lib.dll` beside the plugin resolves it (matching `#279`).
        fs::write(plugin_dir.join("my_helper_lib.dll"), b"helper").unwrap();
        let rep3 = check_plugin_dependencies_with_system_dir(&needy, &[], Some(&empty_sys));
        assert_eq!(rep3.missing.len(), 1);
        assert_eq!(rep3.missing[0].name, "VCRUNTIME140.dll");
    }
}

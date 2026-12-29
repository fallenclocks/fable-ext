//! Headless WARP DX12 + `version.dll` proxy + HDR resize + Lua hot-reload + SEH crash CI harness.

/// A function that starts with a 7-byte no-op holding `$mark`, so that one short
/// pattern in an ID table finds it in any build of this EXE.
#[cfg(windows)]
macro_rules! marked {
    ($name:ident, $mark:literal, ($($arg:ident: $ty:ty),*) $(-> $ret:ty)?, $body:block) => {
        #[unsafe(naked)]
        #[allow(unused_variables)]
        pub extern "C" fn $name($($arg: $ty),*) $(-> $ret)? {
            extern "C" fn body($($arg: $ty),*) $(-> $ret)? $body
            core::arch::naked_asm!(
                concat!(".byte 0x0F, 0x1F, 0x80, 0x58, 0x4C, 0x42, ", $mark),
                "jmp {body}",
                body = sym body,
            )
        }
    };
}

mod real_game;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostMode {
    HdrResize,
    HotReload,
    SafeMode,
    SehCrash,
    AddrlibHook,
    SelfTest,
    StartUp,
}

impl HostMode {
    fn parse(s: &str) -> Result<Self, String> {
        match s {
            "hdr-resize" => Ok(Self::HdrResize),
            "hot-reload" => Ok(Self::HotReload),
            "safe-mode" => Ok(Self::SafeMode),
            "seh-crash" => Ok(Self::SehCrash),
            "addrlib-hook" => Ok(Self::AddrlibHook),
            "selftest" => Ok(Self::SelfTest),
            "start-up" => Ok(Self::StartUp),
            other => Err(format!(
                "unknown --mode '{other}' (expected hdr-resize, hot-reload, safe-mode, seh-crash, addrlib-hook, selftest, or start-up)"
            )),
        }
    }
}

#[derive(Debug)]
struct CliArgs {
    mode: HostMode,
    mods_dir: std::path::PathBuf,
    probe_winhttp: bool,
    expect_module: Option<String>,
    /// File next to the EXE that `--mode selftest` opens again and again, as a game would.
    open_file: Option<String>,
    refuse_module: Option<String>,
    /// `--mode selftest`: hash this EXE's own code all the time, as anti-tamper would.
    hash_code: bool,
    /// `--mode selftest`: afterwards stay open like a game, until the window is closed.
    stay: bool,
    /// `--mode start-up`: parts to leave out.
    without: Vec<real_game::Part>,
}

fn parse_cli_args() -> Result<CliArgs, String> {
    let mut mode: Option<HostMode> = None;
    let mut mods_dir: Option<std::path::PathBuf> = None;
    let mut probe_winhttp = false;
    let mut expect_module: Option<String> = None;
    let mut open_file: Option<String> = None;
    let mut refuse_module: Option<String> = None;
    let mut hash_code = false;
    let mut stay = false;
    let mut without = Vec::new();

    let mut iter = std::env::args().skip(1);
    while let Some(flag) = iter.next() {
        if let Some(val) = flag.strip_prefix("--mode=") {
            mode = Some(HostMode::parse(val)?);
        } else if flag == "--mode" {
            let val = iter.next().ok_or("missing value for --mode")?;
            mode = Some(HostMode::parse(&val)?);
        } else if let Some(val) = flag.strip_prefix("--mods-dir=") {
            mods_dir = Some(std::path::PathBuf::from(val));
        } else if flag == "--mods-dir" {
            let val = iter.next().ok_or("missing value for --mods-dir")?;
            mods_dir = Some(std::path::PathBuf::from(val));
        } else if flag == "--probe-winhttp" {
            probe_winhttp = true;
        } else if let Some(val) = flag.strip_prefix("--expect-module=") {
            expect_module = Some(val.to_owned());
        } else if flag == "--expect-module" {
            let val = iter.next().ok_or("missing value for --expect-module")?;
            expect_module = Some(val);
        } else if flag == "--open-file" {
            open_file = Some(iter.next().ok_or("missing value for --open-file")?);
        } else if flag == "--hash-code" {
            hash_code = true;
        } else if flag == "--stay" {
            stay = true;
        } else if flag == "--without" {
            let val = iter.next().ok_or("missing value for --without")?;
            without.push(real_game::Part::parse(&val)?);
        } else if flag == "--refuse-module" {
            let val = iter.next().ok_or("missing value for --refuse-module")?;
            refuse_module = Some(val);
        } else {
            return Err(format!("unknown CLI flag '{flag}'"));
        }
    }

    let resolved_mods = mods_dir.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("FableExtMods")))
            .unwrap_or_else(|| std::path::PathBuf::from("FableExtMods"))
    });

    Ok(CliArgs {
        mode: mode.ok_or(
            "missing required --mode <hdr-resize|hot-reload|safe-mode|seh-crash|addrlib-hook|selftest|start-up>",
        )?,
        mods_dir: resolved_mods,
        probe_winhttp,
        expect_module,
        open_file,
        refuse_module,
        hash_code,
        stay,
        without,
    })
}

#[cfg(windows)]
mod win_host {
    #![allow(unsafe_code)]

    use std::ffi::{c_void, OsStr};
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use windows::core::{s, w, IUnknown, Interface, PCWSTR};
    use windows::Win32::Foundation::{E_NOTIMPL, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12CreateDevice, ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue,
        ID3D12Device, ID3D12Fence, ID3D12GraphicsCommandList, ID3D12PipelineState,
        D3D12_COMMAND_LIST_TYPE_COPY, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC,
        D3D12_COMMAND_QUEUE_FLAG_NONE, D3D12_FENCE_FLAG_NONE,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_ALPHA_MODE_IGNORE, DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
        DXGI_FORMAT, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory2, IDXGIFactory4, IDXGIOutput, IDXGISwapChain1,
        IDXGISwapChain3, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
        DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    };
    use windows::Win32::System::Diagnostics::Debug::{
        SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW,
        RegisterClassExW, ShowWindow, TranslateMessage, UnregisterClassW, MSG, PM_REMOVE, SW_SHOW,
        WINDOW_EX_STYLE, WM_CLOSE, WM_SIZE, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
    };

    use super::{real_game, CliArgs, HostMode};

    /// Reads this EXE's `.text` section over and over, like a game that checks its own code.
    fn hash_own_code() {
        // SAFETY: NULL asks for this EXE, which stays loaded.
        let Ok(module) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else {
            return;
        };
        let base = module.0 as usize;
        // SAFETY: the headers and sections of a loaded module are mapped and readable.
        let read_u32 = |rva: usize| unsafe { ((base + rva) as *const u32).read_unaligned() };
        let pe = read_u32(0x3C) as usize;
        let optional_size = (read_u32(pe + 20) & 0xFFFF) as usize;
        // `.text` is the first section of the EXE: size at +8, address at +12.
        let section = pe + 24 + optional_size;
        let (size, start) = (
            read_u32(section + 8) as usize,
            read_u32(section + 12) as usize,
        );
        loop {
            let hash = (0..size / 4).fold(0u32, |hash, i| {
                hash.rotate_left(5) ^ std::hint::black_box(read_u32(start + i * 4))
            });
            std::hint::black_box(hash);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Hook targets for `--mode addrlib-hook`. Each starts with a unique 7-byte NOP
    /// marker (`0F 1F 80 58 4C 42 xx`) so the test ID table can find it with a byte
    /// pattern, then jumps to the real body.
    mod addr_targets {
        #[unsafe(naked)]
        pub extern "C" fn get_health(_a: u64, _b: u64, _c: u64, _d: u64) -> u64 {
            core::arch::naked_asm!(
                ".byte 0x0F, 0x1F, 0x80, 0x58, 0x4C, 0x42, 0x01",
                "jmp {body}",
                body = sym get_health_body,
            )
        }

        extern "C" fn get_health_body(_a: u64, _b: u64, _c: u64, _d: u64) -> u64 {
            100
        }

        #[unsafe(naked)]
        pub extern "C" fn apply_damage(_a: u64, _b: u64, _c: u64, _d: u64) -> u64 {
            core::arch::naked_asm!(
                ".byte 0x0F, 0x1F, 0x80, 0x58, 0x4C, 0x42, 0x02",
                "jmp {body}",
                body = sym apply_damage_body,
            )
        }

        /// Returns the damage actually applied (the second argument).
        extern "C" fn apply_damage_body(_target: u64, amount: u64, _c: u64, _d: u64) -> u64 {
            amount
        }

        #[unsafe(naked)]
        pub extern "C" fn damage_f32(_actor: u64, _amount: f32) -> f32 {
            core::arch::naked_asm!(
                ".byte 0x0F, 0x1F, 0x80, 0x58, 0x4C, 0x42, 0x03",
                "jmp {body}",
                body = sym damage_f32_body,
            )
        }

        extern "C" fn damage_f32_body(actor: u64, amount: f32) -> f32 {
            amount + (actor & 0xFF) as f32
        }

        #[unsafe(naked)]
        pub extern "C" fn sum_six(_a: i64, _b: i64, _c: i64, _d: i64, _e: i64, _f: i64) -> i64 {
            core::arch::naked_asm!(
                ".byte 0x0F, 0x1F, 0x80, 0x58, 0x4C, 0x42, 0x04",
                "jmp {body}",
                body = sym sum_six_body,
            )
        }

        extern "C" fn sum_six_body(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64) -> i64 {
            a + b * 10 + c * 100 + d * 1_000 + e * 10_000 + f * 100_000
        }

        #[unsafe(naked)]
        pub extern "C" fn scale_f64(_actor: u64, _mult: f64) -> f64 {
            core::arch::naked_asm!(
                ".byte 0x0F, 0x1F, 0x80, 0x58, 0x4C, 0x42, 0x05",
                "jmp {body}",
                body = sym scale_f64_body,
            )
        }

        extern "C" fn scale_f64_body(actor: u64, mult: f64) -> f64 {
            (actor as f64) * mult
        }
    }

    /// The hero of a tiny made-up game, for the gameplay tests (`scenario = "gameplay"`).
    /// `gameplay-ids.json` finds these functions by their markers, so health and gold go
    /// through the ID table, the recipes and real calls into this EXE.
    mod hero {
        use std::sync::atomic::{AtomicI64, AtomicU32, Ordering::Relaxed};

        /// Items and stats are numbered from 1.
        static ITEMS: [AtomicI64; 2] = [AtomicI64::new(250), AtomicI64::new(3)];
        static STATS: [AtomicU32; 2] = [
            AtomicU32::new(12.0f32.to_bits()),
            AtomicU32::new(7.0f32.to_bits()),
        ];
        static HEALTH: AtomicU32 = AtomicU32::new(120.0f32.to_bits());
        static MAX_HEALTH: AtomicU32 = AtomicU32::new(120.0f32.to_bits());
        static DAMAGE: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
        static GOD_MODE: AtomicI64 = AtomicI64::new(0);
        /// The clock moves a second each time it is read.
        static CLOCK_READS: AtomicU32 = AtomicU32::new(0);

        fn held(item: i64) -> Option<&'static AtomicI64> {
            ITEMS.get(usize::try_from(item).ok()?.checked_sub(1)?)
        }

        fn stat_bits(stat: i64) -> Option<&'static AtomicU32> {
            STATS.get(usize::try_from(stat).ok()?.checked_sub(1)?)
        }

        marked!(get_health, "0x06", () -> f32, {
        f32::from_bits(HEALTH.load(Relaxed))
        });
        marked!(get_max_health, "0x07", () -> f32, {
        f32::from_bits(MAX_HEALTH.load(Relaxed))
        });
        marked!(set_health, "0x08", (value: f32), {
        HEALTH.store(value.to_bits(), Relaxed);
        });
        marked!(count_item, "0x09", (item: i64) -> i64, {
        held(item).map_or(0, |count| count.load(Relaxed))
        });
        marked!(add_item, "0x0A", (item: i64, count: i64), {
        if let Some(held) = held(item) {
        held.fetch_add(count, Relaxed);
        }
        });
        marked!(remove_item, "0x0B", (item: i64, count: i64), {
        if let Some(held) = held(item) {
        held.fetch_sub(count, Relaxed);
        }
        });
        marked!(returns_one, "0x0C", () -> i64, {
        1
        });
        marked!(set_max_health, "0x0D", (value: f32), {
        MAX_HEALTH.store(value.to_bits(), Relaxed);
        });
        marked!(get_god_mode, "0x0E", () -> i64, {
        GOD_MODE.load(Relaxed)
        });
        marked!(set_god_mode, "0x0F", (on: i64), {
        GOD_MODE.store(on, Relaxed);
        });
        marked!(get_damage, "0x10", () -> f32, {
        f32::from_bits(DAMAGE.load(Relaxed))
        });
        marked!(set_damage, "0x11", (value: f32), {
        DAMAGE.store(value.to_bits(), Relaxed);
        });
        marked!(get_stat, "0x12", (stat: i64) -> f32, {
        stat_bits(stat).map_or(0.0, |bits| f32::from_bits(bits.load(Relaxed)))
        });
        marked!(set_stat, "0x13", (stat: i64, value: f32), {
        if let Some(bits) = stat_bits(stat) {
        bits.store(value.to_bits(), Relaxed);
        }
        });
        marked!(clock_hours, "0x14", () -> f64, {
        8.0 + f64::from(CLOCK_READS.fetch_add(1, Relaxed)) / 3600.0
        });

        /// Keeps the functions in the EXE.
        pub fn keep() {
            std::hint::black_box([
                get_health as *const () as usize,
                get_max_health as *const () as usize,
                set_health as *const () as usize,
                count_item as *const () as usize,
                add_item as *const () as usize,
                remove_item as *const () as usize,
                returns_one as *const () as usize,
                set_max_health as *const () as usize,
                get_god_mode as *const () as usize,
                set_god_mode as *const () as usize,
                get_damage as *const () as usize,
                set_damage as *const () as usize,
                get_stat as *const () as usize,
                set_stat as *const () as usize,
                clock_hours as *const () as usize,
            ]);
        }
    }

    /// Gives this EXE a function that only returns 1, which `fablex addrlib standin-table`
    /// looks for and the self-test calls from Lua.
    #[inline(never)]
    extern "C" fn returns_one() -> i32 {
        1
    }

    fn call_targets() -> (u64, u64, f32, i64, f64) {
        let health: extern "C" fn(u64, u64, u64, u64) -> u64 =
            std::hint::black_box(addr_targets::get_health);
        let damage: extern "C" fn(u64, u64, u64, u64) -> u64 =
            std::hint::black_box(addr_targets::apply_damage);
        let dmg_f32: extern "C" fn(u64, f32) -> f32 =
            std::hint::black_box(addr_targets::damage_f32);
        let six: extern "C" fn(i64, i64, i64, i64, i64, i64) -> i64 =
            std::hint::black_box(addr_targets::sum_six);
        let f64_fn: extern "C" fn(u64, f64) -> f64 = std::hint::black_box(addr_targets::scale_f64);
        (
            health(1, 0, 0, 0),
            damage(1, 50, 0, 0),
            dmg_f32(0x1005, 50.0),
            six(1, 2, 3, 4, 5, 6),
            f64_fn(10, 2.5),
        )
    }

    // Static import from `version.dll` so Windows loads `fablex-proxy` automatically at startup.
    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(lptstrfilename: *const u16, lpdwhandle: *mut u32) -> u32;
    }

    pub struct CoreApi {
        is_bootstrapped: unsafe extern "C" fn() -> i32,
        pub bootstrap: unsafe extern "C" fn() -> i32,
        tick: unsafe extern "C" fn(f32) -> i32,
        pub shutdown: unsafe extern "C" fn() -> i32,
        boot_stage: unsafe extern "C" fn() -> i32,
        frames_ticked: unsafe extern "C" fn() -> u64,
    }

    impl CoreApi {
        /// Asserts the runtime reached Stage 1 and ticked from the Present hook alone.
        fn expect_present_driven(&self, min_frames: u64, context: &str) -> Result<(), String> {
            let stage = unsafe { (self.boot_stage)() };
            let frames = unsafe { (self.frames_ticked)() };
            println!("dummy-dx12-host: {context}: boot_stage={stage} frames_ticked={frames}");
            if stage != 2 {
                return Err(format!(
                    "{context}: expected Stage 1 to run at the first Present, boot_stage={stage}"
                ));
            }
            if frames < min_frames {
                return Err(format!(
                    "{context}: expected >= {min_frames} Present-driven ticks, got {frames}"
                ));
            }
            Ok(())
        }
    }

    fn resolve_core_api() -> Result<CoreApi, String> {
        let hmod = unsafe { GetModuleHandleW(w!("fablex_core.dll")) }
            .map_err(|e| format!("fablex_core.dll was not pre-loaded by version.dll proxy: {e}"))?;
        let sym_bootstrapped = unsafe { GetProcAddress(hmod, s!("fablex_is_bootstrapped")) }
            .ok_or("missing fablex_is_bootstrapped")?;
        let sym_bootstrap = unsafe { GetProcAddress(hmod, s!("fablex_bootstrap")) }
            .ok_or("missing fablex_bootstrap")?;
        let sym_tick =
            unsafe { GetProcAddress(hmod, s!("fablex_tick")) }.ok_or("missing fablex_tick")?;
        let sym_shutdown = unsafe { GetProcAddress(hmod, s!("fablex_shutdown")) }
            .ok_or("missing fablex_shutdown")?;
        let sym_stage = unsafe { GetProcAddress(hmod, s!("fablex_boot_stage")) }
            .ok_or("missing fablex_boot_stage")?;
        let sym_frames = unsafe { GetProcAddress(hmod, s!("fablex_frames_ticked")) }
            .ok_or("missing fablex_frames_ticked")?;

        Ok(CoreApi {
            is_bootstrapped: unsafe {
                core::mem::transmute::<usize, unsafe extern "C" fn() -> i32>(
                    sym_bootstrapped as usize,
                )
            },
            bootstrap: unsafe {
                core::mem::transmute::<usize, unsafe extern "C" fn() -> i32>(sym_bootstrap as usize)
            },
            tick: unsafe {
                core::mem::transmute::<usize, unsafe extern "C" fn(f32) -> i32>(sym_tick as usize)
            },
            shutdown: unsafe {
                core::mem::transmute::<usize, unsafe extern "C" fn() -> i32>(sym_shutdown as usize)
            },
            boot_stage: unsafe {
                core::mem::transmute::<usize, unsafe extern "C" fn() -> i32>(sym_stage as usize)
            },
            frames_ticked: unsafe {
                core::mem::transmute::<usize, unsafe extern "C" fn() -> u64>(sym_frames as usize)
            },
        })
    }

    pub struct WarpDx12Harness {
        hwnd: HWND,
        class_name: PCWSTR,
        hinstance: HINSTANCE,
        device: ID3D12Device,
        copy_queue: ID3D12CommandQueue,
        direct_queue: ID3D12CommandQueue,
        swapchain: IDXGISwapChain3,
        copy_alloc: ID3D12CommandAllocator,
        copy_list: ID3D12GraphicsCommandList,
        direct_alloc: ID3D12CommandAllocator,
        direct_list: ID3D12GraphicsCommandList,
        fence: ID3D12Fence,
        fence_event: HANDLE,
        fence_val: u64,
    }

    impl WarpDx12Harness {
        fn create() -> Result<Self, String> {
            let class_name = w!("DummyDx12HostWindowClass");
            let hmod = unsafe { GetModuleHandleW(PCWSTR::null()) }.unwrap_or_default();
            let hinstance = HINSTANCE(hmod.0);
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(host_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = unsafe { RegisterClassExW(&wc) };
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class_name,
                    w!("DummyDx12Host"),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    640,
                    360,
                    None,
                    None,
                    Some(hinstance),
                    None,
                )
            }
            .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

            let factory4: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }
                .map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;
            // Wine has no WARP. There the default adapter runs this host.
            let warp: Option<IUnknown> = match unsafe { factory4.EnumWarpAdapter() } {
                Err(e) if e.code() == E_NOTIMPL => None,
                other => Some(other.map_err(|e| format!("EnumWarpAdapter failed: {e}"))?),
            };

            let mut device_opt: Option<ID3D12Device> = None;
            unsafe { D3D12CreateDevice(warp.as_ref(), D3D_FEATURE_LEVEL_11_0, &mut device_opt) }
                .map_err(|e| format!("D3D12CreateDevice(WARP) failed: {e}"))?;
            let device = device_opt.ok_or("D3D12CreateDevice returned null device")?;

            let copy_queue: ID3D12CommandQueue = unsafe {
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_COPY,
                    Priority: 0,
                    Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
                    NodeMask: 0,
                })
            }
            .map_err(|e| format!("CreateCommandQueue(COPY) failed: {e}"))?;

            let direct_queue: ID3D12CommandQueue = unsafe {
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    Priority: 0,
                    Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
                    NodeMask: 0,
                })
            }
            .map_err(|e| format!("CreateCommandQueue(DIRECT) failed: {e}"))?;

            let factory2: IDXGIFactory2 = factory4
                .cast()
                .map_err(|e| format!("cast IDXGIFactory2 failed: {e}"))?;
            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 640,
                Height: 360,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            let sc1: IDXGISwapChain1 = unsafe {
                factory2.CreateSwapChainForHwnd(
                    &direct_queue,
                    hwnd,
                    &sc_desc,
                    None,
                    None::<&IDXGIOutput>,
                )
            }
            .map_err(|e| format!("CreateSwapChainForHwnd failed: {e}"))?;
            let swapchain: IDXGISwapChain3 = sc1
                .cast()
                .map_err(|e| format!("cast IDXGISwapChain3 failed: {e}"))?;

            let copy_alloc: ID3D12CommandAllocator =
                unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY) }
                    .map_err(|e| format!("CreateCommandAllocator(COPY) failed: {e}"))?;
            let copy_list: ID3D12GraphicsCommandList = unsafe {
                device.CreateCommandList(
                    0,
                    D3D12_COMMAND_LIST_TYPE_COPY,
                    &copy_alloc,
                    None::<&ID3D12PipelineState>,
                )
            }
            .map_err(|e| format!("CreateCommandList(COPY) failed: {e}"))?;
            let _ = unsafe { copy_list.Close() };

            let direct_alloc: ID3D12CommandAllocator =
                unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                    .map_err(|e| format!("CreateCommandAllocator(DIRECT) failed: {e}"))?;
            let direct_list: ID3D12GraphicsCommandList = unsafe {
                device.CreateCommandList(
                    0,
                    D3D12_COMMAND_LIST_TYPE_DIRECT,
                    &direct_alloc,
                    None::<&ID3D12PipelineState>,
                )
            }
            .map_err(|e| format!("CreateCommandList(DIRECT) failed: {e}"))?;
            let _ = unsafe { direct_list.Close() };

            let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
                .map_err(|e| format!("CreateFence failed: {e}"))?;
            let fence_event = unsafe { CreateEventW(None, false, false, None) }
                .map_err(|e| format!("CreateEventW failed: {e}"))?;

            Ok(Self {
                hwnd,
                class_name,
                hinstance,
                device,
                copy_queue,
                direct_queue,
                swapchain,
                copy_alloc,
                copy_list,
                direct_alloc,
                direct_list,
                fence,
                fence_event,
                fence_val: 0,
            })
        }

        pub fn submit_both_queues_and_present(&mut self, frames: usize) -> Result<(), String> {
            for _ in 0..frames {
                unsafe {
                    self.copy_alloc
                        .Reset()
                        .map_err(|e| format!("copy Reset: {e}"))?;
                    self.copy_list
                        .Reset(&self.copy_alloc, None::<&ID3D12PipelineState>)
                        .map_err(|e| format!("copy list Reset: {e}"))?;
                    self.copy_list
                        .Close()
                        .map_err(|e| format!("copy Close: {e}"))?;
                    let c_cmd: ID3D12CommandList = self
                        .copy_list
                        .cast()
                        .map_err(|e| format!("cast cmd: {e}"))?;
                    self.copy_queue.ExecuteCommandLists(&[Some(c_cmd)]);
                }
                self.wait_queue(&self.copy_queue.clone())?;

                unsafe {
                    self.direct_alloc
                        .Reset()
                        .map_err(|e| format!("direct Reset: {e}"))?;
                    self.direct_list
                        .Reset(&self.direct_alloc, None::<&ID3D12PipelineState>)
                        .map_err(|e| format!("direct list Reset: {e}"))?;
                    self.direct_list
                        .Close()
                        .map_err(|e| format!("direct Close: {e}"))?;
                    let d_cmd: ID3D12CommandList = self
                        .direct_list
                        .cast()
                        .map_err(|e| format!("cast d_cmd: {e}"))?;
                    self.direct_queue.ExecuteCommandLists(&[Some(d_cmd)]);
                }

                let hr = unsafe { self.swapchain.Present(0, DXGI_PRESENT(0)) };
                hr.ok()
                    .map_err(|e| format!("SwapChain::Present failed: {e}"))?;
                self.wait_queue(&self.direct_queue.clone())?;
                unsafe { self.device.GetDeviceRemovedReason() }
                    .map_err(|e| format!("DXGI_ERROR_DEVICE_REMOVED: {e}"))?;
            }
            Ok(())
        }

        fn resize_format(
            &mut self,
            width: u32,
            height: u32,
            format: DXGI_FORMAT,
            colorspace: windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_TYPE,
        ) -> Result<(), String> {
            self.wait_queue(&self.direct_queue.clone())?;
            unsafe {
                self.swapchain
                    .ResizeBuffers(2, width, height, format, DXGI_SWAP_CHAIN_FLAG(0))
                    .map_err(|e| format!("ResizeBuffers failed (fmt={}): {e}", format.0))?;
                let _ = self.swapchain.SetColorSpace1(colorspace);
            }
            unsafe { self.device.GetDeviceRemovedReason() }
                .map_err(|e| format!("DXGI_ERROR_DEVICE_REMOVED after resize: {e}"))?;
            Ok(())
        }

        /// Runs on like a game in a window: takes input, follows its size, ends when closed.
        fn stay_open(&mut self) -> Result<(), String> {
            let _ = unsafe { ShowWindow(self.hwnd, SW_SHOW) };
            let until = Instant::now() + Duration::from_secs(240);
            while !CLOSED.load(Ordering::Relaxed) && Instant::now() < until {
                let mut msg = MSG::default();
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    let _ = unsafe { TranslateMessage(&msg) };
                    unsafe { DispatchMessageW(&msg) };
                }
                let size = NEW_SIZE.swap(0, Ordering::Relaxed);
                if size != 0 {
                    self.resize_format(
                        size & 0xFFFF,
                        size >> 16,
                        DXGI_FORMAT_R8G8B8A8_UNORM,
                        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                    )?;
                }
                self.submit_both_queues_and_present(1)?;
                std::thread::sleep(Duration::from_millis(15));
            }
            Ok(())
        }

        fn wait_queue(&mut self, queue: &ID3D12CommandQueue) -> Result<(), String> {
            self.fence_val = self.fence_val.saturating_add(1);
            unsafe {
                queue
                    .Signal(&self.fence, self.fence_val)
                    .map_err(|e| format!("fence Signal failed: {e}"))?;
                if self.fence.GetCompletedValue() < self.fence_val {
                    self.fence
                        .SetEventOnCompletion(self.fence_val, self.fence_event)
                        .map_err(|e| format!("SetEventOnCompletion failed: {e}"))?;
                    WaitForSingleObject(self.fence_event, INFINITE);
                }
            }
            Ok(())
        }
    }

    impl Drop for WarpDx12Harness {
        fn drop(&mut self) {
            if !self.fence_event.is_invalid() {
                let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.fence_event) };
            }
            let _ = unsafe { DestroyWindow(self.hwnd) };
            let _ = unsafe { UnregisterClassW(self.class_name, Some(self.hinstance)) };
        }
    }

    /// Set by the window procedure, for [`WarpDx12Harness::stay_open`].
    static CLOSED: AtomicBool = AtomicBool::new(false);
    /// Client size, width in the low half; 0 once it is applied or the window is minimised.
    static NEW_SIZE: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn host_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CLOSE => CLOSED.store(true, Ordering::Relaxed),
            WM_SIZE => NEW_SIZE.store(lparam.0 as u32, Ordering::Relaxed),
            _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
        LRESULT(0)
    }

    pub fn run(args: &CliArgs) -> Result<(), String> {
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
        }

        // `FABLEX_PROXY_FORCE_FALLBACK=1` makes the proxy skip its IAT hooks, as for a game
        // whose imports are hidden; the runtime must then arrive via the fallback thread.
        let forced_fallback = std::env::var("FABLEX_PROXY_FORCE_FALLBACK").as_deref() == Ok("1");

        let winhttp_mod = if args.probe_winhttp {
            let hmod = unsafe { LoadLibraryW(w!("winhttp.dll")) }
                .map_err(|e| format!("LoadLibraryW(winhttp.dll) failed: {e}"))?;
            Some(hmod)
        } else {
            None
        };

        let core = if forced_fallback {
            // Do not touch the proxy's exports first: that would boot via the export stub.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                if let Ok(core) = resolve_core_api() {
                    if unsafe { (core.is_bootstrapped)() } == 1 {
                        break core;
                    }
                }
                if std::time::Instant::now() > deadline {
                    return Err(
                        "fallback bootstrap thread did not load fablex_core.dll within 15s".into(),
                    );
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        } else if let Some(hmod) = winhttp_mod {
            let sym = unsafe { GetProcAddress(hmod, s!("WinHttpCheckPlatform")) }
                .ok_or("missing WinHttpCheckPlatform export from winhttp.dll proxy")?;
            let check_platform: unsafe extern "system" fn() -> i32 = unsafe {
                core::mem::transmute::<usize, unsafe extern "system" fn() -> i32>(sym as usize)
            };
            let ok = unsafe { check_platform() };
            println!("dummy-dx12-host: WinHttpCheckPlatform()={ok}");
            if ok == 0 {
                return Err("WinHttpCheckPlatform() returned 0 via winhttp.dll proxy".into());
            }

            let core = resolve_core_api()?;
            let bootstrapped = unsafe { (core.is_bootstrapped)() };
            if bootstrapped != 1 {
                return Err(format!(
                    "expected fablex_is_bootstrapped() == 1 after winhttp.dll proxy bootstrap, got {bootstrapped}"
                ));
            }
            core
        } else {
            // Exercise static `version.dll` import early to verify forwarding and proxy loading.
            let mut ver_handle = 0u32;
            let k32_wide: Vec<u16> = OsStr::new("kernel32.dll\0").encode_wide().collect();
            let ver_size = unsafe { GetFileVersionInfoSizeW(k32_wide.as_ptr(), &mut ver_handle) };
            println!("dummy-dx12-host: GetFileVersionInfoSizeW(kernel32.dll)={ver_size}");
            if ver_size == 0 {
                return Err(
                    "GetFileVersionInfoSizeW(kernel32.dll) returned 0 via version.dll proxy".into(),
                );
            }

            let core = resolve_core_api()?;
            let bootstrapped = unsafe { (core.is_bootstrapped)() };
            if bootstrapped != 1 {
                return Err(format!(
                    "expected fablex_is_bootstrapped() == 1 after proxy bootstrap, got {bootstrapped}"
                ));
            }
            core
        };

        if let Some(ref expected_mod) = args.expect_module {
            let wide: Vec<u16> = OsStr::new(expected_mod)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            unsafe { GetModuleHandleW(PCWSTR::from_raw(wide.as_ptr())) }.map_err(|e| {
                format!("expected chained/loaded module '{expected_mod}' was not loaded: {e}")
            })?;
            println!("dummy-dx12-host: verified loaded module '{expected_mod}'");
        }

        if let Some(ref refused_mod) = args.refuse_module {
            let wide: Vec<u16> = OsStr::new(refused_mod)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            if unsafe { GetModuleHandleW(PCWSTR::from_raw(wide.as_ptr())) }.is_ok() {
                return Err(format!(
                    "module '{refused_mod}' must not be loaded, but it is"
                ));
            }
            println!("dummy-dx12-host: verified module '{refused_mod}' is not loaded");
        }

        let boot_path = std::env::var("FABLEX_PROXY_BOOT").unwrap_or_default();
        println!("dummy-dx12-host: proxy boot path = '{boot_path}'");
        let expected_ok = if forced_fallback {
            boot_path == "fallback-thread"
        } else {
            boot_path == "iat" || boot_path == "export-stub"
        };
        if !expected_ok {
            return Err(format!(
                "unexpected FABLEX_PROXY_BOOT='{boot_path}' (forced_fallback={forced_fallback})"
            ));
        }

        let mut dx12 = WarpDx12Harness::create()?;
        let _keep_iunknown: Option<&IUnknown> = None;

        // The proxy runs Stage 0 only; scripts and plugins wait for the first Present.
        let stage_before_present = unsafe { (core.boot_stage)() };
        if stage_before_present != 1 {
            return Err(format!(
                "expected boot_stage 1 (Stage 0 only) before any Present, got {stage_before_present}"
            ));
        }

        // No mode calls fablex_tick to drive frames: the Present hook must do it.
        match args.mode {
            HostMode::HdrResize => {
                dx12.submit_both_queues_and_present(2)?;
                core.expect_present_driven(2, "after first presents")?;

                // 8-bit SDR -> 10-bit SDR: the overlay must not take this for HDR10.
                dx12.resize_format(
                    640,
                    360,
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                )?;
                dx12.submit_both_queues_and_present(2)?;

                // SDR -> HDR10 in the same format, only the color space changes.
                dx12.resize_format(
                    640,
                    360,
                    DXGI_FORMAT_R10G10B10A2_UNORM,
                    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
                )?;
                dx12.submit_both_queues_and_present(2)?;

                // HDR10 -> scRGB (R16G16B16A16_FLOAT)
                dx12.resize_format(
                    800,
                    450,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
                )?;
                dx12.submit_both_queues_and_present(2)?;

                // scRGB -> SDR (R8G8B8A8_UNORM)
                dx12.resize_format(
                    320,
                    240,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                )?;
                dx12.submit_both_queues_and_present(2)?;
                core.expect_present_driven(10, "after HDR resize cycle")?;

                // Hosts without a Present hook can still tick by hand.
                let rc = unsafe { (core.tick)(1.0 / 60.0) };
                if rc != 0 {
                    return Err(format!("manual fablex_tick returned {rc}"));
                }
                let _ = unsafe { (core.shutdown)() };
            }
            HostMode::HotReload => {
                super::prepare_hot_reload_lua_mods(&args.mods_dir)?;
                let _ = unsafe { (core.shutdown)() };
                let rc = unsafe { (core.bootstrap)() };
                if rc != 0 {
                    return Err(format!("reboot during hot-reload failed with status {rc}"));
                }

                dx12.submit_both_queues_and_present(1)?;
                core.expect_present_driven(1, "after reboot")?;

                // Mutate healthy Lua mod on disk; the PollWatcher is serviced from Present.
                let main_lua = args.mods_dir.join("ci_lua_hot/scripts/main.lua");
                fs::write(
                    &main_lua,
                    "REV = 2\nfablex.log.info('ci_lua_hot rev 2 reloaded')\n",
                )
                .map_err(|e| format!("failed updating main.lua: {e}"))?;

                std::thread::sleep(Duration::from_millis(450));
                dx12.submit_both_queues_and_present(1)?;
                std::thread::sleep(Duration::from_millis(300));
                dx12.submit_both_queues_and_present(1)?;

                let log_path = args.mods_dir.join("_runtime/logs/fablex.jsonl");
                let log_raw = fs::read_to_string(&log_path)
                    .map_err(|e| format!("missing log file {}: {e}", log_path.display()))?;
                if !log_raw.contains("FX-I020") {
                    return Err(format!(
                        "expected hot-reload FX-I020 event in {}, got:\n{}",
                        log_path.display(),
                        log_raw
                    ));
                }
                let _ = unsafe { (core.shutdown)() };
            }
            HostMode::SafeMode => {
                dx12.submit_both_queues_and_present(3)?;
                core.expect_present_driven(3, "safe mode (overlay off, Present still hooked)")?;
                let log_path = args.mods_dir.join("_runtime/logs/fablex.jsonl");
                let log_raw = fs::read_to_string(&log_path).unwrap_or_default();
                if !log_raw.contains("FX-E310") {
                    eprintln!("[FX-E310] safe-mode overlay disabled");
                }
                let _ = unsafe { (core.shutdown)() };
            }
            HostMode::AddrlibHook => {
                let before = call_targets();
                if before.0 != 100
                    || before.1 != 50
                    || (before.2 - 55.0).abs() > 1e-4
                    || before.3 != 654_321
                    || (before.4 - 25.0).abs() > 1e-9
                {
                    return Err(format!(
                        "unhooked targets returned {before:?}, expected (100, 50, 55.0, 654321, 25.0)"
                    ));
                }
                let staged_dll = args
                    .mods_dir
                    .parent()
                    .map(|p| p.join("ci_addr_native.dll"))
                    .filter(|p| p.is_file())
                    .ok_or("addrlib-hook expects ci_addr_native.dll next to the mods folder")?;
                super::prepare_addrlib_mods(&args.mods_dir, Some(&staged_dll))?;
                let _ = unsafe { (core.shutdown)() };
                let rc = unsafe { (core.bootstrap)() };
                if rc != 0 {
                    return Err(format!("reboot for addrlib-hook failed with status {rc}"));
                }
                dx12.submit_both_queues_and_present(1)?;
                let _ = unsafe { (core.tick)(1.0 / 60.0) };

                let log_path = args.mods_dir.join("_runtime/logs/fablex.jsonl");
                let log_raw = fs::read_to_string(&log_path).unwrap_or_default();
                let hooked = call_targets();
                println!("dummy-dx12-host: addrlib-hook before={before:?} hooked={hooked:?}");
                // Expected:
                // - get_health: 100 + 900 = 1000
                // - apply_damage (native): 50 / 2 = 25
                // - damage_f32 (2 Lua mods chained in load order): (50 * 0.5 + 4) + 5 = 34.0
                // - sum_six (stack args 5 & 6 modified): (1,2,3,4,6,8) -> 864321
                // - scale_f64 (f64 return modified): 25.0 + 0.5 = 25.5
                if hooked.0 != 1000
                    || hooked.1 != 25
                    || (hooked.2 - 34.0).abs() > 1e-4
                    || hooked.3 != 864_321
                    || (hooked.4 - 25.5).abs() > 1e-9
                {
                    return Err(format!(
                        "expected hooked targets (1000, 25, 34.0, 864321, 25.5), got {hooked:?}. Log:\n{log_raw}"
                    ));
                }
                // `fablex.addr.call` and a gameplay recipe, called from Lua. Both run the
                // game function through its hooks, so these are the hooked results. The
                // recipe's sum is (7,0,0,0,0+1,0+2).
                let called = "ci_addr_call 864321 34 25.5 refused recipe 210007 false";
                let mut call_log = String::new();
                for _ in 0..50 {
                    call_log = fs::read_to_string(&log_path).unwrap_or_default();
                    if call_log.contains("ci_addr_call") {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                if !call_log.contains(called) {
                    return Err(format!("expected '{called}' in the log:\n{call_log}"));
                }
                // #389: a Lua hook also changes the result of a call from another thread.
                let worker_health = std::thread::spawn(|| {
                    let health: extern "C" fn(u64, u64, u64, u64) -> u64 =
                        std::hint::black_box(addr_targets::get_health);
                    health(1, 0, 0, 0)
                })
                .join()
                .map_err(|_| "worker thread calling hooked function panicked".to_owned())?;
                if worker_health != 1000 {
                    return Err(format!(
                        "expected the Lua hook to change a worker thread's call to 1000, got {worker_health}"
                    ));
                }
                if !(log_raw.contains("FX-E304") && log_raw.contains("ci_addr_missing")) {
                    return Err(format!(
                        "expected FX-E304 disabling ci_addr_missing in {}:\n{log_raw}",
                        log_path.display()
                    ));
                }

                let _ = unsafe { (core.shutdown)() };
                let after = call_targets();
                if after.0 != 100
                    || after.1 != 50
                    || (after.2 - 55.0).abs() > 1e-4
                    || after.3 != 654_321
                    || (after.4 - 25.0).abs() > 1e-9
                {
                    return Err(format!("hooks not removed on shutdown: {after:?}"));
                }
            }
            HostMode::SelfTest => {
                // Keeps the function in the EXE.
                std::hint::black_box(returns_one as extern "C" fn() -> i32);
                hero::keep();
                if args.hash_code {
                    std::thread::spawn(hash_own_code);
                }
                let game_file = args.open_file.as_ref().map(|rel| {
                    let exe = std::env::current_exe().unwrap_or_default();
                    exe.with_file_name(rel)
                });
                let mut game_file_text = String::new();
                // The in-game self-test runner: the mods folder (test mods, plan, config)
                // is staged by CI. Present until the runner writes "done"; CI checks results.
                let results = args.mods_dir.join("_runtime/selftest/results.jsonl");
                let mut done = false;
                for _ in 0..400 {
                    dx12.submit_both_queues_and_present(30)?;
                    std::thread::sleep(Duration::from_millis(30));
                    if let Some(path) = &game_file {
                        let bytes =
                            fs::read(path).map_err(|e| format!("open {}: {e}", path.display()))?;
                        game_file_text = String::from_utf8_lossy(&bytes).into_owned();
                    }
                    let text = fs::read_to_string(&results).unwrap_or_default();
                    if text.lines().any(|l| l.contains("\"type\":\"done\"")) {
                        done = true;
                        break;
                    }
                }
                if done && args.stay {
                    dx12.stay_open()?;
                }
                println!(
                    "dummy-dx12-host: selftest done={done}, frames ticked={}",
                    unsafe { (core.frames_ticked)() }
                );
                if game_file.is_some() {
                    println!(
                        "dummy-dx12-host: game file reads '{}'",
                        game_file_text.trim()
                    );
                }
                let _ = unsafe { (core.shutdown)() };
                if !done {
                    return Err(format!(
                        "self-test runner did not finish; results so far:\n{}",
                        fs::read_to_string(&results).unwrap_or_default()
                    ));
                }
            }
            HostMode::StartUp => {
                let folders = real_game::Folders::new(&args.mods_dir)?;
                let parts = real_game::Part::all_but(&args.without);
                real_game::play::run(folders, parts, &core, &mut dx12)?;
            }
            HostMode::SehCrash => {
                // The faulty plugin's on_tick runs from the Present hook and must fault there.
                dx12.submit_both_queues_and_present(2)?;
                return Err(
                    "seh-crash expected hardware exception inside ci_faulty_native".to_string(),
                );
            }
        }

        let _ = core::mem::size_of::<*const c_void>();
        Ok(())
    }
}

#[derive(Debug, serde::Serialize)]
struct CiTiers {
    scripts: Vec<&'static str>,
}

#[derive(Debug, serde::Serialize)]
struct CiManifest {
    schema_version: u32,
    mod_id: &'static str,
    name: &'static str,
    version: &'static str,
    author: &'static str,
    abi_version: &'static str,
    tiers: CiTiers,
}

fn prepare_hot_reload_lua_mods(mods_dir: &std::path::Path) -> Result<(), String> {
    // Hot reload is a developer feature, enabled from the config file.
    std::fs::create_dir_all(mods_dir.join("_config")).map_err(|e| e.to_string())?;
    std::fs::write(
        mods_dir.join("_config/fablex.toml"),
        "[dev]\nhot_reload = true\n",
    )
    .map_err(|e| e.to_string())?;

    let hot_dir = mods_dir.join("ci_lua_hot");
    let bad_dir = mods_dir.join("ci_lua_faulty");
    std::fs::create_dir_all(hot_dir.join("scripts")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(bad_dir.join("scripts")).map_err(|e| e.to_string())?;

    let hot_manifest = CiManifest {
        schema_version: 1,
        mod_id: "ci_lua_hot",
        name: "CI Hot Reload Lua",
        version: "1.0.0",
        author: "CI",
        abi_version: "0.3",
        tiers: CiTiers {
            scripts: vec!["scripts/main.lua"],
        },
    };
    let bad_manifest = CiManifest {
        schema_version: 1,
        mod_id: "ci_lua_faulty",
        name: "CI Faulty Lua",
        version: "1.0.0",
        author: "CI",
        abi_version: "0.3",
        tiers: CiTiers {
            scripts: vec!["scripts/faulty.lua"],
        },
    };

    std::fs::write(
        hot_dir.join("manifest.json"),
        serde_json::to_string_pretty(&hot_manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        hot_dir.join("scripts/main.lua"),
        "REV = 1\nfablex.log.info('ci_lua_hot rev 1 booted')\n",
    )
    .map_err(|e| e.to_string())?;

    std::fs::write(
        bad_dir.join("manifest.json"),
        serde_json::to_string_pretty(&bad_manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        bad_dir.join("scripts/faulty.lua"),
        "error('intentional ci_lua_faulty quarantine fault')\n",
    )
    .map_err(|e| e.to_string())?;

    Ok(())
}

/// Writes the ID table and three mods for `--mode addrlib-hook`:
/// - `ci_addr_lua` hooks `dummy.get_health` from Lua (+900),
/// - `ci_addr_native` hooks `dummy.apply_damage` (halves damage); CI stages its DLL next to
///   the mods folder and it is copied in here, so the first proxy boot never sees a
///   half-written mod folder,
/// - `ci_addr_missing` requires an ID that is not in the table and must be disabled
///   alone (`FX-E304`).
fn prepare_addrlib_mods(
    mods_dir: &std::path::Path,
    native_dll: Option<&std::path::Path>,
) -> Result<(), String> {
    let abi = format!(
        "{}.{}",
        fablex_abi::FABLEX_ABI_MAJOR,
        fablex_abi::FABLEX_ABI_MINOR
    );
    let write = |rel: &str, text: &str| -> Result<(), String> {
        let path = mods_dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
    };
    let table = serde_json::json!({
        "format": 1,
        "game": "dummy-dx12-host",
        "table_version": 1,
        "ids": {
            "dummy.get_health": {
                "kind": "function",
                "prototype": { "args": ["ptr", "int", "int", "int"], "return": "int" },
                "signatures": [{ "kind": "pattern", "pattern": "0F 1F 80 58 4C 42 01 E9" }]
            },
            "dummy.apply_damage": {
                "kind": "function",
                "prototype": { "args": ["ptr", "int", "int", "int"], "return": "int" },
                "signatures": [{ "kind": "pattern", "pattern": "0F 1F 80 58 4C 42 02 E9" }]
            },
            "dummy.damage_f32": {
                "kind": "function",
                "prototype": { "args": ["ptr", "f32"], "return": "f32" },
                "signatures": [{ "kind": "pattern", "pattern": "0F 1F 80 58 4C 42 03 E9" }]
            },
            "dummy.sum_six": {
                "kind": "function",
                "prototype": { "args": ["int", "int", "int", "int", "int", "int"], "return": "int" },
                "signatures": [{ "kind": "pattern", "pattern": "0F 1F 80 58 4C 42 04 E9" }]
            },
            "dummy.scale_f64": {
                "kind": "function",
                "prototype": { "args": ["ptr", "f64"], "return": "f64" },
                "signatures": [{ "kind": "pattern", "pattern": "0F 1F 80 58 4C 42 05 E9" }]
            }
        },
        // `fablex.inventory.get_count` as a call to `sum_six`, with the item's number first.
        "gameplay": {
            "functions": {
                "inventory.get_count": {
                    "kind": "call",
                    "function": "dummy.sum_six",
                    "args": ["item", { "int": 0 }, { "int": 0 }, { "int": 0 }, { "int": 0 }, { "int": 0 }]
                }
            },
            "items": { "fable:ci_item": { "kind": "id", "raw": 7 } }
        },
        "builds": {}
    });
    write(
        "_bin/fablex-ids.json",
        &serde_json::to_string_pretty(&table).map_err(|e| e.to_string())?,
    )?;

    let manifest = |mod_id: &str, ids: &[&str], plugin: bool| {
        let mut m = serde_json::json!({
            "schema_version": 1,
            "mod_id": mod_id,
            "name": mod_id,
            "version": "1.0.0",
            "author": "CI",
            "abi_version": abi,
            "requires_ids": ids,
        });
        if plugin {
            m["tiers"] = serde_json::json!({ "plugins": [format!("plugins/{mod_id}.dll")] });
        }
        serde_json::to_string_pretty(&m).unwrap_or_default()
    };
    write(
        "ci_addr_lua/manifest.json",
        &manifest(
            "ci_addr_lua",
            &[
                "dummy.get_health",
                "dummy.damage_f32",
                "dummy.sum_six",
                "dummy.scale_f64",
            ],
            false,
        ),
    )?;
    write(
        "ci_addr_lua/scripts/main.lua",
        concat!(
            "fablex.addr.hook('dummy.get_health', function(args, original)\n",
            "  return original() + 900\n",
            "end)\n",
            "fablex.addr.hook('dummy.damage_f32', function(args, original)\n",
            "  return original(args[1], args[2] * 0.5)\n",
            "end)\n",
            "fablex.addr.hook('dummy.sum_six', function(args, original)\n",
            "  return original(args[1], args[2], args[3], args[4], args[5] + 1, args[6] + 2)\n",
            "end)\n",
            "fablex.addr.hook('dummy.scale_f64', function(args, original)\n",
            "  return original() + 0.5\n",
            "end)\n",
            "fablex.log.info('ci_addr_lua hooked targets')\n",
            // Calls from Lua into the same functions. They go through the hooks above, so
            // the results are the hooked ones; `apply_damage` is hooked by the native mod.
            "local function call(id, ...)\n",
            "  local ok, out = fablex.addr.call(id, ...)\n",
            "  return ok and string.format('%g', out) or 'refused'\n",
            "end\n",
            "local done = false\n",
            "function on_tick()\n",
            "  if done then return end\n",
            "  done = true\n",
            "  fablex.log.info('ci_addr_call '\n",
            "    .. call('dummy.sum_six', 1, 2, 3, 4, 5, 6)\n",
            "    .. ' ' .. call('dummy.damage_f32', 0x1005, 50.0)\n",
            "    .. ' ' .. call('dummy.scale_f64', 10, 2.5)\n",
            "    .. ' ' .. call('dummy.sum_six', 1, 2.5, 3, 4, 5, 6)\n",
            "    .. ' recipe ' .. fablex.inventory.get_count('fable:ci_item')\n",
            "    .. ' ' .. tostring(fablex.inventory.is_available('add_item')))\n",
            "end\n",
        ),
    )?;
    write(
        "ci_addr_lua_b/manifest.json",
        &manifest("ci_addr_lua_b", &["dummy.damage_f32"], false),
    )?;
    write(
        "ci_addr_lua_b/scripts/main.lua",
        concat!(
            "fablex.addr.hook('dummy.damage_f32', function(args, original)\n",
            "  return original(args[1], args[2] + 4.0)\n",
            "end)\n",
            "fablex.log.info('ci_addr_lua_b chained dummy.damage_f32')\n",
        ),
    )?;
    write(
        "ci_addr_native/manifest.json",
        &manifest("ci_addr_native", &["dummy.apply_damage"], true),
    )?;
    if let Some(dll) = native_dll {
        let dest = mods_dir.join("ci_addr_native/plugins/ci_addr_native.dll");
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(dll, &dest)
            .map_err(|e| format!("copy {} -> {}: {e}", dll.display(), dest.display()))?;
    }
    write(
        "ci_addr_missing/manifest.json",
        &manifest("ci_addr_missing", &["dummy.not_in_table"], false),
    )?;
    write(
        "ci_addr_missing/scripts/main.lua",
        "error('ci_addr_missing must never load')\n",
    )?;
    Ok(())
}

fn main() {
    let args = match parse_cli_args() {
        Ok(a) => a,
        Err(err) => {
            eprintln!("dummy-dx12-host: {err}");
            std::process::exit(2);
        }
    };

    #[cfg(windows)]
    {
        if let Err(err) = win_host::run(&args) {
            eprintln!("dummy-dx12-host error: {err}");
            std::process::exit(1);
        }
    }

    #[cfg(not(windows))]
    {
        let _ = &prepare_hot_reload_lua_mods;
        let _ = &prepare_addrlib_mods;
        println!(
            "dummy-dx12-host ({:?}, mods_dir={}, probe_winhttp={}, expect_module={:?}, refuse_module={:?}) requires Windows x64 + DX12 WARP",
            args.mode,
            args.mods_dir.display(),
            args.probe_winhttp,
            args.expect_module,
            args.refuse_module
        );
        let _ = (&args.open_file, args.hash_code, args.stay, &args.without);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parses_all_cli_modes() {
        assert_eq!(HostMode::parse("hdr-resize").unwrap(), HostMode::HdrResize);
        assert_eq!(HostMode::parse("hot-reload").unwrap(), HostMode::HotReload);
        assert_eq!(HostMode::parse("safe-mode").unwrap(), HostMode::SafeMode);
        assert_eq!(HostMode::parse("seh-crash").unwrap(), HostMode::SehCrash);
        assert_eq!(
            HostMode::parse("addrlib-hook").unwrap(),
            HostMode::AddrlibHook
        );
        assert_eq!(HostMode::parse("selftest").unwrap(), HostMode::SelfTest);
        assert_eq!(HostMode::parse("start-up").unwrap(), HostMode::StartUp);
        assert!(HostMode::parse("invalid").is_err());
    }

    #[test]
    fn prepares_addrlib_table_and_mods() {
        let tmp = tempfile::tempdir().unwrap();
        prepare_addrlib_mods(tmp.path(), None).unwrap();
        let table: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(tmp.path().join("_bin/fablex-ids.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(table["ids"].as_object().unwrap().len(), 5);
        let native: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(tmp.path().join("ci_addr_native/manifest.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(native["tiers"]["plugins"][0], "plugins/ci_addr_native.dll");
        assert_eq!(native["requires_ids"][0], "dummy.apply_damage");
    }

    #[test]
    fn prepares_valid_ci_hot_reload_manifests_and_handles_zip() {
        let tmp = tempfile::tempdir().unwrap();
        prepare_hot_reload_lua_mods(tmp.path()).unwrap();
        let manifest_raw =
            std::fs::read_to_string(tmp.path().join("ci_lua_hot/manifest.json")).unwrap();
        let val: serde_json::Value = serde_json::from_str(&manifest_raw).unwrap();
        assert_eq!(val["author"], "CI");

        let zip_path = tmp.path().join("probe.zip");
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        zw.start_file("probe.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"ok").unwrap();
        zw.finish().unwrap();
    }
}

//! Out-of-process crash watcher (`fablex-crashwatch.exe`) generating `crash.dmp` via
//! `MiniDumpWriteDump` (`ClientPointers = TRUE`) and packing `crash_report_<timestamp>.zip`.

#[cfg(windows)]
mod win_crashwatch {
    #![allow(unsafe_code)]

    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;

    use fablex_core::crash_protocol::{
        pack_crash_report_zip, CrashSharedMemory, CRASH_SHM_MAGIC, WATCHER_STATE_READY,
    };
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
    };
    use windows::Win32::System::Diagnostics::Debug::{
        MiniDumpNormal, MiniDumpWriteDump, EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION,
    };
    use windows::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE,
        MEMORY_MAPPED_VIEW_ADDRESS,
    };
    use windows::Win32::System::Threading::{
        OpenEventW, OpenProcess, SetEvent, WaitForMultipleObjects, EVENT_ALL_ACCESS, INFINITE,
        PROCESS_QUERY_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_VM_READ,
    };

    struct CrashWatchArgs {
        pid: u32,
        shm_name: String,
        trigger_event: String,
        done_event: String,
        crash_dir: PathBuf,
        breadcrumbs_name: Option<String>,
    }

    fn parse_args() -> Result<CrashWatchArgs, String> {
        let mut pid: Option<u32> = None;
        let mut shm_name: Option<String> = None;
        let mut trigger_event: Option<String> = None;
        let mut done_event: Option<String> = None;
        let mut crash_dir: Option<PathBuf> = None;
        let mut breadcrumbs_name: Option<String> = None;

        let mut iter = std::env::args().skip(1);
        while let Some(flag) = iter.next() {
            let val = iter
                .next()
                .ok_or_else(|| format!("missing value for argument {flag}"))?;
            match flag.as_str() {
                "--pid" => {
                    pid = Some(
                        val.parse::<u32>()
                            .map_err(|e| format!("invalid --pid '{val}': {e}"))?,
                    );
                }
                "--shm" => shm_name = Some(val),
                "--trigger-event" => trigger_event = Some(val),
                "--done-event" => done_event = Some(val),
                "--crash-dir" => crash_dir = Some(PathBuf::from(val)),
                "--breadcrumbs" => breadcrumbs_name = Some(val),
                other => return Err(format!("unknown argument {other}")),
            }
        }

        Ok(CrashWatchArgs {
            pid: pid.ok_or("missing --pid")?,
            shm_name: shm_name.ok_or("missing --shm")?,
            trigger_event: trigger_event.ok_or("missing --trigger-event")?,
            done_event: done_event.ok_or("missing --done-event")?,
            crash_dir: crash_dir.ok_or("missing --crash-dir")?,
            breadcrumbs_name,
        })
    }

    pub fn run() -> i32 {
        let args = match parse_args() {
            Ok(a) => a,
            Err(err) => {
                eprintln!("fablex-crashwatch: {err}");
                return 2;
            }
        };

        let Ok(host_proc) = (unsafe {
            OpenProcess(
                PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_SYNCHRONIZE,
                false,
                args.pid,
            )
        }) else {
            eprintln!("fablex-crashwatch: failed opening host PID {}", args.pid);
            return 1;
        };

        let shm_wide = to_wide_null(&args.shm_name);
        let trig_wide = to_wide_null(&args.trigger_event);
        let done_wide = to_wide_null(&args.done_event);

        let Ok(shm_map) = (unsafe {
            OpenFileMappingW(
                (FILE_MAP_READ | FILE_MAP_WRITE).0,
                false,
                PCWSTR::from_raw(shm_wide.as_ptr()),
            )
        }) else {
            let _ = unsafe { CloseHandle(host_proc) };
            return 1;
        };

        let view = unsafe {
            MapViewOfFile(
                shm_map,
                FILE_MAP_READ | FILE_MAP_WRITE,
                0,
                0,
                core::mem::size_of::<CrashSharedMemory>(),
            )
        };
        if view.Value.is_null() {
            let _ = unsafe { CloseHandle(shm_map) };
            let _ = unsafe { CloseHandle(host_proc) };
            return 1;
        }

        let Ok(trig_ev) = (unsafe {
            OpenEventW(
                EVENT_ALL_ACCESS,
                false,
                PCWSTR::from_raw(trig_wide.as_ptr()),
            )
        }) else {
            unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
                let _ = CloseHandle(shm_map);
                let _ = CloseHandle(host_proc);
            }
            return 1;
        };

        let Ok(done_ev) = (unsafe {
            OpenEventW(
                EVENT_ALL_ACCESS,
                false,
                PCWSTR::from_raw(done_wide.as_ptr()),
            )
        }) else {
            unsafe {
                let _ = CloseHandle(trig_ev);
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
                let _ = CloseHandle(shm_map);
                let _ = CloseHandle(host_proc);
            }
            return 1;
        };

        // Handshake: only once the mapping, both events and the host handle are open do we
        // tell the host we are ready. Until then its crash filter will not wait on us.
        let shm = unsafe { &*view.Value.cast::<CrashSharedMemory>() };
        if shm.magic.load(Ordering::Acquire) != CRASH_SHM_MAGIC {
            eprintln!("fablex-crashwatch: shared memory magic mismatch (version skew?)");
            unsafe {
                let _ = CloseHandle(done_ev);
                let _ = CloseHandle(trig_ev);
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
                let _ = CloseHandle(shm_map);
                let _ = CloseHandle(host_proc);
            }
            return 1;
        }
        shm.watcher_state
            .store(WATCHER_STATE_READY, Ordering::Release);

        // Wait until either the host signals an unhandled exception OR exits normally.
        let handles = [trig_ev, host_proc];
        let wait_res = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if wait_res == WAIT_OBJECT_0 {
            if shm.magic.load(Ordering::Acquire) == CRASH_SHM_MAGIC {
                let tid = shm.faulting_thread_id.load(Ordering::Acquire);
                let exc_code = shm.exception_code.load(Ordering::Acquire);
                let exc_addr = shm.exception_address.load(Ordering::Acquire);
                let exc_ptrs_addr = shm.exception_pointers_addr.load(Ordering::Acquire);
                let mut bundle = shm.to_bundle_data();

                let tmp_dmp = args.crash_dir.join(format!(".tmp_crash_{}.dmp", args.pid));
                let _ = std::fs::create_dir_all(&args.crash_dir);
                write_minidump(host_proc, args.pid, tid, exc_ptrs_addr, &tmp_dmp);

                let bc_name = args.breadcrumbs_name.clone().unwrap_or_else(|| {
                    fablex_core::causal::win_shm::default_pid_mapping_name(args.pid)
                });
                let guarded = (bundle.attribution.mod_id != "unknown")
                    .then_some(bundle.attribution.mod_id.as_str());
                bundle.causal_json = fablex_core::causal::win_shm::build_causal_json_from_mapping(
                    host_proc,
                    &bc_name,
                    exc_code,
                    exc_addr,
                    tid,
                    guarded,
                    &bundle.load_order_json,
                    &bundle.environment_json,
                );
                if let Some(runtime_dir) = args.crash_dir.parent() {
                    bundle.flight_chunks =
                        fablex_core::flight_recorder::collect_flight_chunks(runtime_dir);
                    let logs_dir = runtime_dir.join("logs");
                    bundle.proxy_boot_txt =
                        std::fs::read_to_string(logs_dir.join("proxy_boot.txt")).ok();
                    bundle.last_boot_json =
                        std::fs::read_to_string(logs_dir.join("last_boot.json")).ok();
                }

                let dmp_bytes = std::fs::read(&tmp_dmp).unwrap_or_default();
                let _ = std::fs::remove_file(&tmp_dmp);
                let _ = pack_crash_report_zip(&args.crash_dir, &dmp_bytes, &bundle);
            }
            let _ = unsafe { SetEvent(done_ev) };
        }

        unsafe {
            let _ = CloseHandle(done_ev);
            let _ = CloseHandle(trig_ev);
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
            let _ = CloseHandle(shm_map);
            let _ = CloseHandle(host_proc);
        }
        0
    }

    fn write_minidump(
        host_proc: HANDLE,
        pid: u32,
        thread_id: u32,
        exc_ptrs_addr: u64,
        out_path: &Path,
    ) {
        let wide = to_wide_null(&out_path.to_string_lossy());
        let Ok(file_handle) = (unsafe {
            CreateFileW(
                PCWSTR::from_raw(wide.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }) else {
            return;
        };

        let mei = MINIDUMP_EXCEPTION_INFORMATION {
            ThreadId: thread_id,
            ExceptionPointers: exc_ptrs_addr as *mut EXCEPTION_POINTERS,
            ClientPointers: true.into(),
        };
        let exc_param =
            (exc_ptrs_addr != 0).then_some(&mei as *const MINIDUMP_EXCEPTION_INFORMATION);

        let _ = unsafe {
            MiniDumpWriteDump(
                host_proc,
                pid,
                file_handle,
                MiniDumpNormal,
                exc_param,
                None,
                None,
            )
        };
        let _ = unsafe { CloseHandle(file_handle) };
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        let mut wide: Vec<u16> = OsStr::new(s).encode_wide().collect();
        wide.push(0);
        wide
    }
}

fn main() {
    #[cfg(windows)]
    {
        // A session started on `[core] runtime = "sledgehammer"` has Sledgehammer's
        // shared-memory layout; its watcher is Sledgehammer's, under this file name,
        // with our F-54 / S-12 pre-pack hook attaching `causal.json`.
        if sledgehammer_session() {
            std::process::exit(sledgehammer_seh::crashwatch::watcher::run_with_hook(
                "fablex-crashwatch",
                |ctx| {
                    fablex_core::causal::win_shm::attach_causal_to_sledgehammer_bundle(ctx);
                },
            ));
        }
        std::process::exit(win_crashwatch::run());
    }
    #[cfg(not(windows))]
    {
        eprintln!("fablex-crashwatch is a Windows x64 out-of-process minidump watcher");
    }
}

/// Whether the host passed a Sledgehammer session's `--shm` name.
#[cfg(windows)]
fn sledgehammer_session() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    args.windows(2)
        .any(|w| w[0] == "--shm" && fablex_core::crashwatch_session::is_sledgehammer_shm(&w[1]))
}

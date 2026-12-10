//! Recon Mode logging foundation for inspecting modules, swapchain transitions, VFS opens, and signatures.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Event categories captured by [`ReconLogger`] into `FableExtMods/_runtime/logs/recon.log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconEvent {
    /// Milliseconds since Unix epoch when recorded.
    pub timestamp_ms: u64,
    /// Category (`module`, `streamline`, `dxgi`, `vfs`, `signature`).
    pub category: String,
    /// Detailed event description.
    pub detail: String,
}

/// Summary snapshot of observations gathered during a Recon Mode session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconReport {
    /// Whether Recon Mode was active when captured.
    pub recon_enabled: bool,
    /// Loaded process modules observed.
    pub modules: Vec<String>,
    /// True if NVIDIA Streamline (`sl.interposer.dll`) was detected in process memory.
    pub streamline_detected: bool,
    /// Observed swapchain formats / color space notes.
    pub dxgi_events: Vec<String>,
    /// Observed VFS open paths / redirects.
    pub vfs_events: Vec<String>,
    /// Observed signature scan outcomes.
    pub signature_hits: Vec<String>,
}

/// Thread-safe Recon Mode recorder flushing structured lines to `FableExtMods/_runtime/logs/recon.log`.
#[derive(Debug)]
pub struct ReconLogger {
    enabled: bool,
    log_path: Option<PathBuf>,
    report: Mutex<ReconReport>,
    events: Mutex<Vec<ReconEvent>>,
}

impl Default for ReconLogger {
    fn default() -> Self {
        Self::new(false, None)
    }
}

impl ReconLogger {
    /// Creates a new [`ReconLogger`] targeting `<mods_dir>/_runtime/logs/recon.log` when `mods_dir` is set.
    #[must_use]
    pub fn new(enabled: bool, mods_dir: Option<&Path>) -> Self {
        let log_path = mods_dir.map(|d| d.join("_runtime").join("logs").join("recon.log"));
        if enabled {
            if let Some(ref p) = log_path {
                if let Some(parent) = p.parent() {
                    let _ = fs::create_dir_all(parent);
                }
            }
        }
        Self {
            enabled,
            log_path,
            report: Mutex::new(ReconReport {
                recon_enabled: enabled,
                ..ReconReport::default()
            }),
            events: Mutex::new(Vec::new()),
        }
    }

    /// Returns `true` when Recon Mode logging is enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Returns the resolved `recon.log` path, if `mods_dir` was configured.
    #[must_use]
    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    /// Records a loaded module observation.
    pub fn record_module(&self, module_name: &str) {
        let is_sl = module_name
            .to_ascii_lowercase()
            .contains("sl.interposer.dll");
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            if !rep.modules.iter().any(|m| m == module_name) {
                rep.modules.push(module_name.to_string());
            }
            if is_sl {
                rep.streamline_detected = true;
            }
        }
        if is_sl {
            self.push_event("streamline", format!("detected {module_name}"));
        }
        self.push_event("module", module_name.to_string());
    }

    /// Records a DXGI swapchain creation, format resize, or color-space transition.
    pub fn record_dxgi(&self, detail: impl Into<String>) {
        let detail = detail.into();
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            rep.dxgi_events.push(detail.clone());
        }
        self.push_event("dxgi", detail);
    }

    /// Records a VFS file open or redirect event purely in memory (zero file I/O inside
    /// `CreateFileW` / DirectStorage hooks per USVFS hook safety rules).
    pub fn record_vfs(&self, detail: impl Into<String>) {
        let detail = detail.into();
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            if rep.vfs_events.len() < 512 {
                rep.vfs_events.push(detail.clone());
            }
        }
        let mut list = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if list.len() < 2048 {
            list.push(ReconEvent {
                timestamp_ms,
                category: "vfs".to_string(),
                detail,
            });
        }
    }

    /// Flushes buffered in-memory VFS recon observations to `recon.log` outside file hooks.
    pub fn flush_vfs_events(&self) {
        if !self.enabled {
            return;
        }
        let Some(ref p) = self.log_path else {
            return;
        };
        let snapshot: Vec<ReconEvent> = self
            .events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|e| e.category == "vfs")
            .cloned()
            .collect();
        if snapshot.is_empty() {
            return;
        }
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            for ev in snapshot {
                let _ = writeln!(f, "[{}] [{}] {}", ev.timestamp_ms, ev.category, ev.detail);
            }
        }
    }

    /// Records a signature scan attempt/result.
    pub fn record_signature(&self, detail: impl Into<String>) {
        let detail = detail.into();
        {
            let mut rep = self.report.lock().unwrap_or_else(|e| e.into_inner());
            rep.signature_hits.push(detail.clone());
        }
        self.push_event("signature", detail);
    }

    /// Returns a cloned snapshot of the current [`ReconReport`].
    #[must_use]
    pub fn snapshot_report(&self) -> ReconReport {
        self.report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns all captured [`ReconEvent`] items in chronological order.
    #[must_use]
    pub fn events(&self) -> Vec<ReconEvent> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn push_event(&self, category: &str, detail: String) {
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let ev = ReconEvent {
            timestamp_ms,
            category: category.to_string(),
            detail: detail.clone(),
        };
        {
            let mut list = self.events.lock().unwrap_or_else(|e| e.into_inner());
            if list.len() < 2048 {
                list.push(ev);
            }
        }
        if !self.enabled {
            return;
        }
        if let Some(ref p) = self.log_path {
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "[{timestamp_ms}] [{category}] {detail}");
            }
        }
    }
}

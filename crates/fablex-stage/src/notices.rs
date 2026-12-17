//! Core runtime notices queue (work order `F-43`).
//!
//! Used by the supervisor when a mod is suspended (`FX-W430`), resumed (`FX-I430`), or
//! quarantined, and reused by the `ShowToast` actuator (6.4). Every notice is logged
//! unconditionally and drawn by the DX12 overlay when the overlay is enabled.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fablex_bridge_api::{FableUiBridge, OverlayUiRegistry, UiDrawCallback, UiPanelHandle};
use serde::Serialize;
use tracing::{error, info, warn};

/// Maximum active notices drawn simultaneously on the overlay.
pub const MAX_ACTIVE_NOTICES: usize = 8;
/// Maximum historical notices kept in memory for inspection and tests.
pub const MAX_NOTICE_HISTORY: usize = 64;
/// Default display duration in frames (~6 seconds at 60 FPS).
pub const DEFAULT_NOTICE_TTL_FRAMES: u64 = 360;

/// Severity level of a [`CoreNotice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeSeverity {
    /// Informational notice (e.g. `FX-I430` resumed, toast).
    Info,
    /// Warning notice (e.g. `FX-W430` mod suspended).
    Warn,
    /// Error notice (e.g. mod quarantined).
    Error,
}

impl NoticeSeverity {
    /// Short lowercase label for logs and overlay text.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// One user-visible core runtime notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoreNotice {
    /// Monotonic notice ID within this session.
    pub id: u64,
    /// Diagnostic code (`FX-W430`, `FX-I430`, `FX-E401`, `FX-E402`, or `"TOAST"`).
    pub code: String,
    /// Owning mod ID, if this notice concerns a specific mod.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mod_id: Option<String>,
    /// Notice severity.
    pub severity: NoticeSeverity,
    /// Plain-language notice text shown to the player and logged.
    pub message: String,
    /// Frame number when the notice was created.
    pub frame: u64,
    /// Frame number after which the notice stops being drawn on the overlay.
    pub expires_at_frame: u64,
}

#[derive(Debug, Default)]
struct NoticeQueueInner {
    active: VecDeque<CoreNotice>,
    history: VecDeque<CoreNotice>,
}

/// Thread-safe bounded queue of core notices rendered by the overlay and always logged.
#[derive(Debug, Default)]
pub struct NoticeQueue {
    next_id: AtomicU64,
    current_frame: AtomicU64,
    inner: Mutex<NoticeQueueInner>,
}

impl NoticeQueue {
    /// Creates an empty [`NoticeQueue`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            current_frame: AtomicU64::new(0),
            inner: Mutex::new(NoticeQueueInner {
                active: VecDeque::new(),
                history: VecDeque::new(),
            }),
        }
    }

    /// Updates the current frame counter and prunes expired overlay notices.
    pub fn set_frame(&self, frame: u64) {
        self.current_frame.store(frame, Ordering::Release);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.active.retain(|n| frame <= n.expires_at_frame);
    }

    /// Returns the most recently reported frame number.
    #[must_use]
    pub fn current_frame(&self) -> u64 {
        self.current_frame.load(Ordering::Acquire)
    }

    /// Pushes a notice with [`DEFAULT_NOTICE_TTL_FRAMES`], logging it unconditionally.
    pub fn push(
        &self,
        code: impl Into<String>,
        mod_id: Option<String>,
        severity: NoticeSeverity,
        message: impl Into<String>,
        frame: u64,
    ) -> CoreNotice {
        self.push_with_ttl(
            code,
            mod_id,
            severity,
            message,
            frame,
            DEFAULT_NOTICE_TTL_FRAMES,
        )
    }

    /// Pushes a notice with an explicit frame TTL, logging it unconditionally.
    pub fn push_with_ttl(
        &self,
        code: impl Into<String>,
        mod_id: Option<String>,
        severity: NoticeSeverity,
        message: impl Into<String>,
        frame: u64,
        ttl_frames: u64,
    ) -> CoreNotice {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let notice = CoreNotice {
            id,
            code: code.into(),
            mod_id,
            severity,
            message: message.into(),
            frame,
            expires_at_frame: frame.saturating_add(ttl_frames.max(1)),
        };
        match notice.severity {
            NoticeSeverity::Info => {
                info!(
                    code = %notice.code,
                    mod_id = notice.mod_id.as_deref().unwrap_or("core"),
                    frame = notice.frame,
                    "{}",
                    notice.message
                );
            }
            NoticeSeverity::Warn => {
                warn!(
                    code = %notice.code,
                    mod_id = notice.mod_id.as_deref().unwrap_or("core"),
                    frame = notice.frame,
                    "{}",
                    notice.message
                );
            }
            NoticeSeverity::Error => {
                error!(
                    code = %notice.code,
                    mod_id = notice.mod_id.as_deref().unwrap_or("core"),
                    frame = notice.frame,
                    "{}",
                    notice.message
                );
            }
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        while guard.active.len() >= MAX_ACTIVE_NOTICES {
            guard.active.pop_front();
        }
        guard.active.push_back(notice.clone());
        while guard.history.len() >= MAX_NOTICE_HISTORY {
            guard.history.pop_front();
        }
        guard.history.push_back(notice.clone());
        notice
    }

    /// Returns all currently active notices at `frame`.
    #[must_use]
    pub fn visible_at(&self, frame: u64) -> Vec<CoreNotice> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.active.retain(|n| frame <= n.expires_at_frame);
        guard.active.iter().cloned().collect()
    }

    /// Returns all notices recorded in this session (up to [`MAX_NOTICE_HISTORY`]).
    #[must_use]
    pub fn history(&self) -> Vec<CoreNotice> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.history.iter().cloned().collect()
    }

    /// Clears all active and historical notices.
    pub fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.active.clear();
        guard.history.clear();
    }

    /// Registers a core overlay panel that draws active notices whenever the overlay is on.
    pub fn register_overlay_panel(
        queue: Arc<Self>,
        overlay: &OverlayUiRegistry,
    ) -> Result<UiPanelHandle, fablex_bridge_api::BridgeError> {
        let cb: UiDrawCallback = Arc::new(move |ctx| {
            let frame = queue.current_frame.load(Ordering::Acquire);
            for notice in queue.visible_at(frame) {
                ctx.commands.push(format!(
                    "[{}] {}: {}",
                    notice.severity.as_str().to_uppercase(),
                    notice.code,
                    notice.message
                ));
            }
        });
        overlay.register_panel("fablex.notices", "FableExt Notices", cb)
    }
}

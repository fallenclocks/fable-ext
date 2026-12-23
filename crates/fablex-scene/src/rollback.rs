//! Transactional boot rollback log (`TransactionLog`, `FX-E407`).
//!
//! Records staged VFS mounts, bridge callbacks, multiplexer registrations, cache
//! files, and custom VM teardowns during startup / `on_world_pre_init`, and reverts
//! them atomically in strict LIFO order upon failure.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use fablex_bridge_api::{CallbackHandle, EngineBridge, OverrideHandle};

use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::multiplexer::CallbackMultiplexer;

type UndoFn = Box<dyn FnOnce() -> Result<(), String> + Send + Sync>;

enum RollbackStep {
    UnmountBridgeOverride {
        bridge: Arc<dyn EngineBridge>,
        handle: OverrideHandle,
        label: String,
    },
    UnmountBridgeOverrides {
        bridge: Arc<dyn EngineBridge>,
        handles: Vec<OverrideHandle>,
        label: String,
    },
    UnregisterBridgeCallback {
        bridge: Arc<dyn EngineBridge>,
        handle: CallbackHandle,
    },
    DetachMultiplexerMod {
        multiplexer: Arc<CallbackMultiplexer>,
        mod_id: String,
    },
    DetachMultiplexerHandle {
        multiplexer: Arc<CallbackMultiplexer>,
        handle: CallbackHandle,
    },
    RemoveFile {
        path: PathBuf,
    },
    Custom {
        label: String,
        undo: UndoFn,
    },
}

impl RollbackStep {
    fn label(&self) -> String {
        match self {
            Self::UnmountBridgeOverride { handle, label, .. } => {
                format!("unmount override #{:?} ({label})", handle.raw())
            }
            Self::UnmountBridgeOverrides { handles, label, .. } => {
                format!("unmount {} overrides ({label})", handles.len())
            }
            Self::UnregisterBridgeCallback { handle, .. } => {
                format!("unregister bridge callback #{}", handle.raw())
            }
            Self::DetachMultiplexerMod { mod_id, .. } => {
                format!("detach multiplexer callbacks for '{mod_id}'")
            }
            Self::DetachMultiplexerHandle { handle, .. } => {
                format!("detach multiplexer handle #{}", handle.raw())
            }
            Self::RemoveFile { path } => format!("remove file '{}'", path.display()),
            Self::Custom { label, .. } => label.clone(),
        }
    }

    fn execute(self) -> Result<(), String> {
        match self {
            Self::UnmountBridgeOverride { bridge, handle, .. } => bridge
                .unmount_virtual_override(handle)
                .map_err(|e| e.to_string()),
            Self::UnmountBridgeOverrides {
                bridge, handles, ..
            } => bridge
                .unmount_virtual_overrides(&handles)
                .map_err(|e| e.to_string()),
            Self::UnregisterBridgeCallback { bridge, handle } => bridge
                .unregister_callback(handle)
                .map_err(|e| e.to_string()),
            Self::DetachMultiplexerMod {
                multiplexer,
                mod_id,
            } => {
                let _ = multiplexer.detach_mod(&mod_id);
                Ok(())
            }
            Self::DetachMultiplexerHandle {
                multiplexer,
                handle,
            } => {
                let _ = multiplexer.detach_handle(handle);
                Ok(())
            }
            Self::RemoveFile { path } => match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("failed removing '{}': {e}", path.display())),
            },
            Self::Custom { undo, .. } => undo(),
        }
    }
}

/// Result returned when [`TransactionLog::rollback`] executes (`FX-E407`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackReport {
    /// Labels of rollback steps executed in LIFO order.
    pub reverted_steps: Vec<String>,
    /// Any non-fatal cleanup errors encountered while unwinding steps.
    pub cleanup_errors: Vec<String>,
    /// Structured `FX-E407` diagnostic summarizing the rollback.
    pub diagnostic: Diagnostic,
}

/// LIFO undo journal reverting VFS mounts, callbacks, cache writes, and VM registrations
/// cleanly if preflight or `on_world_pre_init` fails (`FX-E407`).
#[derive(Default)]
pub struct TransactionLog {
    steps: Vec<RollbackStep>,
    committed: bool,
}

impl fmt::Debug for TransactionLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransactionLog")
            .field("pending_steps", &self.steps.len())
            .field("committed", &self.committed)
            .finish()
    }
}

impl TransactionLog {
    /// Creates an empty uncommitted [`TransactionLog`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            steps: Vec::new(),
            committed: false,
        }
    }

    /// Returns the number of recorded rollback actions currently queued.
    #[must_use]
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// Returns `true` when no rollback actions are queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Records a virtual asset override mounted on `bridge` for LIFO unmount.
    pub fn record_bridge_override(
        &mut self,
        bridge: Arc<dyn EngineBridge>,
        handle: OverrideHandle,
        label: impl Into<String>,
    ) {
        self.steps.push(RollbackStep::UnmountBridgeOverride {
            bridge,
            handle,
            label: label.into(),
        });
    }

    /// Records a batch of overrides mounted on `bridge` with one call, undone as one step
    /// (see [`EngineBridge::unmount_virtual_overrides`]).
    pub fn record_bridge_overrides(
        &mut self,
        bridge: Arc<dyn EngineBridge>,
        handles: Vec<OverrideHandle>,
        label: impl Into<String>,
    ) {
        if handles.is_empty() {
            return;
        }
        self.steps.push(RollbackStep::UnmountBridgeOverrides {
            bridge,
            handles,
            label: label.into(),
        });
    }

    /// Records a hook callback registered on `bridge` for LIFO unregister.
    pub fn record_bridge_callback(
        &mut self,
        bridge: Arc<dyn EngineBridge>,
        handle: CallbackHandle,
    ) {
        self.steps
            .push(RollbackStep::UnregisterBridgeCallback { bridge, handle });
    }

    /// Records all callbacks registered by `mod_id` on `multiplexer` for LIFO detach.
    pub fn record_multiplexer_mod(
        &mut self,
        multiplexer: Arc<CallbackMultiplexer>,
        mod_id: impl Into<String>,
    ) {
        self.steps.push(RollbackStep::DetachMultiplexerMod {
            multiplexer,
            mod_id: mod_id.into(),
        });
    }

    /// Records a single callback handle registered on `multiplexer` for LIFO detach.
    pub fn record_multiplexer_handle(
        &mut self,
        multiplexer: Arc<CallbackMultiplexer>,
        handle: CallbackHandle,
    ) {
        self.steps.push(RollbackStep::DetachMultiplexerHandle {
            multiplexer,
            handle,
        });
    }

    /// Records a materialized cache file (e.g., `_runtime/cache/*.bxml`) for removal on rollback.
    pub fn record_cache_file(&mut self, path: impl Into<PathBuf>) {
        self.steps
            .push(RollbackStep::RemoveFile { path: path.into() });
    }

    /// Records an arbitrary custom undo closure for LIFO rollback (e.g., dropping a Lua VM).
    pub fn record_custom<F>(&mut self, label: impl Into<String>, undo: F)
    where
        F: FnOnce() -> Result<(), String> + Send + Sync + 'static,
    {
        self.steps.push(RollbackStep::Custom {
            label: label.into(),
            undo: Box::new(undo),
        });
    }

    /// Marks the transaction committed and clears all pending rollback steps.
    pub fn commit(mut self) {
        self.committed = true;
        self.steps.clear();
    }

    /// Undoes all recorded steps in reverse order when nothing went wrong, such as when the game
    /// closes. Logs nothing unless a step fails.
    pub fn undo(mut self) {
        let (_, cleanup_errors) = self.drain_lifo();
        self.committed = true;
        if !cleanup_errors.is_empty() {
            tracing::warn!("cleanup did not finish: {}", cleanup_errors.join("; "));
        }
    }

    /// Executes all recorded steps in strict LIFO reverse order and emits `FX-E407`.
    #[must_use]
    pub fn rollback(
        mut self,
        reason: impl Into<String>,
        mods: impl IntoIterator<Item = String>,
    ) -> RollbackReport {
        let reason_str = reason.into();
        let (reverted_steps, cleanup_errors) = self.drain_lifo();
        self.committed = true;

        let mod_list: Vec<String> = mods.into_iter().collect();
        let step_count = reverted_steps.len();
        tracing::warn!(
            reason = %reason_str,
            step_count,
            cleanup_errors = cleanup_errors.len(),
            "FX-E407 transactional rollback executed"
        );
        let why = if cleanup_errors.is_empty() {
            format!(
                "Boot or pre-init transaction failed ({reason_str}); cleanly reverted {step_count} staged action(s) in LIFO order."
            )
        } else {
            format!(
                "Boot or pre-init transaction failed ({reason_str}); reverted {step_count} action(s) with {} cleanup error(s): {}",
                cleanup_errors.len(),
                cleanup_errors.join("; ")
            )
        };

        let diagnostic = Diagnostic::new(
            ErrorCode::FxE407,
            Severity::Error,
            format!("Transactional boot rollback executed ({step_count} step(s) reverted)"),
            mod_list,
            why,
            "Resolve the underlying failure reported before FX-E407 (check manifest, patches, or script errors) and relaunch.",
        );

        RollbackReport {
            reverted_steps,
            cleanup_errors,
            diagnostic,
        }
    }

    fn drain_lifo(&mut self) -> (Vec<String>, Vec<String>) {
        let mut reverted = Vec::with_capacity(self.steps.len());
        let mut errors = Vec::new();
        while let Some(step) = self.steps.pop() {
            let label = step.label();
            match step.execute() {
                Ok(()) => reverted.push(label),
                Err(err) => {
                    reverted.push(label.clone());
                    errors.push(format!("{label}: {err}"));
                }
            }
        }
        (reverted, errors)
    }
}

impl Drop for TransactionLog {
    fn drop(&mut self) {
        if !self.committed && !self.steps.is_empty() {
            let _ = self.drain_lifo();
        }
    }
}

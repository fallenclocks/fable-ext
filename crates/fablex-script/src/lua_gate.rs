//! Lets one thread at a time run mod Lua code.
//!
//! The game can call a hooked function from any of its threads, so a hook callback may arrive
//! while the frame thread runs `on_tick`. One gate for all mods, not one per mod: mods call each
//! other through events and interfaces, and two threads that each hold one mod while waiting for
//! the other's would never finish.
//!
//! Nobody waits here without a limit. A thread that holds the gate may be inside a game function
//! that itself waits for the thread at the gate, and then only giving up lets both go on.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{ReentrantMutex, ReentrantMutexGuard};

/// How long a hooked game function waits before it runs without the mod's callback.
pub(crate) const HOOK_WAIT: Duration = Duration::from_millis(2);

/// How long all hook calls of one frame wait together. After that they no longer wait at all, so
/// a mod that hooks a busy function cannot hold up the game's threads.
const HOOK_WAIT_PER_FRAME: Duration = Duration::from_millis(8);

/// How long a frame waits for its first mod before the mods run in the next frame instead.
pub(crate) const FRAME_WAIT: Duration = Duration::from_millis(5);

/// How long everything else waits, such as `on_save` or a console command.
pub(crate) const CALL_WAIT: Duration = Duration::from_millis(100);

/// The gate. A thread that is inside can enter again.
#[derive(Debug, Default)]
pub(crate) struct LuaGate {
    lock: ReentrantMutex<()>,
    /// A long wait ended without success, and nobody has got in since. Until then all waits are
    /// short, so that a frame with many callbacks waits long once and not for each of them.
    stuck: AtomicBool,
    /// Nanoseconds that hook calls have waited in this frame.
    hook_waited: AtomicU64,
}

impl LuaGate {
    /// Lets hook calls wait again.
    pub fn start_frame(&self) {
        self.hook_waited.store(0, Ordering::Relaxed);
    }

    /// Waits up to [`HOOK_WAIT`] to get in.
    pub fn enter_for_hook(&self) -> Option<LuaGateGuard<'_>> {
        if let Some(guard) = self.enter(Duration::ZERO) {
            return Some(guard);
        }
        let waited = Duration::from_nanos(self.hook_waited.load(Ordering::Relaxed));
        if waited >= HOOK_WAIT_PER_FRAME {
            return None;
        }
        let start = Instant::now();
        let guard = self.enter(HOOK_WAIT);
        self.hook_waited
            .fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        guard
    }

    /// Waits up to `limit` to get in.
    pub fn enter(&self, limit: Duration) -> Option<LuaGateGuard<'_>> {
        let limit = if self.stuck.load(Ordering::Relaxed) {
            limit.min(HOOK_WAIT)
        } else {
            limit
        };
        let guard = self.lock.try_lock_for(limit);
        if guard.is_some() {
            self.stuck.store(false, Ordering::Relaxed);
        } else if limit >= CALL_WAIT {
            self.stuck.store(true, Ordering::Relaxed);
        }
        guard.map(|guard| LuaGateGuard(Some(guard)))
    }
}

/// Keeps other threads out until it is dropped.
pub(crate) struct LuaGateGuard<'a>(Option<ReentrantMutexGuard<'a, ()>>);

impl Drop for LuaGateGuard<'_> {
    fn drop(&mut self) {
        if let Some(guard) = self.0.take() {
            // Hand over to a waiting thread. The frame thread leaves between two mods and is
            // back at once, so without this a waiting hook would rarely get its turn.
            ReentrantMutexGuard::unlock_fair(guard);
        }
    }
}

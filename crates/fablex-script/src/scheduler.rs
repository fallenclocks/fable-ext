//! Per-mod timers (`fablex.after`, `fablex.every`) and frame tasks (`fablex.task`).
//!
//! Each mod VM owns one [`ModScheduler`]. The host runs due timers and resumes due tasks
//! once per frame, inside the same per-frame instruction budget as the mod's `on_tick`,
//! so heavy work can be spread across frames instead of stalling one.
//!
//! Callbacks and coroutines live in the VM's callback registry; the scheduler only keeps
//! their tokens, so dropping a VM never leaves Lua values behind in Rust.

use std::collections::{BTreeMap, HashMap};

/// Most timers plus tasks one mod may have pending at once.
///
/// The Lua memory quota does not see this Rust-side bookkeeping, so it has its own cap.
/// Going over raises a Lua error from `fablex.after`, `fablex.every` or `fablex.task`.
pub const MAX_PENDING_PER_MOD: usize = 10_000;

/// What the frame runner should do with one due entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DueWork {
    /// Call the timer callback stored under `token`.
    Timer {
        /// Scheduler id (what `fablex.after` returned).
        id: u64,
        /// Callback registry token.
        token: u64,
    },
    /// Resume the coroutine stored under `token`.
    Task {
        /// Scheduler id (what `fablex.task` returned).
        id: u64,
        /// Registry token of the coroutine.
        token: u64,
    },
}

/// Session work belongs to the VM. World work also ends on a world transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lifetime {
    Session,
    World,
}

#[derive(Debug, Clone, Copy)]
struct Timer {
    lifetime: Lifetime,
    token: u64,
    /// `Some` for `fablex.every`; `0` means every frame.
    interval_us: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
struct Task {
    lifetime: Lifetime,
    token: u64,
    wake_us: u64,
}

/// Timers and tasks for one mod.
#[derive(Debug, Default)]
pub(crate) struct ModScheduler {
    next_id: u64,
    /// Ordered by `(due time, id)`, so the earliest timers pop first and ties keep
    /// creation order.
    timers: BTreeMap<(u64, u64), Timer>,
    timer_due: HashMap<u64, u64>,
    /// Ordered by id, so tasks resume in creation order.
    tasks: BTreeMap<u64, Task>,
    /// Task id the next frame starts with, so tasks after one that used up the frame get
    /// their turn. `0` starts with the oldest.
    first_task: u64,
}

impl ModScheduler {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Number of pending timers and tasks.
    pub fn pending(&self) -> usize {
        self.timers.len() + self.tasks.len()
    }

    /// Number of pending timers.
    pub fn timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Number of live tasks.
    pub fn task_count(&self) -> usize {
        self.tasks.len()
    }

    /// Fails when the mod already has [`MAX_PENDING_PER_MOD`] entries.
    pub fn check_room(&self) -> Result<(), String> {
        if self.pending() >= MAX_PENDING_PER_MOD {
            return Err(format!(
                "too many pending timers and tasks ({MAX_PENDING_PER_MOD}); cancel finished ones with fablex.cancel"
            ));
        }
        Ok(())
    }

    /// Adds a timer due at `due_us` and returns its id.
    pub fn add_timer(
        &mut self,
        token: u64,
        due_us: u64,
        interval_us: Option<u64>,
        lifetime: Lifetime,
    ) -> u64 {
        let id = self.next_id();
        self.timers.insert(
            (due_us, id),
            Timer {
                token,
                interval_us,
                lifetime,
            },
        );
        self.timer_due.insert(id, due_us);
        id
    }

    /// Adds a task that first runs on the next frame at or after `wake_us`.
    pub fn add_task(&mut self, token: u64, wake_us: u64, lifetime: Lifetime) -> u64 {
        let id = self.next_id();
        self.tasks.insert(
            id,
            Task {
                token,
                wake_us,
                lifetime,
            },
        );
        id
    }

    /// Return tokens for release after dropping the scheduler lock. Do not recycle IDs:
    /// the same Lua VM may retain cancel handles from earlier worlds.
    pub fn retire_world(&mut self) -> Vec<u64> {
        let mut retired = Vec::new();
        self.timers.retain(|&(_, id), timer| {
            if timer.lifetime == Lifetime::Session {
                return true;
            }
            self.timer_due.remove(&id);
            retired.push(timer.token);
            false
        });
        self.tasks.retain(|_, task| {
            if task.lifetime == Lifetime::Session {
                return true;
            }
            retired.push(task.token);
            false
        });
        retired
    }

    /// Drain both lifetimes when a VM is detached, including on quarantine.
    pub fn into_tokens(self) -> impl Iterator<Item = u64> {
        self.timers
            .into_values()
            .map(|t| t.token)
            .chain(self.tasks.into_values().map(|t| t.token))
    }

    /// Removes a timer or task, returning its registry token.
    pub fn cancel(&mut self, id: u64) -> Option<u64> {
        if let Some(due) = self.timer_due.remove(&id) {
            return self.timers.remove(&(due, id)).map(|t| t.token);
        }
        self.tasks.remove(&id).map(|t| t.token)
    }

    /// True when a timer or task is due at `now_us`.
    pub fn has_due(&self, now_us: u64) -> bool {
        self.timers
            .first_key_value()
            .is_some_and(|((due, _), _)| *due <= now_us)
            || self.tasks.values().any(|t| t.wake_us <= now_us)
    }

    /// Removes and returns the earliest timer due at `now_us`, if any.
    ///
    /// A repeating timer is rescheduled before it is returned (so its callback may cancel
    /// it) and never lands at or before `now_us` again, so calling this in a loop ends.
    /// A one-shot timer is removed; the caller releases its token after it runs. Taking
    /// timers one at a time means an aborted frame leaves the rest scheduled.
    pub fn pop_due_timer(&mut self, now_us: u64) -> Option<DueWork> {
        let entry = self.timers.first_entry()?;
        let (due, id) = *entry.key();
        if due > now_us {
            return None;
        }
        let timer = entry.remove();
        self.timer_due.remove(&id);
        if let Some(interval) = timer.interval_us.filter(|_| now_us < u64::MAX) {
            // Never fire more than once per frame: a timer that fell behind (long frame,
            // throttling) skips the missed beats instead of bursting.
            let next = due
                .saturating_add(interval.max(1))
                .max(now_us.saturating_add(1));
            self.timers.insert((next, id), timer);
            self.timer_due.insert(id, next);
        }
        Some(DueWork::Timer {
            id,
            token: timer.token,
        })
    }

    /// Tasks due at `now_us`, oldest first, starting at [`Self::start_tasks_at`].
    pub fn due_tasks(&self, now_us: u64) -> Vec<DueWork> {
        self.tasks
            .range(self.first_task..)
            .chain(self.tasks.range(..self.first_task))
            .filter(|(_, t)| t.wake_us <= now_us)
            .map(|(&id, t)| DueWork::Task { id, token: t.token })
            .collect()
    }

    /// Makes the next frame begin with task `id`, or the first one after it.
    pub fn start_tasks_at(&mut self, id: u64) {
        self.first_task = id;
    }

    /// True if `id` is a timer that is still scheduled (a repeating one).
    pub fn timer_pending(&self, id: u64) -> bool {
        self.timer_due.contains_key(&id)
    }

    /// Sets when a yielded task resumes next.
    pub fn set_task_wake(&mut self, id: u64, wake_us: u64) {
        if let Some(t) = self.tasks.get_mut(&id) {
            t.wake_us = wake_us;
        }
    }

    /// Removes a finished task, returning its token.
    pub fn finish_task(&mut self, id: u64) -> Option<u64> {
        self.tasks.remove(&id).map(|t| t.token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(s: &mut ModScheduler, now: u64) -> Vec<(u64, u64)> {
        std::iter::from_fn(|| s.pop_due_timer(now))
            .map(|w| match w {
                DueWork::Timer { id, token } | DueWork::Task { id, token } => (id, token),
            })
            .collect()
    }

    #[test]
    fn timers_fire_in_due_order_and_repeat_once_per_frame() {
        let mut s = ModScheduler::default();
        let late = s.add_timer(1, 300, None, Lifetime::Session);
        let early = s.add_timer(2, 100, None, Lifetime::Session);
        let every = s.add_timer(3, 0, Some(10), Lifetime::Session);
        assert_eq!(drain(&mut s, 150), vec![(every, 3), (early, 2)]);
        // The repeating timer fell behind by 14 beats but fires once, then resumes.
        assert!(s.timer_pending(every));
        assert!(!s.timer_pending(early));
        assert_eq!(drain(&mut s, 151), vec![(every, 3)]);
        assert_eq!(drain(&mut s, 400), vec![(every, 3), (late, 1)]);
    }

    #[test]
    fn cancel_and_tasks() {
        let mut s = ModScheduler::default();
        let t = s.add_timer(1, 5, None, Lifetime::Session);
        let task = s.add_task(2, 0, Lifetime::Session);
        assert!(s.has_due(0));
        assert_eq!(s.cancel(t), Some(1));
        assert_eq!(s.cancel(t), None);
        assert!(s.pop_due_timer(0).is_none());
        assert_eq!(s.due_tasks(0), vec![DueWork::Task { id: task, token: 2 }]);
        s.set_task_wake(task, 1_000);
        assert!(!s.has_due(999));
        assert!(s.has_due(1_000));
        assert_eq!(s.finish_task(task), Some(2));
        assert_eq!(s.pending(), 0);
    }

    #[test]
    fn pending_cap() {
        let mut s = ModScheduler::default();
        for i in 0..MAX_PENDING_PER_MOD as u64 {
            s.add_task(i, 0, Lifetime::World);
        }
        assert!(s.check_room().is_err());
        assert_eq!(s.retire_world().len(), MAX_PENDING_PER_MOD);
        assert!(s.check_room().is_ok());
    }

    #[test]
    fn retired_ids_are_not_reused_and_terminal_deadlines_do_not_spin() {
        let mut s = ModScheduler::default();
        let old = s.add_timer(1, 0, Some(0), Lifetime::World);
        assert_eq!(s.retire_world(), [1]);
        assert!(s.timer_due.is_empty());
        let current = s.add_timer(2, u64::MAX, Some(0), Lifetime::Session);
        assert_eq!(s.cancel(old), None);
        assert_eq!(drain(&mut s, u64::MAX), [(current, 2)]);
        assert_eq!(s.pending(), 0);
    }
}

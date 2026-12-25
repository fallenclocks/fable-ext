//! Feeds `fablex.pipeline` seams with values from the game, as the ID table's `pipelines`
//! block says ([`fablex_addrlib::values`]).
//!
//! A game function is hooked when the first mod wants its value, and not before: a player
//! without such a mod keeps the game's code as it is. The hook then stays for the session
//! and does nothing while no mod asks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};

use fablex_addrlib::{Addressing, ValueDecision, ValueFeed, ValueLaw, VALUE_FEED_OWNER};
use fablex_bridge_api::{HookContext, HookPoint, HookValue};
use fablex_script::ScriptHost;
use forzatech_bridge::ForzaTechBridge;

use crate::addressing::AddressingHost;

/// The feeds of the running build.
#[derive(Debug, Default)]
pub(crate) struct ValueFeeds {
    addressing: Weak<AddressingHost>,
    /// Feeds that no mod has asked for yet.
    waiting: Vec<Arc<ValueFeed>>,
}

impl ValueFeeds {
    /// Finds the functions the table names, keeps mods from hooking them directly, and tells
    /// `bridge` which seams work. Returns the log lines as well.
    pub fn prepare(
        bridge: &ForzaTechBridge,
        addressing: &Arc<AddressingHost>,
    ) -> (Self, Vec<String>) {
        let Some(table) = addressing.table().filter(|t| !t.pipelines.is_empty()) else {
            return (Self::default(), Vec::new());
        };
        if crate::addressing::game_hooks_blocked() {
            let line = "game values for fablex.pipeline are off: `[safety] block_game_hooks` is on";
            return (Self::default(), vec![line.to_owned()]);
        }
        let addr: Arc<dyn Addressing> = Arc::clone(addressing) as _;
        let (feeds, off) = ValueFeed::all(&addr, table.pipelines.clone(), &table.gameplay);
        let mut seams: BTreeMap<&'static str, BTreeSet<&str>> = BTreeMap::new();
        let mut lines = Vec::new();
        for feed in &feeds {
            addressing.reserve_seam_target(feed.target(), feed.seam());
            seams
                .entry(feed.seam())
                .or_default()
                .extend(feed.context_keys());
            if feed.ignores_refusals() {
                lines.push(format!(
                    "a mod that refuses a value of {} changes nothing when it comes from '{}': the ID table has no \"veto\" for it",
                    feed.seam(),
                    feed.function()
                ));
            }
        }
        lines.extend(seams.iter().map(|(seam, keys)| {
            let known = if keys.is_empty() {
                "nothing else about it".to_owned()
            } else {
                keys.iter().copied().collect::<Vec<_>>().join(", ")
            };
            format!("mods can change {seam} on this build, and know: {known}")
        }));
        lines.extend(
            off.iter()
                .map(|(recipe, why)| format!("value recipe '{recipe}' is off: {why}")),
        );
        bridge.install_fed_seams(seams.keys().copied().collect());
        let this = Self {
            addressing: Arc::downgrade(addressing),
            waiting: feeds,
        };
        (this, lines)
    }

    /// Hooks the functions whose value somebody has come to want since the last call. Costs
    /// next to nothing when there is no such function. Returns log lines with their level.
    pub fn sync(&mut self, host: &Arc<ScriptHost>) -> Vec<(&'static str, String)> {
        let mut lines = Vec::new();
        if self.waiting.is_empty() {
            return lines;
        }
        let Some(addressing) = self.addressing.upgrade() else {
            return lines;
        };
        self.waiting.retain(|feed| {
            if !host.pipelines().is_wanted(feed.seam()) {
                return true;
            }
            let law: Arc<dyn ValueLaw> = Arc::new(ModLaw(Arc::downgrade(host)));
            let hooked = addressing.hook_scripted(
                VALUE_FEED_OWNER,
                feed.target(),
                0,
                feed.prototype().clone(),
                feed.hook(law),
            );
            lines.push(match hooked {
                Ok(_) => (
                    "info",
                    format!("{} now comes from '{}'", feed.seam(), feed.function()),
                ),
                // Once: what stands in the way now does so for the whole session.
                Err(why) => (
                    "warn",
                    format!(
                        "mods cannot change {} from '{}': {why}",
                        feed.seam(),
                        feed.function()
                    ),
                ),
            });
            false
        });
        lines
    }
}

/// Asks the mods of one script host. Weak: a hook outlives the mods it was made for.
struct ModLaw(Weak<ScriptHost>);

impl ValueLaw for ModLaw {
    fn listens(&self, seam: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|host| host.pipelines().is_wanted(seam))
    }

    fn decide(&self, seam: &str, base: f64, context: BTreeMap<String, HookValue>) -> ValueDecision {
        let Some(host) = self.0.upgrade() else {
            return ValueDecision::Skip;
        };
        match evaluate(&host, seam, base, context) {
            Some(outcome) if outcome.vetoed.is_some() => ValueDecision::Refuse,
            Some(outcome) if !outcome.reentrant => ValueDecision::Use(outcome.value),
            _ => ValueDecision::Skip,
        }
    }
}

/// Runs the mods' handlers of `seam`, as for a value the game works out.
pub(crate) fn evaluate(
    host: &ScriptHost,
    seam: &str,
    base: f64,
    data: BTreeMap<String, HookValue>,
) -> Option<fablex_scene::PipelineOutcome> {
    let mut ctx = HookContext::new(match seam {
        "economy.price" => HookPoint::PriceCalc,
        "economy.property_income" => HookPoint::PropertyRent,
        "economy.job_reward" => HookPoint::JobReward,
        _ => HookPoint::CombatDamage,
    });
    ctx.data = data;
    host.evaluate_game_value(seam, base, &ctx)
}

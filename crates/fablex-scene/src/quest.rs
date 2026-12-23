//! Static-verified, co-save-backed quest state machines (`quests/*.json`, `fablex.quest-graph/1`).
//!
//! Modders author branching quests attached to base-game quest stages, objectives, or dialogue
//! lines without shipping Lua or C++. Every state transition and [`ActuatorKind`] call is verified
//! statically at `fablex check` time (including reachability, terminal-state invariants, argument
//! bounds, and co-save flag namespace isolation), and quest state lives exclusively in the owning
//! mod's `<save_slot>.fablex` co-save namespace (Rule 9 save isolation).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use fablex_bridge_api::{
    validate_actuator_request, ActuatorBridge, ActuatorKind, ActuatorOutcome, ActuatorStatus,
    PersistenceClass,
};
use fablex_sdk::{CoSaveError, CoSaveStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::check::collect_files_sorted;
use crate::diagnostics::{Diagnostic, ErrorCode, Severity};
use crate::solver::ResolvedMod;
use crate::spatial::split_spatial_namespaced_id;

/// Subfolder inside a mod directory scanned for quest graphs (`<mod_id>/quests/*.json`).
pub const QUESTS_DIR: &str = "quests";

/// Locked format identifier for v1 quest graphs.
pub const QUEST_GRAPH_SCHEMA: &str = "fablex.quest-graph/1";

/// Maximum attachments per quest graph (`schemas/quest_graph.schema.json`).
pub const MAX_QUEST_ATTACHMENTS: usize = 64;

/// Maximum states per quest graph (`schemas/quest_graph.schema.json`).
pub const MAX_QUEST_STATES: usize = 256;

/// Maximum actuator effects or transitions per state (`schemas/quest_graph.schema.json`).
pub const MAX_STATE_ITEMS: usize = 32;

/// Hook point category on a base-game or dependency quest (`attach[].on`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestAttachmentKind {
    /// Fires when `quest` enters stage `point`.
    StageEntered,
    /// Fires when objective `point` in `quest` completes.
    ObjectiveDone,
    /// Fires when dialogue line `point` in `quest` is selected.
    LineChosen,
}

impl QuestAttachmentKind {
    /// Canonical snake_case identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StageEntered => "stage_entered",
            Self::ObjectiveDone => "objective_done",
            Self::LineChosen => "line_chosen",
        }
    }
}

/// Thin hook attachment binding a quest/dialogue point to a graph event (`attach[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestAttachment {
    /// Base-game (`fable:<quest>`) or dependency (`<dep_mod>:<quest>`) quest ID.
    pub quest: String,
    /// Hook point kind (`stage_entered`, `objective_done`, or `line_chosen`).
    pub on: QuestAttachmentKind,
    /// Stage, objective, or dialogue line identifier (`1..=128` chars).
    pub point: String,
    /// Graph event emitted when this attachment triggers (`^[a-z][a-z0-9_.-]{0,63}$`).
    pub event: String,
}

/// Declarative actuator invocation inside `on_enter` or `transitions[].effects`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestActuatorCall {
    /// PascalCase actuator name (`AdjustGold`, `SpawnItem`, `SetWorldFlag`, `ShowToast`, ...).
    pub actuator: String,
    /// Typed JSON argument object passed to the actuator door.
    pub args: Value,
}

impl QuestActuatorCall {
    /// Resolves `self.actuator` to a typed [`ActuatorKind`] (requiring canonical PascalCase).
    #[must_use]
    pub fn parsed_kind(&self) -> Option<ActuatorKind> {
        let first = self.actuator.as_bytes().first().copied()?;
        if !first.is_ascii_uppercase() {
            return None;
        }
        ActuatorKind::parse(&self.actuator)
    }

    /// Normalizes documented convenience aliases (e.g. `ShowToast` `args.text` -> `args.message`)
    /// before passing arguments to [`validate_actuator_request`] or [`ActuatorBridge`].
    #[must_use]
    pub fn normalized_args(&self) -> Value {
        if self.parsed_kind() == Some(ActuatorKind::ShowToast) {
            if let Some(obj) = self.args.as_object() {
                if !obj.contains_key("message") {
                    if let Some(text) = obj.get("text") {
                        let mut cloned = obj.clone();
                        cloned.remove("text");
                        cloned.insert("message".to_owned(), text.clone());
                        return Value::Object(cloned);
                    }
                }
            }
        }
        self.args.clone()
    }
}

/// Directed edge between two quest states triggered by `event`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestTransition {
    /// Graph event name (`^[a-z][a-z0-9_.-]{0,63}$`).
    pub event: String,
    /// Target state name (`^[a-z][a-z0-9_]{0,63}$`).
    pub to: String,
    /// Ordered actuator calls executed along this transition before `to.on_enter`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<QuestActuatorCall>,
}

/// State definition inside `states`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestStateSpec {
    /// Actuator effects executed whenever this state is entered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_enter: Vec<QuestActuatorCall>,
    /// Outgoing event transitions from this state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<QuestTransition>,
    /// When `true`, marks the quest complete upon entering this state (no outgoing transitions allowed).
    #[serde(default)]
    pub terminal: bool,
}

/// Deserialized `quests/*.json` document (`fablex.quest-graph/1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestGraphDocument {
    /// Optional JSON Schema URL (`$schema`).
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema_url: Option<String>,
    /// Format identifier (`"fablex.quest-graph/1"`).
    pub schema: String,
    /// Unique quest graph ID (`<mod_id>:<name>`).
    pub id: String,
    /// Starting state name when the graph first activates.
    pub initial_state: String,
    /// Thin hook points that enter or advance this graph (`1..=64`).
    pub attach: Vec<QuestAttachment>,
    /// Graph state machine table (`1..=256`).
    pub states: BTreeMap<String, QuestStateSpec>,
}

impl QuestGraphDocument {
    /// Reads, parses, and statically validates a `quests/*.json` file for `mod_id`.
    #[allow(clippy::result_large_err)]
    pub fn from_file(path: &Path, mod_id: &str) -> Result<(Self, Vec<Diagnostic>), Diagnostic> {
        let loc = path.display().to_string();
        let raw = std::fs::read_to_string(path).map_err(|err| {
            Diagnostic::new(
                ErrorCode::FxE240,
                Severity::Error,
                format!("Failed to read quest graph '{}'", path.display()),
                vec![mod_id.to_owned()],
                format!("I/O error reading quest graph file: {err}"),
                "Ensure quests/*.json files exist and contain valid UTF-8 JSON.",
            )
            .with_location(loc.clone())
        })?;
        Self::from_json_str(&raw, mod_id, Some(&loc))
    }

    /// Parses and statically validates a quest graph JSON string for `mod_id`.
    #[allow(clippy::result_large_err)]
    pub fn from_json_str(
        raw: &str,
        mod_id: &str,
        location: Option<&str>,
    ) -> Result<(Self, Vec<Diagnostic>), Diagnostic> {
        let value: Value = serde_json::from_str(raw).map_err(|err| {
            let mut diag = Diagnostic::new(
                ErrorCode::FxE240,
                Severity::Error,
                "Malformed JSON in quest graph file",
                vec![mod_id.to_owned()],
                format!("Quest graph file is not valid JSON: {err}"),
                "Fix the JSON syntax error in the quests/*.json file.",
            );
            if let Some(loc) = location {
                diag = diag.with_location(loc);
            }
            diag
        })?;
        Self::from_json_value(value, mod_id, location)
    }

    /// Parses and validates a [`serde_json::Value`] against `schemas/quest_graph.schema.json`
    /// plus static state-machine and actuator safety invariants.
    #[allow(clippy::result_large_err)]
    pub fn from_json_value(
        value: Value,
        mod_id: &str,
        location: Option<&str>,
    ) -> Result<(Self, Vec<Diagnostic>), Diagnostic> {
        let doc: Self = serde_json::from_value(value).map_err(|err| {
            let mut diag = Diagnostic::new(
                ErrorCode::FxE240,
                Severity::Error,
                "Quest graph failed schema validation",
                vec![mod_id.to_owned()],
                format!("quests/*.json violated quest_graph.schema.json: {err}"),
                "Match schemas/quest_graph.schema.json (`schema = \"fablex.quest-graph/1\"`, `id`, `initial_state`, `attach`, `states`).",
            );
            if let Some(loc) = location {
                diag = diag.with_location(loc);
            }
            diag
        })?;

        let warnings = doc.validate(mod_id, location)?;
        Ok((doc, warnings))
    }

    /// Validates schema bounds, FSM graph integrity, reachability, and every actuator call.
    /// Returns advisory warnings (`FX-W243`) for unreachable states or unhandled attachment events.
    #[allow(clippy::result_large_err)]
    pub fn validate(
        &self,
        mod_id: &str,
        location: Option<&str>,
    ) -> Result<Vec<Diagnostic>, Diagnostic> {
        let err_diag = |why: String, fix: &str| -> Diagnostic {
            let mut d = Diagnostic::new(
                ErrorCode::FxE240,
                Severity::Error,
                format!("Invalid quest graph '{}'", self.id),
                vec![mod_id.to_owned()],
                why,
                fix,
            );
            if let Some(loc) = location {
                d = d.with_location(loc);
            }
            d
        };

        if self.schema != QUEST_GRAPH_SCHEMA {
            return Err(err_diag(
                format!(
                    "unsupported quest graph schema '{}' (expected '{QUEST_GRAPH_SCHEMA}')",
                    self.schema
                ),
                "Set `\"schema\": \"fablex.quest-graph/1\"`.",
            ));
        }

        let (ns, _) = split_spatial_namespaced_id(&self.id).map_err(|e| {
            err_diag(
                format!("invalid quest graph id '{}': {e}", self.id),
                "Name the quest graph `<mod_id>:<quest_name>`.",
            )
        })?;
        if ns != mod_id {
            return Err(err_diag(
                format!(
                    "quest graph id '{}' must start with owning mod namespace '{mod_id}:'",
                    self.id
                ),
                "Prefix the quest graph `id` with this mod's `mod_id`.",
            ));
        }

        if !is_valid_state_name(&self.initial_state) {
            return Err(err_diag(
                format!(
                    "invalid initial_state '{}' (must match ^[a-z][a-z0-9_]{{0,63}}$)",
                    self.initial_state
                ),
                "Use a lowercase snake_case state name starting with a letter.",
            ));
        }

        if self.attach.is_empty() || self.attach.len() > MAX_QUEST_ATTACHMENTS {
            return Err(err_diag(
                format!(
                    "attach count {} must be in 1..={MAX_QUEST_ATTACHMENTS}",
                    self.attach.len()
                ),
                "Declare at least one quest attachment in `attach`.",
            ));
        }

        for (idx, att) in self.attach.iter().enumerate() {
            split_spatial_namespaced_id(&att.quest).map_err(|e| {
                err_diag(
                    format!("attach[{idx}].quest: {e}"),
                    "Target `fable:<quest_id>` or `<dependency_mod>:<quest_id>`.",
                )
            })?;
            let point_len = att.point.chars().count();
            if point_len == 0 || point_len > 128 {
                return Err(err_diag(
                    format!("attach[{idx}].point length {point_len} must be in 1..=128"),
                    "Provide the non-empty stage, objective, or dialogue line ID.",
                ));
            }
            if !is_valid_event_name(&att.event) {
                return Err(err_diag(
                    format!(
                        "attach[{idx}].event '{}' must match ^[a-z][a-z0-9_.-]{{0,63}}$",
                        att.event
                    ),
                    "Use a lowercase ASCII event identifier starting with a letter.",
                ));
            }
        }

        if self.states.is_empty() || self.states.len() > MAX_QUEST_STATES {
            return Err(err_diag(
                format!(
                    "states count {} must be in 1..={MAX_QUEST_STATES}",
                    self.states.len()
                ),
                "Define between 1 and 256 states in `states`.",
            ));
        }

        if !self.states.contains_key(&self.initial_state) {
            return Err(err_diag(
                format!(
                    "initial_state '{}' does not exist in `states`",
                    self.initial_state
                ),
                "Add the `initial_state` key to `states` or fix the state name typo.",
            ));
        }

        let mut handled_events: BTreeSet<&str> = BTreeSet::new();
        for (state_name, spec) in &self.states {
            if !is_valid_state_name(state_name) {
                return Err(err_diag(
                    format!("state name '{state_name}' must match ^[a-z][a-z0-9_]{{0,63}}$"),
                    "Rename the state to lowercase snake_case starting with a letter.",
                ));
            }
            if spec.on_enter.len() > MAX_STATE_ITEMS {
                return Err(err_diag(
                    format!(
                        "state '{state_name}' on_enter lists {} calls (maximum {MAX_STATE_ITEMS})",
                        spec.on_enter.len()
                    ),
                    "Keep `on_enter` effects to at most 32 actuator calls per state.",
                ));
            }
            if spec.transitions.len() > MAX_STATE_ITEMS {
                return Err(err_diag(
                    format!(
                        "state '{state_name}' transitions lists {} edges (maximum {MAX_STATE_ITEMS})",
                        spec.transitions.len()
                    ),
                    "Keep `transitions` to at most 32 outgoing edges per state.",
                ));
            }
            if spec.terminal && !spec.transitions.is_empty() {
                return Err(err_diag(
                    format!("terminal state '{state_name}' cannot declare outgoing transitions"),
                    "Remove `transitions` from terminal states or set `\"terminal\": false`.",
                ));
            }

            for (c_idx, call) in spec.on_enter.iter().enumerate() {
                validate_quest_actuator_call(
                    mod_id,
                    call,
                    &format!("states.{state_name}.on_enter[{c_idx}]"),
                )
                .map_err(|why| {
                    err_diag(
                        why,
                        "Use a supported actuator (`AdjustGold`, `SpawnItem`, `ModifyStat`, `SetNpcAttitude`, `ShowToast`, `PlayStockEmote`, `SetWorldFlag`, `RegisterInteractPrompt`) with valid arguments.",
                    )
                })?;
            }

            let mut seen_events = BTreeSet::new();
            for (t_idx, tr) in spec.transitions.iter().enumerate() {
                if !is_valid_event_name(&tr.event) {
                    return Err(err_diag(
                        format!(
                            "states.{state_name}.transitions[{t_idx}].event '{}' must match ^[a-z][a-z0-9_.-]{{0,63}}$",
                            tr.event
                        ),
                        "Use a lowercase event name starting with `a-z`.",
                    ));
                }
                if !seen_events.insert(tr.event.as_str()) {
                    return Err(err_diag(
                        format!(
                            "state '{state_name}' defines duplicate transition for event '{}'",
                            tr.event
                        ),
                        "Keep transition event names unique within each state so the state machine is deterministic.",
                    ));
                }
                if !self.states.contains_key(&tr.to) {
                    return Err(err_diag(
                        format!(
                            "states.{state_name}.transitions[{t_idx}] targets unknown state '{}'",
                            tr.to
                        ),
                        "Ensure every transition `to` names a state defined in `states`.",
                    ));
                }
                if tr.effects.len() > MAX_STATE_ITEMS {
                    return Err(err_diag(
                        format!(
                            "states.{state_name}.transitions[{t_idx}].effects lists {} calls (maximum {MAX_STATE_ITEMS})",
                            tr.effects.len()
                        ),
                        "Keep transition `effects` to at most 32 actuator calls.",
                    ));
                }
                handled_events.insert(tr.event.as_str());
                for (e_idx, call) in tr.effects.iter().enumerate() {
                    validate_quest_actuator_call(
                        mod_id,
                        call,
                        &format!("states.{state_name}.transitions[{t_idx}].effects[{e_idx}]"),
                    )
                    .map_err(|why| {
                        err_diag(
                            why,
                            "Fix the actuator name, argument types, or flag namespace (`<mod_id>:<flag>` or `fable:<flag>`).",
                        )
                    })?;
                }
            }
        }

        // Reachability analysis from `initial_state`.
        let mut reachable: BTreeSet<&str> = BTreeSet::new();
        let mut queue: VecDeque<&str> = VecDeque::new();
        reachable.insert(self.initial_state.as_str());
        queue.push_back(self.initial_state.as_str());
        while let Some(cur) = queue.pop_front() {
            if let Some(spec) = self.states.get(cur) {
                for tr in &spec.transitions {
                    if reachable.insert(tr.to.as_str()) {
                        queue.push_back(tr.to.as_str());
                    }
                }
            }
        }

        let mut warnings = Vec::new();
        let unreachable: Vec<&str> = self
            .states
            .keys()
            .map(String::as_str)
            .filter(|s| !reachable.contains(s))
            .collect();
        if !unreachable.is_empty() {
            let mut d = Diagnostic::new(
                ErrorCode::FxW243,
                Severity::Warning,
                format!(
                    "Quest graph '{}' has unreachable state(s): {}",
                    self.id,
                    unreachable.join(", ")
                ),
                vec![mod_id.to_owned()],
                format!(
                    "State(s) [{}] cannot be reached from initial_state '{}'.",
                    unreachable.join(", "),
                    self.initial_state
                ),
                "Add a transition leading to those states or remove dead states.",
            );
            if let Some(loc) = location {
                d = d.with_location(loc);
            }
            warnings.push(d);
        }

        if self.states.len() > 1 {
            for att in &self.attach {
                if !handled_events.contains(att.event.as_str()) {
                    let mut d = Diagnostic::new(
                        ErrorCode::FxW243,
                        Severity::Warning,
                        format!(
                            "Quest graph '{}' attachment event '{}' has no matching transition",
                            self.id, att.event
                        ),
                        vec![mod_id.to_owned()],
                        format!(
                            "Attachment on '{}' ({}:{}) emits event '{}', which no state transition listens for.",
                            att.quest,
                            att.on.as_str(),
                            att.point,
                            att.event
                        ),
                        "Add a transition matching that `event` or fix the event name.",
                    );
                    if let Some(loc) = location {
                        d = d.with_location(loc);
                    }
                    warnings.push(d);
                }
            }
        }

        Ok(warnings)
    }

    /// Co-save key slug used to store this quest's active state inside `<mod_id>`'s namespace.
    #[must_use]
    pub fn state_cosave_slug(&self) -> String {
        format!("quest.{}.state", sanitize_quest_slug(&self.id))
    }

    /// Co-save key slug used to store whether this quest reached a terminal state.
    #[must_use]
    pub fn completed_cosave_slug(&self) -> String {
        format!("quest.{}.completed", sanitize_quest_slug(&self.id))
    }
}

/// Maximum length of the sanitized part of a quest co-save slug.
const MAX_QUEST_SLUG_BYTES: usize = 96;

/// Maps a quest graph ID (`<mod_id>:<name>`) to a co-save slug segment.
///
/// Names that are already valid slug characters and at most [`MAX_QUEST_SLUG_BYTES`] long map
/// to themselves. Any other name (one containing `/` or another character a slug cannot hold,
/// or one that is too long) gets a readable prefix plus a hash of the full name, so two
/// different names such as `act1/intro` and `act1_intro` can never share one co-save key.
fn sanitize_quest_slug(graph_id: &str) -> String {
    use sha2::{Digest, Sha256};

    let local = graph_id
        .split_once(':')
        .map_or(graph_id, |(_, short)| short);
    let is_slug_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    if !local.is_empty() && local.len() <= MAX_QUEST_SLUG_BYTES && local.chars().all(is_slug_char) {
        return local.to_owned();
    }
    let readable: String = local
        .chars()
        .map(|c| if is_slug_char(c) { c } else { '_' })
        .take(MAX_QUEST_SLUG_BYTES - 18)
        .collect();
    let digest = Sha256::digest(local.as_bytes());
    let mut hash = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hash, "{b:02x}");
    }
    format!("{readable}-h{hash}")
}

fn validate_quest_actuator_call(
    mod_id: &str,
    call: &QuestActuatorCall,
    context: &str,
) -> Result<PersistenceClass, String> {
    if !call.args.is_object() {
        return Err(format!("{context}: actuator `args` must be a JSON object"));
    }
    let Some(kind) = call.parsed_kind() else {
        return Err(format!(
            "{context}: unknown actuator '{}' (expected PascalCase name like `AdjustGold`, `SpawnItem`, `SetWorldFlag`, `ShowToast`)",
            call.actuator
        ));
    };
    let norm = call.normalized_args();
    validate_actuator_request(mod_id, kind, &norm).map_err(|(reason, detail)| {
        format!(
            "{context} ({} {}): {detail}",
            call.actuator,
            reason.as_str()
        )
    })
}

fn is_valid_state_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

fn is_valid_event_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'-')
        })
}

/// Registered quest graph together with its owning mod ID and file path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisteredQuestGraph {
    /// Owning mod ID.
    pub owner_mod: String,
    /// Validated quest graph specification.
    pub graph: QuestGraphDocument,
    /// Optional source file path for diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_location: Option<String>,
}

/// Registry of all validated [`QuestGraphDocument`]s across active mods in load order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestGraphRegistry {
    graphs: BTreeMap<String, RegisteredQuestGraph>,
    ordered_ids: Vec<String>,
}

impl QuestGraphRegistry {
    /// Looks up a registered quest graph by `<mod_id>:<name>`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&RegisteredQuestGraph> {
        self.graphs.get(id)
    }

    /// Iterates registered quest graphs in deterministic load order.
    pub fn iter(&self) -> impl Iterator<Item = &RegisteredQuestGraph> {
        self.ordered_ids.iter().filter_map(|id| self.graphs.get(id))
    }

    /// Number of registered quest graphs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.graphs.len()
    }

    /// Returns `true` when no quest graphs are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.graphs.is_empty()
    }
}

/// Result of scanning and validating `quests/*.json` across resolved mods.
#[derive(Debug, Clone)]
pub struct CollectedQuestGraphs {
    /// Validated quest graph registry.
    pub registry: QuestGraphRegistry,
    /// Schema, duplicate-ID, reachability, actuator, or dependency diagnostics.
    pub diagnostics: Vec<Diagnostic>,
}

/// Scans `<mod_dir>/quests/*.json` across `ordered_mods` in load order and statically verifies
/// every graph, transition, cross-mod reference, and actuator call.
#[must_use]
pub fn collect_quest_graphs(ordered_mods: &[ResolvedMod]) -> CollectedQuestGraphs {
    collect_quest_graphs_inner(ordered_mods, false)
}

/// Validates one mod's `quests/*.json` on its own (`fablex pack`), without its dependencies
/// installed: references to a declared dependency's quests and items are assumed to resolve,
/// since only a full mods folder (`fablex check`) can verify them.
#[must_use]
pub fn collect_quest_graphs_for_package(resolved: &ResolvedMod) -> CollectedQuestGraphs {
    collect_quest_graphs_inner(std::slice::from_ref(resolved), true)
}

fn collect_quest_graphs_inner(
    ordered_mods: &[ResolvedMod],
    standalone: bool,
) -> CollectedQuestGraphs {
    let mut registry = QuestGraphRegistry::default();
    let mut diagnostics = Vec::new();
    let mut loaded_ids: BTreeSet<&str> = ordered_mods.iter().map(|m| m.mod_id.as_str()).collect();
    if standalone {
        for m in ordered_mods {
            loaded_ids.extend(
                m.manifest
                    .dependencies
                    .keys()
                    .chain(m.manifest.optional_dependencies.keys())
                    .map(String::as_str),
            );
        }
    }

    for resolved in ordered_mods {
        let Some(ref mod_dir) = resolved.mod_dir else {
            continue;
        };
        let quests_dir = mod_dir.join(QUESTS_DIR);
        if !quests_dir.is_dir() {
            continue;
        }
        let declared_deps: BTreeSet<String> = resolved
            .manifest
            .dependencies
            .keys()
            .chain(resolved.manifest.optional_dependencies.keys())
            .cloned()
            .collect();

        for file in collect_files_sorted(&quests_dir) {
            if file.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let loc = file.display().to_string();
            let (doc, warnings) = match QuestGraphDocument::from_file(&file, &resolved.mod_id) {
                Ok(pair) => pair,
                Err(diag) => {
                    diagnostics.push(diag);
                    continue;
                }
            };

            if let Some(existing) = registry.graphs.values().find(|g| {
                g.owner_mod == resolved.mod_id
                    && g.graph.id != doc.id
                    && g.graph.state_cosave_slug() == doc.state_cosave_slug()
            }) {
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE241,
                        Severity::Error,
                        format!(
                            "Quest graph ID '{}' shares a co-save key with '{}'",
                            doc.id, existing.graph.id
                        ),
                        vec![resolved.mod_id.clone()],
                        format!(
                            "Both quest graphs would store their state under '{}' in mod '{}', so one would overwrite the other.",
                            doc.state_cosave_slug(),
                            resolved.mod_id
                        ),
                        "Rename one of the quest graphs.",
                    )
                    .with_location(loc),
                );
                continue;
            }
            if let Some(existing) = registry.graphs.get(&doc.id) {
                diagnostics.push(
                    Diagnostic::new(
                        ErrorCode::FxE241,
                        Severity::Error,
                        format!("Duplicate quest graph ID '{}'", doc.id),
                        vec![resolved.mod_id.clone()],
                        format!(
                            "Quest graph '{}' was already registered by '{}'.",
                            doc.id, existing.owner_mod
                        ),
                        "Give each quest graph a unique `<mod_id>:<name>` identifier.",
                    )
                    .with_location(loc),
                );
                continue;
            }

            // Verify cross-mod dependencies on attached quests and spawned mod items.
            let mut dep_failed = false;
            for att in &doc.attach {
                if let Ok((q_ns, _)) = split_spatial_namespaced_id(&att.quest) {
                    if q_ns != "fable"
                        && q_ns != resolved.mod_id
                        && (!declared_deps.contains(q_ns) || !loaded_ids.contains(q_ns))
                    {
                        diagnostics.push(
                            Diagnostic::new(
                                ErrorCode::FxE242,
                                Severity::Error,
                                format!(
                                    "Quest graph '{}' attaches to '{}' from undeclared or inactive mod '{q_ns}'",
                                    doc.id, att.quest
                                ),
                                vec![resolved.mod_id.clone()],
                                format!(
                                    "Mod '{}' attaches to quest '{}', owned by '{q_ns}', without an active dependency on '{q_ns}'.",
                                    resolved.mod_id, att.quest
                                ),
                                format!(
                                    "Add '{q_ns}' to `dependencies` (or `optional_dependencies`) in manifest.json."
                                ),
                            )
                            .with_location(loc.clone()),
                        );
                        dep_failed = true;
                    }
                }
            }

            for spec in doc.states.values() {
                let all_calls = spec
                    .on_enter
                    .iter()
                    .chain(spec.transitions.iter().flat_map(|t| t.effects.iter()));
                for call in all_calls {
                    if call.parsed_kind() == Some(ActuatorKind::SpawnItem) {
                        if let Some(item_id) = call.args.get("item_id").and_then(Value::as_str) {
                            if let Some((item_ns, _)) = item_id.split_once(':') {
                                if item_ns != "fable"
                                    && item_ns != resolved.mod_id
                                    && (!declared_deps.contains(item_ns)
                                        || !loaded_ids.contains(item_ns))
                                {
                                    diagnostics.push(
                                        Diagnostic::new(
                                            ErrorCode::FxE242,
                                            Severity::Error,
                                            format!(
                                                "Quest graph '{}' spawns item '{}' from undeclared or inactive mod '{item_ns}'",
                                                doc.id, item_id
                                            ),
                                            vec![resolved.mod_id.clone()],
                                            format!(
                                                "Mod '{}' spawns '{item_id}', owned by '{item_ns}', without an active dependency on '{item_ns}'.",
                                                resolved.mod_id
                                            ),
                                            format!(
                                                "Add '{item_ns}' to `dependencies` (or `optional_dependencies`) in manifest.json."
                                            ),
                                        )
                                        .with_location(loc.clone()),
                                    );
                                    dep_failed = true;
                                }
                            }
                        }
                    }
                }
            }

            if dep_failed {
                continue;
            }

            diagnostics.extend(warnings);
            let id = doc.id.clone();
            registry.ordered_ids.push(id.clone());
            registry.graphs.insert(
                id,
                RegisteredQuestGraph {
                    owner_mod: resolved.mod_id.clone(),
                    graph: doc,
                    source_location: Some(loc),
                },
            );
        }
    }

    CollectedQuestGraphs {
        registry,
        diagnostics,
    }
}

/// Summary of one state transition or initial activation executed by [`QuestGraphEngine`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestStepOutcome {
    /// Quest graph ID (`<mod_id>:<name>`).
    pub graph_id: String,
    /// Owning mod ID.
    pub mod_id: String,
    /// Previous state (`None` when activating `initial_state` for the first time).
    pub previous_state: Option<String>,
    /// Resulting state persisted in `<mod_id>`'s co-save namespace.
    pub current_state: String,
    /// Whether `current_state` is terminal.
    pub completed: bool,
    /// Outcomes of all `on_enter` and `effects` actuator calls executed during this step.
    pub actuator_outcomes: Vec<ActuatorOutcome>,
}

/// Co-save-backed deterministic quest graph state-machine executor.
#[derive(Debug, Clone, Default)]
pub struct QuestGraphEngine {
    registry: QuestGraphRegistry,
}

impl QuestGraphEngine {
    /// Creates an engine driving the validated `registry`.
    #[must_use]
    pub fn new(registry: QuestGraphRegistry) -> Self {
        Self { registry }
    }

    /// Underlying quest graph registry.
    #[must_use]
    pub fn registry(&self) -> &QuestGraphRegistry {
        &self.registry
    }

    /// Reads the currently persisted state of `graph_id` from `store` (`None` if not yet activated).
    pub fn current_state(
        &self,
        store: &CoSaveStore,
        graph_id: &str,
    ) -> Result<Option<String>, CoSaveError> {
        let Some(reg) = self.registry.get(graph_id) else {
            return Ok(None);
        };
        let scoped = store.scoped(&reg.owner_mod)?;
        scoped.get_json::<String>(&reg.graph.state_cosave_slug())
    }

    /// Returns `true` when `graph_id` has reached a terminal state in `store`.
    pub fn is_completed(&self, store: &CoSaveStore, graph_id: &str) -> Result<bool, CoSaveError> {
        let Some(reg) = self.registry.get(graph_id) else {
            return Ok(false);
        };
        let scoped = store.scoped(&reg.owner_mod)?;
        Ok(scoped
            .get_json::<bool>(&reg.graph.completed_cosave_slug())?
            .unwrap_or(false))
    }

    /// Dispatches a thin quest/dialogue hook signal `(quest, on, point)` across all attached
    /// quest graphs in deterministic load order.
    pub fn dispatch_attachment(
        &self,
        store: &mut CoSaveStore,
        quest: &str,
        on: QuestAttachmentKind,
        point: &str,
        actuators: Option<&dyn ActuatorBridge>,
    ) -> Result<Vec<QuestStepOutcome>, CoSaveError> {
        let matching: Vec<(String, String)> = self
            .registry
            .iter()
            .flat_map(|reg| {
                reg.graph
                    .attach
                    .iter()
                    .filter(|a| a.quest == quest && a.on == on && a.point == point)
                    .map(|a| (reg.graph.id.clone(), a.event.clone()))
            })
            .collect();

        let mut outcomes = Vec::new();
        for (graph_id, event) in matching {
            if let Some(step) = self.fire_event(store, &graph_id, &event, actuators)? {
                outcomes.push(step);
            }
        }
        Ok(outcomes)
    }

    /// Fires `event` against `graph_id`, activating `initial_state` first if unstarted, executing
    /// matching transition effects and `on_enter` actuators, and persisting state in `store`.
    pub fn fire_event(
        &self,
        store: &mut CoSaveStore,
        graph_id: &str,
        event: &str,
        actuators: Option<&dyn ActuatorBridge>,
    ) -> Result<Option<QuestStepOutcome>, CoSaveError> {
        let Some(reg) = self.registry.get(graph_id) else {
            return Ok(None);
        };
        let mod_id = reg.owner_mod.as_str();
        let state_slug = reg.graph.state_cosave_slug();
        let done_slug = reg.graph.completed_cosave_slug();

        let existing_state = store.scoped(mod_id)?.get_json::<String>(&state_slug)?;
        let mut actuator_outcomes = Vec::new();

        let (prev_state, active_state) = match existing_state {
            Some(cur) => (Some(cur.clone()), cur),
            None => {
                // First activation: persist `initial_state` and run its `on_enter` effects.
                let init = reg.graph.initial_state.clone();
                let init_spec = reg
                    .graph
                    .states
                    .get(&init)
                    .expect("validated initial_state");
                {
                    let mut scoped = store.scoped_mut(mod_id)?;
                    scoped.set_json(&state_slug, &init)?;
                    scoped.set_json(&done_slug, &init_spec.terminal)?;
                }
                for call in &init_spec.on_enter {
                    actuator_outcomes.push(execute_quest_actuator(store, mod_id, call, actuators)?);
                }
                if init_spec.terminal || !init_spec.transitions.iter().any(|t| t.event == event) {
                    return Ok(Some(QuestStepOutcome {
                        graph_id: reg.graph.id.clone(),
                        mod_id: mod_id.to_owned(),
                        previous_state: None,
                        current_state: init,
                        completed: init_spec.terminal,
                        actuator_outcomes,
                    }));
                }
                (None, init)
            }
        };

        let Some(cur_spec) = reg.graph.states.get(&active_state) else {
            return Ok(None);
        };
        if cur_spec.terminal {
            return Ok(None);
        }
        let Some(tr) = cur_spec.transitions.iter().find(|t| t.event == event) else {
            return Ok(None);
        };
        let Some(next_spec) = reg.graph.states.get(&tr.to) else {
            return Ok(None);
        };

        // Commit the transition BEFORE running its effects. If an effect fails part way (for
        // example a co-save write hits the entry or size cap), the effects that already ran
        // (gold, items) must not run again the next time the event fires: effects run at most
        // once per transition.
        {
            let mut scoped = store.scoped_mut(mod_id)?;
            scoped.set_json(&state_slug, &tr.to)?;
            scoped.set_json(&done_slug, &next_spec.terminal)?;
        }
        for call in &tr.effects {
            actuator_outcomes.push(execute_quest_actuator(store, mod_id, call, actuators)?);
        }
        for call in &next_spec.on_enter {
            actuator_outcomes.push(execute_quest_actuator(store, mod_id, call, actuators)?);
        }

        Ok(Some(QuestStepOutcome {
            graph_id: reg.graph.id.clone(),
            mod_id: mod_id.to_owned(),
            previous_state: prev_state,
            current_state: tr.to.clone(),
            completed: next_spec.terminal,
            actuator_outcomes,
        }))
    }
}

fn execute_quest_actuator(
    store: &mut CoSaveStore,
    mod_id: &str,
    call: &QuestActuatorCall,
    actuators: Option<&dyn ActuatorBridge>,
) -> Result<ActuatorOutcome, CoSaveError> {
    let Some(kind) = call.parsed_kind() else {
        return Ok(ActuatorOutcome::refused(
            PersistenceClass::Ephemeral,
            fablex_bridge_api::ActuatorRefusalReason::InvalidArgument,
            format!("unknown actuator '{}'", call.actuator),
        ));
    };
    let norm = call.normalized_args();
    let persistence = match validate_actuator_request(mod_id, kind, &norm) {
        Ok(p) => p,
        Err((reason, detail)) => {
            return Ok(ActuatorOutcome::refused(
                kind.default_persistence(),
                reason,
                detail,
            ));
        }
    };

    // Mod-owned world flags (`<mod_id>:<flag>`) are stored where `fablex.act.set_world_flag`
    // stores them, so that the mod's scripts can read them.
    if kind == ActuatorKind::SetWorldFlag && persistence == PersistenceClass::ModState {
        if let (Some(flag), Some(val)) =
            (norm.get("flag").and_then(Value::as_str), norm.get("value"))
        {
            let key = fablex_sdk::world_flag_key(flag.trim());
            if let Err(e) = fablex_sdk::validate_cosave_slug(&key) {
                return Ok(ActuatorOutcome::refused(
                    persistence,
                    fablex_bridge_api::ActuatorRefusalReason::InvalidArgument,
                    format!("failed storing mod world flag '{flag}': {e}"),
                ));
            }
            store.scoped_mut(mod_id)?.set_json(&key, val)?;
            return Ok(ActuatorOutcome::accepted(
                persistence,
                json!({ "flag": flag, "value": val, "storage": "cosave" }),
            ));
        }
    }

    let Some(bridge) = actuators else {
        return Ok(ActuatorOutcome::unavailable(
            persistence,
            format!("actuator '{}' bridge not attached", kind.name()),
        ));
    };
    if !bridge.supported_actuators().contains(&kind) {
        return Ok(ActuatorOutcome {
            status: ActuatorStatus::Unavailable,
            persistence,
            reason: None,
            detail: Some(format!(
                "actuator '{}' unsupported on this build",
                kind.name()
            )),
            result: None,
        });
    }
    match bridge.execute_actuator(mod_id, kind, &norm) {
        Ok(res) => Ok(ActuatorOutcome::accepted(persistence, res)),
        Err(err) => Ok(ActuatorOutcome::unavailable(persistence, err.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ModManifest;
    use tempfile::tempdir;

    #[test]
    fn quest_graph_validates_doc_example_executes_transitions_and_persists_in_cosave() {
        let tmp = tempdir().unwrap();
        let mod_dir = tmp.path().join("guild_errands");
        std::fs::create_dir_all(mod_dir.join("quests")).unwrap();

        // Matches the exact structure documented in `docs/src/content/docs/reference/quest-graphs.md`
        // including `ShowToast` with `args.text`!
        std::fs::write(
            mod_dir.join("quests/lost_seal.json"),
            json!({
                "schema": "fablex.quest-graph/1",
                "id": "guild_errands:lost_seal",
                "initial_state": "offered",
                "attach": [
                    {
                        "quest": "fable:bowerstone_arrival",
                        "on": "stage_entered",
                        "point": "market_open",
                        "event": "offer"
                    },
                    {
                        "quest": "fable:armorer_dialogue",
                        "on": "line_chosen",
                        "point": "return_seal",
                        "event": "returned"
                    }
                ],
                "states": {
                    "offered": {
                        "on_enter": [
                            {
                                "actuator": "ShowToast",
                                "args": { "text": "The armorer in Bowerstone has work for you." }
                            }
                        ],
                        "transitions": [
                            {
                                "event": "returned",
                                "to": "complete",
                                "effects": [
                                    { "actuator": "AdjustGold", "args": { "amount": 250 } },
                                    {
                                        "actuator": "SetWorldFlag",
                                        "args": { "flag": "guild_errands:lost_seal_done", "value": true }
                                    }
                                ]
                            }
                        ]
                    },
                    "complete": {
                        "terminal": true
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mf = ModManifest::from_json_value(
            json!({
                "schema_version": 1,
                "mod_id": "guild_errands",
                "name": "Guild Errands",
                "version": "1.0.0"
            }),
            Some("guild_errands"),
            None,
        )
        .unwrap();
        let resolved = vec![ResolvedMod {
            mod_id: "guild_errands".to_owned(),
            manifest: mf,
            mod_dir: Some(mod_dir),
            real_path: None,
            source_mod_name: None,
            priority: 0,
        }];

        let collected = collect_quest_graphs(&resolved);
        assert!(
            collected
                .diagnostics
                .iter()
                .all(|d| d.severity != Severity::Error),
            "unexpected errors: {:?}",
            collected.diagnostics
        );
        assert_eq!(collected.registry.len(), 1);

        let engine = QuestGraphEngine::new(collected.registry);
        let mut store = CoSaveStore::new();

        // 1. Entering market_open activates `offered`.
        let step1 = engine
            .dispatch_attachment(
                &mut store,
                "fable:bowerstone_arrival",
                QuestAttachmentKind::StageEntered,
                "market_open",
                None,
            )
            .unwrap();
        assert_eq!(step1.len(), 1);
        assert_eq!(step1[0].current_state, "offered");
        assert!(!step1[0].completed);
        assert_eq!(
            engine
                .current_state(&store, "guild_errands:lost_seal")
                .unwrap()
                .as_deref(),
            Some("offered")
        );

        // 2. Selecting `return_seal` advances `offered -> complete` and writes the co-save flag!
        let step2 = engine
            .dispatch_attachment(
                &mut store,
                "fable:armorer_dialogue",
                QuestAttachmentKind::LineChosen,
                "return_seal",
                None,
            )
            .unwrap();
        assert_eq!(step2.len(), 1);
        assert_eq!(step2[0].previous_state.as_deref(), Some("offered"));
        assert_eq!(step2[0].current_state, "complete");
        assert!(step2[0].completed);
        assert!(engine
            .is_completed(&store, "guild_errands:lost_seal")
            .unwrap());
        assert_eq!(
            store
                .scoped("guild_errands")
                .unwrap()
                .get_json::<bool>("__world_flag.lost_seal_done")
                .unwrap(),
            Some(true)
        );
    }

    #[test]
    fn quest_graph_catches_cross_mod_flag_violation_and_unreachable_state() {
        let (_, warnings) = QuestGraphDocument::from_json_value(
            json!({
                "schema": "fablex.quest-graph/1",
                "id": "my_mod:test",
                "initial_state": "start",
                "attach": [
                    { "quest": "fable:q", "on": "stage_entered", "point": "p", "event": "go" }
                ],
                "states": {
                    "start": {
                        "transitions": [{ "event": "go", "to": "done" }]
                    },
                    "done": { "terminal": true },
                    "orphan_branch": { "terminal": true }
                }
            }),
            "my_mod",
            None,
        )
        .unwrap();
        assert!(warnings.iter().any(|w| w.code == ErrorCode::FxW243));

        // Attempting to write another mod's world flag is rejected statically (`FX-E240`).
        let illegal_flag = QuestGraphDocument::from_json_value(
            json!({
                "schema": "fablex.quest-graph/1",
                "id": "my_mod:bad_flag",
                "initial_state": "start",
                "attach": [
                    { "quest": "fable:q", "on": "stage_entered", "point": "p", "event": "go" }
                ],
                "states": {
                    "start": {
                        "on_enter": [
                            {
                                "actuator": "SetWorldFlag",
                                "args": { "flag": "other_mod:stolen_flag", "value": true }
                            }
                        ]
                    }
                }
            }),
            "my_mod",
            None,
        );
        assert!(illegal_flag.is_err());
    }

    #[test]
    fn quest_and_flag_slugs_never_collide_and_stay_valid() {
        // Plain names keep their readable slug (existing saves stay compatible).
        assert_eq!(sanitize_quest_slug("m:lost_seal_done"), "lost_seal_done");
        // `/` and `_` used to map to the same key.
        let a = sanitize_quest_slug("m:act1/intro");
        let b = sanitize_quest_slug("m:act1_intro");
        assert_ne!(a, b);
        // Long names that share a 96-byte prefix stay distinct.
        let long_a = format!("m:{}a", "x".repeat(120));
        let long_b = format!("m:{}b", "x".repeat(120));
        let (sa, sb) = (sanitize_quest_slug(&long_a), sanitize_quest_slug(&long_b));
        assert_ne!(sa, sb);
        for slug in [a, b, sa, sb] {
            assert!(slug.len() <= MAX_QUEST_SLUG_BYTES, "{slug}");
            fablex_sdk::validate_cosave_slug(&format!("quest.{slug}.completed")).unwrap();
        }
    }
}

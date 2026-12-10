//! Versioned interop registry: one mod publishes a named API, other mods call it.
//!
//! An interface's full name is `<provider mod_id>/<name>`. The provider part always comes from
//! the calling mod's own ID, so a mod cannot claim another mod's name. A provider is either a Lua
//! method table living in the provider's VM or a native `invoke_fn` from the C ABI; both are
//! reached through one JSON path ([`InteropInvoker`]), so Lua callers reach native providers and
//! the reverse.
//!
//! Only JSON crosses between mods, as with the event bus. A call runs in the provider's VM under
//! the provider's quota; nested calls share [`MAX_EVENT_DISPATCH_DEPTH`] with event dispatch, and
//! a call that would re-enter a mod already on the call stack (A calls B calls A) is refused.
//!
//! [`InteropRegistry::detach`] (quarantine, hot reload, plugin unload) removes a mod's
//! interfaces; callers then get [`InteropError::ProviderUnavailable`]. Callers resolve the
//! provider on every call, so a hot-reloaded provider is picked up.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, RwLock};

use fablex_bridge_api::CapabilitySet;
use fablex_scene::{is_valid_interface_name, parse_semver_req, split_interface_name};
use serde_json::Value as JsonValue;

use crate::events::{DispatchDepthGuard, MAX_EVENT_DISPATCH_DEPTH};

/// Calls `method` with JSON `args` on a provider and returns its JSON result.
pub type InteropInvoker =
    Arc<dyn Fn(&str, &JsonValue) -> Result<JsonValue, InteropError> + Send + Sync>;

/// Which tier registered an interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProviderKind {
    /// A Lua method table (`fablex.interop.provide`).
    Lua,
    /// A native plugin (`FablexHostApi::provide_interface`).
    Native,
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lua => "lua",
            Self::Native => "native",
        })
    }
}

/// Errors returned to an interop caller.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InteropError {
    /// The name is not `<mod_id>/<name>` or the version text is not SemVer.
    #[error("{0}")]
    Invalid(String),
    /// No provider has registered this interface, or it was removed (quarantine, reload).
    #[error("interface '{0}' is not available (provider missing, disabled or quarantined)")]
    ProviderUnavailable(String),
    /// The provider's version does not satisfy the caller's requirement.
    #[error("interface '{name}' is version {found}, which does not satisfy '{required}'")]
    VersionMismatch {
        /// Full interface name.
        name: String,
        /// Version the provider registered.
        found: String,
        /// Requirement the caller asked for.
        required: String,
    },
    /// The interface has no method with this name.
    #[error("interface '{name}' has no method '{method}'")]
    NoSuchMethod {
        /// Full interface name.
        name: String,
        /// Requested method.
        method: String,
    },
    /// The call would re-enter a mod already on the interop call stack.
    #[error("interop call to '{name}' refused: it would re-enter mod '{mod_id}', which is already handling a call (call chain: {chain})")]
    Reentry {
        /// Full interface name.
        name: String,
        /// The mod that would be re-entered.
        mod_id: String,
        /// The call chain, outermost first.
        chain: String,
    },
    /// Nested interop and event calls went deeper than [`MAX_EVENT_DISPATCH_DEPTH`].
    #[error("interop call to '{0}' refused: nested calls exceeded the maximum depth ({MAX_EVENT_DISPATCH_DEPTH})")]
    TooDeep(String),
    /// The provider's handler raised an error. It counts against the provider.
    #[error("interface '{name}' method '{method}' failed: {message}")]
    Handler {
        /// Full interface name.
        name: String,
        /// Method that failed.
        method: String,
        /// The provider's error text.
        message: String,
    },
    /// An interface with this name is already registered.
    #[error("interface '{0}' is already provided")]
    AlreadyProvided(String),
    /// `provide` was called after the mod finished loading.
    #[error("interfaces can only be provided while the mod loads (top level of a script, or fablex_plugin_entry / on_register)")]
    NotLoading,
}

/// Public facts about one registered interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceInfo {
    /// Full name `<mod_id>/<name>`.
    pub full_name: String,
    /// Providing mod.
    pub mod_id: String,
    /// Registered SemVer version.
    pub version: semver::Version,
    /// Lua or native.
    pub kind: ProviderKind,
    /// Method names, when known (Lua tables list theirs; native providers do not).
    pub methods: Vec<String>,
    /// `true` when a native raw vtable is available through `query_interface`.
    pub has_raw_vtable: bool,
}

#[derive(Clone)]
struct Provider {
    info: InterfaceInfo,
    invoker: InteropInvoker,
    /// Native raw vtable address (`0` when none). Stored as an integer to keep the
    /// registry `Send + Sync`; only native callers turn it back into a pointer.
    raw_vtable: usize,
}

/// Registry of every interface published by loaded mods, plus the live capability flags.
#[derive(Default)]
pub struct InteropRegistry {
    providers: RwLock<BTreeMap<String, Provider>>,
    /// What each mod declared in its manifest's `provides` (short name to version).
    declared: RwLock<BTreeMap<String, BTreeMap<String, String>>>,
    capabilities: RwLock<CapabilitySet>,
}

impl fmt::Debug for InteropRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self
            .providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        f.debug_struct("InteropRegistry")
            .field("interfaces", &count)
            .finish_non_exhaustive()
    }
}

thread_local! {
    /// Mods currently handling an interop call on this thread, outermost first.
    static CALL_STACK: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct StackGuard {
    pushed: usize,
}

impl StackGuard {
    fn enter(caller: &str, provider: &str, full: &str) -> Result<Self, InteropError> {
        CALL_STACK.with(|cell| {
            let mut stack = cell.borrow_mut();
            let mut pushed = 0;
            if stack.last().map(String::as_str) != Some(caller)
                && !stack.iter().any(|m| m == caller)
            {
                stack.push(caller.to_owned());
                pushed += 1;
            }
            if stack.iter().any(|m| m == provider) {
                let mut chain: Vec<&str> = stack.iter().map(String::as_str).collect();
                chain.push(provider);
                let err = InteropError::Reentry {
                    name: full.to_owned(),
                    mod_id: provider.to_owned(),
                    chain: chain.join(" -> "),
                };
                for _ in 0..pushed {
                    stack.pop();
                }
                return Err(err);
            }
            stack.push(provider.to_owned());
            Ok(Self { pushed: pushed + 1 })
        })
    }
}

impl Drop for StackGuard {
    fn drop(&mut self) {
        CALL_STACK.with(|cell| {
            let mut stack = cell.borrow_mut();
            for _ in 0..self.pushed {
                stack.pop();
            }
        });
    }
}

/// Parses an optional version requirement; empty text or `None` means any version.
fn parse_req(full: &str, req: Option<&str>) -> Result<Option<semver::VersionReq>, InteropError> {
    match req.map(str::trim).filter(|r| !r.is_empty()) {
        None => Ok(None),
        Some(r) => parse_semver_req(full, r)
            .map(Some)
            .map_err(InteropError::Invalid),
    }
}

impl InteropRegistry {
    /// Creates an empty registry with the core's own capabilities.
    #[must_use]
    pub fn new() -> Self {
        let reg = Self::default();
        reg.set_capabilities(&CapabilitySet::new());
        reg
    }

    /// Replaces the live capability flags. The core's own ([`CapabilitySet::core`]) are
    /// always included.
    pub fn set_capabilities(&self, engine: &CapabilitySet) {
        let mut caps = CapabilitySet::core();
        caps.extend_from(engine);
        *self.capabilities.write().unwrap_or_else(|e| e.into_inner()) = caps;
    }

    /// Returns `true` when capability `name` is live (`fablex.has`).
    #[must_use]
    pub fn has_capability(&self, name: &str) -> bool {
        self.capabilities
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .has(name)
    }

    /// Returns the live capability flags.
    #[must_use]
    pub fn capabilities(&self) -> CapabilitySet {
        self.capabilities
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Records what `mod_id` declared in its manifest's `provides`, so an undeclared
    /// runtime `provide` can be reported.
    pub fn declare(&self, mod_id: &str, provides: &BTreeMap<String, String>) {
        self.declared
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mod_id.to_owned(), provides.clone());
    }

    /// Registers `<mod_id>/<name>` at `version`.
    ///
    /// Returns `Ok(Some(warning))` when the manifest's `provides` does not declare the
    /// interface at that version (the interface is still registered).
    #[allow(clippy::too_many_arguments)]
    pub fn provide(
        &self,
        mod_id: &str,
        name: &str,
        version: &str,
        kind: ProviderKind,
        methods: Vec<String>,
        invoker: InteropInvoker,
        raw_vtable: usize,
    ) -> Result<Option<String>, InteropError> {
        fablex_sdk::validate_mod_id(mod_id)
            .map_err(|e| InteropError::Invalid(format!("interop.provide: {e}")))?;
        if !is_valid_interface_name(name) {
            return Err(InteropError::Invalid(format!(
                "interop.provide: interface name '{name}' must match ^[a-z0-9][a-z0-9_.-]{{0,63}}$ (give the short name; the mod_id is added for you)"
            )));
        }
        let parsed = fablex_scene::parse_strict_semver(version)
            .map_err(|e| InteropError::Invalid(format!("interop.provide '{name}': {e}")))?;
        let full = format!("{mod_id}/{name}");
        {
            let mut guard = self.providers.write().unwrap_or_else(|e| e.into_inner());
            if guard.contains_key(&full) {
                return Err(InteropError::AlreadyProvided(full));
            }
            guard.insert(
                full.clone(),
                Provider {
                    info: InterfaceInfo {
                        full_name: full.clone(),
                        mod_id: mod_id.to_owned(),
                        version: parsed.clone(),
                        kind,
                        methods,
                        has_raw_vtable: raw_vtable != 0,
                    },
                    invoker,
                    raw_vtable,
                },
            );
        }
        let declared = self.declared.read().unwrap_or_else(|e| e.into_inner());
        let warning = match declared.get(mod_id).and_then(|p| p.get(name)) {
            None => Some(format!(
                "FX-W110: mod '{mod_id}' provides interface '{full}' {parsed} but its manifest does not list it in provides; add \"provides\": {{\"{name}\": \"{parsed}\"}} so other mods can depend on it"
            )),
            Some(v) if v != &parsed.to_string() => Some(format!(
                "FX-W110: mod '{mod_id}' provides interface '{full}' {parsed} but its manifest declares version {v}"
            )),
            Some(_) => None,
        };
        Ok(warning)
    }

    /// Removes every interface `mod_id` registered from `kind` (or from both tiers when
    /// `kind` is `None`). Returns how many were removed.
    pub fn detach(&self, mod_id: &str, kind: Option<ProviderKind>) -> usize {
        let mut guard = self.providers.write().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        guard.retain(|_, p| !(p.info.mod_id == mod_id && kind.is_none_or(|k| k == p.info.kind)));
        before - guard.len()
    }

    /// Looks up `full` and checks it against `req` (`None` or empty: any version).
    pub fn resolve(&self, full: &str, req: Option<&str>) -> Result<InterfaceInfo, InteropError> {
        self.resolve_provider(full, req).map(|p| p.info)
    }

    fn resolve_provider(&self, full: &str, req: Option<&str>) -> Result<Provider, InteropError> {
        split_interface_name(full).map_err(InteropError::Invalid)?;
        let req = parse_req(full, req)?;
        let provider = self
            .providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(full)
            .cloned()
            .ok_or_else(|| InteropError::ProviderUnavailable(full.to_owned()))?;
        if let Some(req) = req {
            if !req.matches(&provider.info.version) {
                return Err(InteropError::VersionMismatch {
                    name: full.to_owned(),
                    found: provider.info.version.to_string(),
                    required: req.to_string(),
                });
            }
        }
        Ok(provider)
    }

    /// Returns the native raw vtable address for `full` (`query_interface`), or `None` when
    /// the interface is missing, too old, or has no raw vtable.
    #[must_use]
    pub fn raw_vtable(&self, full: &str, req: Option<&str>) -> Option<usize> {
        self.resolve_provider(full, req)
            .ok()
            .map(|p| p.raw_vtable)
            .filter(|&addr| addr != 0)
    }

    /// Calls `method` on `full` for `caller` with JSON `args`.
    ///
    /// `req` is checked on every call, so a provider reloaded at an incompatible version is
    /// refused. The provider runs under its own quota; a handler error is returned as
    /// [`InteropError::Handler`].
    pub fn call(
        &self,
        caller: &str,
        full: &str,
        req: Option<&str>,
        method: &str,
        args: &JsonValue,
    ) -> Result<JsonValue, InteropError> {
        let provider = self.resolve_provider(full, req)?;
        if !provider.info.methods.is_empty() && !provider.info.methods.iter().any(|m| m == method) {
            return Err(InteropError::NoSuchMethod {
                name: full.to_owned(),
                method: method.to_owned(),
            });
        }
        let _depth =
            DispatchDepthGuard::enter(full).map_err(|_| InteropError::TooDeep(full.to_owned()))?;
        let _stack = StackGuard::enter(caller, &provider.info.mod_id, full)?;
        (provider.invoker)(method, args)
    }

    /// Lists every registered interface, sorted by full name.
    #[must_use]
    pub fn list(&self) -> Vec<InterfaceInfo> {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|p| p.info.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo() -> InteropInvoker {
        Arc::new(|method, args| Ok(serde_json::json!({ "method": method, "args": args })))
    }

    #[test]
    fn provide_resolve_call_detach() {
        let reg = InteropRegistry::new();
        reg.declare(
            "frame_a",
            &BTreeMap::from([("api".to_owned(), "1.2.0".to_owned())]),
        );
        let warn = reg
            .provide(
                "frame_a",
                "api",
                "1.2.0",
                ProviderKind::Lua,
                vec!["ping".into()],
                echo(),
                0,
            )
            .unwrap();
        assert_eq!(warn, None);
        let warn = reg
            .provide(
                "frame_a",
                "extra",
                "0.1.0",
                ProviderKind::Native,
                vec![],
                echo(),
                0x10,
            )
            .unwrap();
        assert!(warn.unwrap().contains("FX-W110"));
        assert!(matches!(
            reg.provide(
                "frame_a",
                "api",
                "1.0.0",
                ProviderKind::Lua,
                vec![],
                echo(),
                0
            ),
            Err(InteropError::AlreadyProvided(_))
        ));
        assert!(reg
            .provide(
                "frame_a",
                "Bad/Name",
                "1.0.0",
                ProviderKind::Lua,
                vec![],
                echo(),
                0
            )
            .is_err());

        assert!(reg.resolve("frame_a/api", Some(">=1.2")).is_ok());
        assert!(matches!(
            reg.resolve("frame_a/api", Some(">=2")),
            Err(InteropError::VersionMismatch { .. })
        ));
        assert_eq!(reg.raw_vtable("frame_a/extra", None), Some(0x10));
        assert_eq!(reg.raw_vtable("frame_a/api", None), None);

        let out = reg
            .call(
                "user",
                "frame_a/api",
                Some("^1"),
                "ping",
                &serde_json::json!([1]),
            )
            .unwrap();
        assert_eq!(out["method"], "ping");
        assert!(matches!(
            reg.call("user", "frame_a/api", None, "nope", &JsonValue::Null),
            Err(InteropError::NoSuchMethod { .. })
        ));

        assert_eq!(reg.detach("frame_a", Some(ProviderKind::Native)), 1);
        assert_eq!(reg.list().len(), 1);
        assert_eq!(reg.detach("frame_a", None), 1);
        assert!(matches!(
            reg.call("user", "frame_a/api", None, "ping", &JsonValue::Null),
            Err(InteropError::ProviderUnavailable(_))
        ));
    }

    #[test]
    fn reentry_is_refused_and_stack_unwinds() {
        let reg = Arc::new(InteropRegistry::new());
        let weak = Arc::downgrade(&reg);
        // b's handler calls back into a.
        let b_inv: InteropInvoker = Arc::new(move |_, _| {
            let reg = weak.upgrade().unwrap();
            reg.call("bb", "aa/api", None, "x", &JsonValue::Null)
        });
        reg.provide("aa", "api", "1.0.0", ProviderKind::Lua, vec![], echo(), 0)
            .unwrap();
        reg.provide("bb", "api", "1.0.0", ProviderKind::Lua, vec![], b_inv, 0)
            .unwrap();
        // c -> b -> a is fine.
        assert!(reg
            .call("cc", "bb/api", None, "x", &JsonValue::Null)
            .is_ok());
        // a -> b -> a is refused.
        let err = reg
            .call("aa", "bb/api", None, "x", &JsonValue::Null)
            .unwrap_err();
        assert!(
            matches!(err, InteropError::Reentry { ref mod_id, .. } if mod_id == "aa"),
            "{err}"
        );
        // Self-call is refused too.
        assert!(matches!(
            reg.call("aa", "aa/api", None, "x", &JsonValue::Null),
            Err(InteropError::Reentry { .. })
        ));
        CALL_STACK.with(|s| assert!(s.borrow().is_empty()));
        assert!(reg
            .call("cc", "aa/api", None, "x", &JsonValue::Null)
            .is_ok());
    }

    #[test]
    fn capabilities_always_include_core() {
        let reg = InteropRegistry::new();
        assert!(reg.has_capability("core.interop"));
        assert!(!reg.has_capability("bodies.assign"));
        reg.set_capabilities(&CapabilitySet::from_iter(["bodies.assign"]));
        assert!(reg.has_capability("bodies.assign"));
        assert!(reg.has_capability("cosave.actor"));
    }
}

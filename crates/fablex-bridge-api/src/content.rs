//! Engine side of new mod content: registering new items with the game.
//!
//! Core reads mods' content records, gives each `<mod_id>:<name>` ID a stable engine number
//! (the ledger in `fablex-scene`), and hands the result to [`ContentBridge::register_items`].
//! The engine creates each item by copying its template and pointing it at its assets.
//!
//! [`crate::EngineBridge::query_content`] returns `None` until the game's item table is
//! mapped; capability [`CAPABILITY_CONTENT_ITEMS`] is on only when it returns `Some`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::BridgeResult;
use crate::VPath;

/// Capability flag (`fablex.has("content.items")`) for registering new items.
pub const CAPABILITY_CONTENT_ITEMS: &str = "content.items";

/// Inclusive range of engine numbers reserved for mod content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawIdRange {
    /// First usable number.
    pub first: u32,
    /// Last usable number.
    pub last: u32,
}

impl RawIdRange {
    /// Number of slots in the range.
    #[must_use]
    pub fn len(self) -> u64 {
        if self.is_empty() {
            0
        } else {
            u64::from(self.last - self.first) + 1
        }
    }

    /// Whether the range has no slots (`first > last`).
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.first > self.last
    }

    /// Whether `raw` is inside the range.
    #[must_use]
    pub fn contains(self, raw: u32) -> bool {
        raw >= self.first && raw <= self.last
    }
}

/// **PLACEHOLDER** content range used by the mock. Invented, like the placeholder item table;
/// the real range comes from mapping the game (issue #224).
pub const PLACEHOLDER_CONTENT_RANGE: RawIdRange = RawIdRange {
    first: 0xF300_0000,
    last: 0xF3FF_FFFF,
};

/// How the engine assigns numeric identifiers for one content kind (items, world flags, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scheme", rename_all = "snake_case")]
pub enum IdScheme {
    /// 32-bit range allocator using frozen FNV-1a32 first choice + linear probing.
    RangeU32 {
        /// First usable engine number (inclusive).
        first: u32,
        /// Last usable engine number (inclusive).
        last: u32,
    },
    /// 64-bit hash-derived engine identifier (computed directly from the full ID; collisions
    /// are reported as errors rather than probed).
    HashU64 {
        /// Hash algorithm identifier (currently `"fnv1a64"`).
        algorithm: String,
    },
}

impl IdScheme {
    /// Builds a [`Self::RangeU32`] scheme from a [`RawIdRange`].
    #[must_use]
    pub const fn range_u32(range: RawIdRange) -> Self {
        Self::RangeU32 {
            first: range.first,
            last: range.last,
        }
    }

    /// Builds the standard 64-bit FNV-1a hash scheme (`"fnv1a64"`).
    #[must_use]
    pub fn fnv1a64() -> Self {
        Self::HashU64 {
            algorithm: "fnv1a64".to_owned(),
        }
    }

    /// Returns the underlying [`RawIdRange`] when this scheme is [`Self::RangeU32`].
    #[must_use]
    pub const fn as_range_u32(&self) -> Option<RawIdRange> {
        match *self {
            Self::RangeU32 { first, last } => Some(RawIdRange { first, last }),
            Self::HashU64 { .. } => None,
        }
    }
}

/// One new item to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRegistration {
    /// Full ID, `<mod_id>:<name>`.
    pub id: String,
    /// Engine number the ledger gave it.
    pub raw: u32,
    /// Full ID of the item to copy.
    pub template_id: String,
    /// Engine number of the item to copy (a base item or an earlier registration).
    pub template_raw: u32,
    /// Display name, if the record sets one.
    pub name: Option<String>,
    /// Asset role to virtual path (already mounted).
    pub assets: BTreeMap<String, VPath>,
}

/// Engine surface for new content. Implementations must be safe to call from the boot thread
/// before scripts load.
pub trait ContentBridge: Send + Sync {
    /// Range of engine numbers new items may use.
    fn item_id_range(&self) -> RawIdRange;

    /// Numbering scheme the engine uses for content `kind` (for example `"item"` or
    /// `"world_flag"`). Defaults to [`IdScheme::RangeU32`] over [`Self::item_id_range`].
    fn id_scheme(&self, _kind: &str) -> IdScheme {
        IdScheme::range_u32(self.item_id_range())
    }

    /// Engine numbers inside [`Self::item_id_range`] that the game already uses.
    fn reserved_item_ids(&self) -> BTreeSet<u32> {
        BTreeSet::new()
    }

    /// Engine number of an existing item (base game or registered earlier), for templates.
    fn item_raw_id(&self, id: &str) -> Option<u32>;

    /// Creates items in order. One result per input: a failed item does not stop the rest.
    /// Items whose template failed earlier in the same call are refused by the caller, not here.
    fn register_items(&self, items: &[ItemRegistration]) -> Vec<BridgeResult<()>>;

    /// Removes every item this bridge registered (boot rollback).
    fn unregister_all_items(&self);
}

#[cfg(any(test, feature = "mock"))]
pub use mock_content::MockContentBridge;

#[cfg(any(test, feature = "mock"))]
mod mock_content {
    use std::collections::BTreeSet;
    use std::sync::RwLock;

    use super::ItemRegistration;
    use crate::error::{BridgeError, BridgeResult};
    use crate::gameplay::InMemoryGameplayBridge;

    /// Recording [`ContentBridge`] for tests and the mock game. It also makes the attached
    /// [`InMemoryGameplayBridge`] (if any) know the new IDs, so `fablex.inventory.add_item` works
    /// on them.
    #[derive(Debug, Default)]
    pub struct MockContentBridge {
        registered: RwLock<Vec<ItemRegistration>>,
        refuse: RwLock<BTreeSet<String>>,
    }

    impl MockContentBridge {
        /// An empty mock.
        #[must_use]
        pub fn new() -> Self {
            Self::default()
        }

        /// Makes [`ContentBridge::register_items`] refuse `id` (to test partial failure).
        pub fn refuse(&self, id: &str) {
            self.refuse
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.to_owned());
        }

        /// Everything registered so far, in order.
        #[must_use]
        pub fn registered(&self) -> Vec<ItemRegistration> {
            self.registered
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }

        pub(crate) fn raw_of(
            &self,
            id: &str,
            gameplay: Option<&InMemoryGameplayBridge>,
        ) -> Option<u32> {
            if let Some(r) = self
                .registered
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|r| r.id == id)
            {
                return Some(r.raw);
            }
            gameplay.and_then(|g| g.resolve_raw_id(crate::GameplayIdKind::Item, id))
        }

        pub(crate) fn register(
            &self,
            items: &[ItemRegistration],
            gameplay: Option<&InMemoryGameplayBridge>,
        ) -> Vec<BridgeResult<()>> {
            let refuse = self
                .refuse
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                if refuse.contains(&item.id) {
                    out.push(Err(BridgeError::GameplayUnavailable {
                        feature: "content.items",
                        reason: format!("mock refused '{}'", item.id),
                    }));
                    continue;
                }
                if self.raw_of(&item.template_id, gameplay) != Some(item.template_raw) {
                    out.push(Err(BridgeError::InvalidArgument {
                        param: "template",
                        reason: format!(
                            "'{}' copies '{}' ({:#x}), which this game does not have",
                            item.id, item.template_id, item.template_raw
                        ),
                    }));
                    continue;
                }
                let mut reg = self.registered.write().unwrap_or_else(|e| e.into_inner());
                if reg.iter().any(|r| r.raw == item.raw || r.id == item.id) {
                    out.push(Err(BridgeError::InvalidArgument {
                        param: "raw",
                        reason: format!(
                            "'{}' or number {:#x} is already registered",
                            item.id, item.raw
                        ),
                    }));
                    continue;
                }
                reg.push(item.clone());
                drop(reg);
                if let Some(g) = gameplay {
                    g.add_item_id(&item.id, item.raw);
                }
                out.push(Ok(()));
            }
            out
        }

        pub(crate) fn clear(&self, gameplay: Option<&InMemoryGameplayBridge>) {
            let mut reg = self.registered.write().unwrap_or_else(|e| e.into_inner());
            if let Some(g) = gameplay {
                for r in reg.iter() {
                    g.remove_item_id(&r.id);
                }
            }
            reg.clear();
        }
    }
}

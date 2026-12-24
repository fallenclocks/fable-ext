//! The address library side of the game object explorer: a [`Catalog`] of RTTI classes and
//! ID states built once from the game image, and a [`CatalogExplorer`] that adds live,
//! read-only object inspection through [`MemoryAccess`].
//!
//! The engine bridge and the mock game both hand their data to the same types, so the
//! console, the overlay window and `fablex explore` draw identical output.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use fablex_bridge_api::{
    parse_address, undecorate_type_name, Explorer, ExplorerId, ExplorerIdKind, FieldReading,
    InstanceRef, KnownField, MemoryAccess, ObjectView, TypeDetail, TypeSummary, VtableSlot,
    WordReading, MAX_INSPECT_BYTES,
};

use crate::pe::PeImage;
use crate::resolver::{Resolution, ResolvedSource};
use crate::rtti::{enumerate_classes, RttiClass};
use crate::sig::Signature;
use crate::table::{IdKind, IdTable};

/// Most vtable slots read per class.
pub const MAX_SLOTS: u32 = 512;
/// Bytes [`Explorer::inspect`] reads by default.
pub const DEFAULT_INSPECT_BYTES: usize = 0x100;

/// Everything the explorer knows about the image and the ID table. Immutable once built.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    label: String,
    classes: Vec<RttiClass>,
    /// Lowercase readable and decorated names -> class index.
    by_name: HashMap<String, usize>,
    /// Absolute vtable address -> (class index, subobject offset).
    by_vtable: HashMap<u64, (usize, u32)>,
    ids: Vec<ExplorerId>,
    /// Absolute function address -> IDs that resolve to it.
    ids_by_address: HashMap<u64, Vec<String>>,
    code_ranges: Vec<(u64, u64)>,
    load_base: u64,
}

fn kind_of(kind: IdKind) -> ExplorerIdKind {
    match kind {
        IdKind::Function => ExplorerIdKind::Function,
        IdKind::Data => ExplorerIdKind::Data,
        IdKind::Vtable => ExplorerIdKind::Vtable,
        IdKind::FieldOffset => ExplorerIdKind::FieldOffset,
    }
}

fn source_name(source: ResolvedSource) -> &'static str {
    match source {
        ResolvedSource::Table => "table",
        ResolvedSource::Cache => "cache",
        ResolvedSource::Scan { .. } => "scan",
    }
}

/// Readable form of an owner written either way in the table.
fn readable(owner: &str) -> String {
    if owner.starts_with(".?A") {
        undecorate_type_name(owner)
    } else {
        owner.to_owned()
    }
}

impl Catalog {
    /// Builds the catalog. `image` is the game image (mapped at `load_base`, or a file
    /// with `load_base` = its preferred base); either may be missing, and the catalog then
    /// shows what it has. `module_base` gives the load address of a DLL that holds IDs.
    #[must_use]
    pub fn build(
        label: &str,
        image: Option<&PeImage<'_>>,
        load_base: u64,
        table: Option<&IdTable>,
        resolution: Option<&Resolution>,
        module_base: &dyn Fn(&str) -> Option<u64>,
    ) -> Self {
        let classes = image.map_or_else(Vec::new, |i| enumerate_classes(i, MAX_SLOTS));
        let mut by_name = HashMap::new();
        let mut by_vtable = HashMap::new();
        for (idx, c) in classes.iter().enumerate() {
            by_name.insert(c.name.to_ascii_lowercase(), idx);
            by_name.insert(c.decorated.to_ascii_lowercase(), idx);
            for v in &c.vtables {
                by_vtable.insert(v.rva.to_address(load_base), (idx, v.offset));
            }
        }
        let code_ranges = image.map_or_else(Vec::new, |i| {
            i.sections()
                .iter()
                .filter(|s| s.is_executable())
                .map(|s| {
                    let start = load_base + u64::from(s.virtual_address);
                    (start, start + u64::from(s.virtual_size.max(s.raw_size)))
                })
                .collect()
        });

        let mut ids = Vec::new();
        let mut ids_by_address: HashMap<u64, Vec<String>> = HashMap::new();
        if let Some(table) = table {
            for (name, entry) in &table.ids {
                let resolved = resolution.and_then(|r| r.resolved.get(name));
                let base = entry.module.as_deref().map_or(Some(load_base), module_base);
                let value = resolved.and_then(|r| {
                    if entry.kind == IdKind::FieldOffset {
                        Some(u64::from(r.rva.0))
                    } else {
                        Some(r.rva.to_address(base?))
                    }
                });
                if entry.kind == IdKind::Function {
                    if let Some(v) = value {
                        ids_by_address.entry(v).or_default().push(name.clone());
                    }
                }
                let owner_type = entry
                    .field
                    .as_ref()
                    .map(|f| readable(&f.owner))
                    .or_else(|| {
                        entry.signatures.iter().find_map(|s| match s {
                            Signature::VtableSlot { type_name, .. } => Some(readable(type_name)),
                            _ => None,
                        })
                    });
                let error = match (resolved, resolution) {
                    (Some(_), _) => None,
                    (None, Some(r)) => Some(r.failed.get(name).map_or_else(
                        || "not resolved".to_owned(),
                        crate::resolver::ResolveFailure::summary,
                    )),
                    (None, None) => Some("no game image to resolve against".to_owned()),
                };
                ids.push(ExplorerId {
                    name: name.clone(),
                    kind: kind_of(entry.kind),
                    resolved: resolved.is_some(),
                    value,
                    source: resolved.map(|r| source_name(r.source).to_owned()),
                    error,
                    owner_type,
                    value_type: entry.field.as_ref().map(|f| f.value_type),
                    description: entry.description.clone(),
                });
            }
        }
        Self {
            label: label.to_owned(),
            classes,
            by_name,
            by_vtable,
            ids,
            ids_by_address,
            code_ranges,
            load_base,
        }
    }

    /// Number of RTTI classes found.
    #[must_use]
    pub fn class_count(&self) -> usize {
        self.classes.len()
    }

    /// The classes, sorted by readable name.
    #[must_use]
    pub fn classes(&self) -> &[RttiClass] {
        &self.classes
    }

    fn class(&self, name: &str) -> Option<&RttiClass> {
        let key = name.trim().to_ascii_lowercase();
        self.by_name.get(&key).map(|&i| &self.classes[i])
    }

    /// Readable names of `name` and all its bases, the type itself first. Types without
    /// RTTI are returned alone.
    fn lineage(&self, name: &str) -> Vec<String> {
        match self.class(name) {
            Some(c) => std::iter::once(c.name.clone())
                .chain(c.bases.iter().map(|b| undecorate_type_name(b)))
                .collect(),
            None => vec![name.trim().to_owned()],
        }
    }

    fn fields_of(&self, name: &str) -> Vec<KnownField> {
        let lineage = self.lineage(name);
        let mut out: Vec<KnownField> = self
            .ids
            .iter()
            .filter(|id| id.kind == ExplorerIdKind::FieldOffset)
            .filter_map(|id| {
                let owner = id.owner_type.clone()?;
                lineage
                    .iter()
                    .any(|l| l.eq_ignore_ascii_case(&owner))
                    .then(|| KnownField {
                        id: id.name.clone(),
                        offset: id.value.and_then(|v| u32::try_from(v).ok()),
                        value_type: id.value_type.unwrap_or(fablex_bridge_api::ValueType::U64),
                        owner,
                    })
            })
            .collect();
        out.sort_by_key(|f| (f.offset.unwrap_or(u32::MAX), f.id.clone()));
        out
    }

    fn summary(&self, c: &RttiClass) -> TypeSummary {
        let primary = c.primary();
        TypeSummary {
            name: c.name.clone(),
            decorated: c.decorated.clone(),
            vtable: primary.map(|v| v.rva.to_address(self.load_base)),
            slot_count: primary.map_or(0, |v| v.slots.len() as u32),
            field_count: self.fields_of(&c.name).len() as u32,
        }
    }

    fn is_code(&self, address: u64) -> bool {
        self.code_ranges
            .iter()
            .any(|&(s, e)| address >= s && address < e)
    }

    /// Readable type name for an object whose first word is `vtable`.
    #[must_use]
    pub fn type_of_vtable(&self, vtable: u64) -> Option<&str> {
        self.by_vtable
            .get(&vtable)
            .filter(|(_, off)| *off == 0)
            .map(|&(i, _)| self.classes[i].name.as_str())
    }
}

/// [`Explorer`] over a [`Catalog`], with optional live memory and known instances.
#[derive(Clone)]
pub struct CatalogExplorer {
    catalog: Arc<Catalog>,
    memory: Option<Arc<dyn MemoryAccess>>,
    instances: BTreeMap<String, Vec<InstanceRef>>,
}

impl std::fmt::Debug for CatalogExplorer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CatalogExplorer")
            .field("label", &self.catalog.label)
            .field("classes", &self.catalog.classes.len())
            .field("ids", &self.catalog.ids.len())
            .field("memory", &self.memory.is_some())
            .finish()
    }
}

impl CatalogExplorer {
    /// Wraps a catalog. Without memory, `inspect` fails and only static data is shown.
    #[must_use]
    pub fn new(catalog: Arc<Catalog>, memory: Option<Arc<dyn MemoryAccess>>) -> Self {
        Self {
            catalog,
            memory,
            instances: BTreeMap::new(),
        }
    }

    /// Adds objects known up front (the mock game), by decorated or readable type name.
    #[must_use]
    pub fn with_instances(mut self, instances: BTreeMap<String, Vec<u64>>, via: &str) -> Self {
        for (ty, addrs) in instances {
            let key = readable(&ty);
            self.instances
                .entry(key)
                .or_default()
                .extend(addrs.into_iter().map(|a| InstanceRef {
                    address: a,
                    via: via.to_owned(),
                }));
        }
        self
    }

    /// The catalog.
    #[must_use]
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    fn read_u64(&self, address: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.memory.as_ref()?.read(address, &mut b).ok()?;
        Some(u64::from_le_bytes(b))
    }

    /// Resolves `target` to an object address: a number, or a `data` ID holding a pointer.
    fn object_address(&self, target: &str) -> Result<(u64, Option<String>), String> {
        if let Some(a) = parse_address(target) {
            return Ok((a, None));
        }
        let id = self
            .catalog
            .ids
            .iter()
            .find(|i| i.name == target.trim())
            .ok_or_else(|| {
                format!("'{target}' is neither an address (0x...) nor an ID in the table")
            })?;
        if id.kind != ExplorerIdKind::Data {
            return Err(format!(
                "'{}' is a {} ID; inspect takes an address or a data ID that holds a pointer",
                id.name,
                match id.kind {
                    ExplorerIdKind::Function => "function",
                    ExplorerIdKind::Vtable => "vtable",
                    ExplorerIdKind::FieldOffset => "field_offset",
                    ExplorerIdKind::Data => "data",
                }
            ));
        }
        let at = id
            .value
            .ok_or_else(|| format!("'{}' did not resolve on this build", id.name))?;
        let ptr = self
            .read_u64(at)
            .ok_or_else(|| format!("cannot read '{}' at 0x{at:X}", id.name))?;
        if ptr == 0 {
            return Err(format!("'{}' holds a null pointer right now", id.name));
        }
        Ok((ptr, Some(id.name.clone())))
    }

    fn hint(&self, raw: u64, offset: u32) -> String {
        if let Some(&(i, sub)) = self.catalog.by_vtable.get(&raw) {
            let name = &self.catalog.classes[i].name;
            return if sub == 0 {
                format!("vtable of {name}")
            } else {
                format!("vtable of {name} (+0x{sub:X} subobject)")
            };
        }
        if self.catalog.is_code(raw) {
            return self.catalog.ids_by_address.get(&raw).map_or_else(
                || "code".to_owned(),
                |ids| format!("code: {}", ids.join(", ")),
            );
        }
        if raw > 0x1_0000 && offset > 0 {
            if let Some(vt) = self.read_u64(raw) {
                if let Some(name) = self.catalog.type_of_vtable(vt) {
                    return format!("-> {name} object");
                }
            }
        }
        String::new()
    }
}

impl Explorer for CatalogExplorer {
    fn source_label(&self) -> String {
        self.catalog.label.clone()
    }

    fn types(&self, filter: &str) -> Vec<TypeSummary> {
        let needle = filter.trim().to_ascii_lowercase();
        self.catalog
            .classes
            .iter()
            .filter(|c| {
                needle.is_empty()
                    || c.name.to_ascii_lowercase().contains(&needle)
                    || c.decorated.to_ascii_lowercase().contains(&needle)
            })
            .map(|c| self.catalog.summary(c))
            .collect()
    }

    fn type_detail(&self, name: &str) -> Option<TypeDetail> {
        let cat = &self.catalog;
        let class = cat.class(name);
        let fields = cat.fields_of(name);
        if class.is_none() && fields.is_empty() {
            return None;
        }
        let lineage = cat.lineage(name);
        let mut ids: Vec<String> = cat
            .ids
            .iter()
            .filter(|i| {
                i.owner_type
                    .as_ref()
                    .is_some_and(|o| lineage.iter().any(|l| l.eq_ignore_ascii_case(o)))
            })
            .map(|i| i.name.clone())
            .collect();
        let (summary, bases, slots, secondary) = match class {
            Some(c) => {
                let slots = c.primary().map_or_else(Vec::new, |v| {
                    v.slots
                        .iter()
                        .enumerate()
                        .map(|(i, r)| {
                            let target = r.to_address(cat.load_base);
                            let slot_ids =
                                cat.ids_by_address.get(&target).cloned().unwrap_or_default();
                            VtableSlot {
                                index: i as u32,
                                target,
                                ids: slot_ids,
                            }
                        })
                        .collect()
                });
                for s in &slots {
                    for id in &s.ids {
                        if !ids.contains(id) {
                            ids.push(id.clone());
                        }
                    }
                }
                (
                    cat.summary(c),
                    c.bases.iter().map(|b| undecorate_type_name(b)).collect(),
                    slots,
                    c.vtables
                        .iter()
                        .filter(|v| v.offset != 0)
                        .map(|v| (v.offset, v.rva.to_address(cat.load_base)))
                        .collect(),
                )
            }
            None => (
                TypeSummary {
                    name: name.trim().to_owned(),
                    decorated: String::new(),
                    vtable: None,
                    slot_count: 0,
                    field_count: fields.len() as u32,
                },
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ),
        };
        ids.sort();
        Some(TypeDetail {
            summary,
            bases,
            slots,
            fields,
            ids,
            secondary_vtables: secondary,
        })
    }

    fn ids(&self, filter: &str) -> Vec<ExplorerId> {
        let needle = filter.trim().to_ascii_lowercase();
        self.catalog
            .ids
            .iter()
            .filter(|i| needle.is_empty() || i.name.to_ascii_lowercase().contains(&needle))
            .cloned()
            .collect()
    }

    fn instances(&self, type_name: &str) -> Vec<InstanceRef> {
        let wanted = self
            .catalog
            .class(type_name)
            .map_or_else(|| type_name.trim().to_owned(), |c| c.name.clone());
        let mut out: Vec<InstanceRef> = self
            .instances
            .iter()
            .filter(|(t, _)| t.eq_ignore_ascii_case(&wanted))
            .flat_map(|(_, v)| v.iter().cloned())
            .collect();
        // Globals that point at an object of this type (singletons).
        for id in self
            .catalog
            .ids
            .iter()
            .filter(|i| i.kind == ExplorerIdKind::Data)
        {
            let Some(at) = id.value else { continue };
            let Some(ptr) = self.read_u64(at).filter(|p| *p != 0) else {
                continue;
            };
            let Some(vt) = self.read_u64(ptr) else {
                continue;
            };
            if self
                .catalog
                .type_of_vtable(vt)
                .is_some_and(|n| n.eq_ignore_ascii_case(&wanted))
                && !out.iter().any(|r| r.address == ptr)
            {
                out.push(InstanceRef {
                    address: ptr,
                    via: id.name.clone(),
                });
            }
        }
        out
    }

    fn inspect(&self, target: &str) -> Result<ObjectView, String> {
        let memory = self
            .memory
            .as_ref()
            .ok_or("live objects can only be inspected in the running game or the mock")?;
        let (address, _via) = self.object_address(target)?;
        // Read as much as is mapped, shrinking toward one word.
        let mut len = DEFAULT_INSPECT_BYTES.min(MAX_INSPECT_BYTES);
        let bytes = loop {
            let mut buf = vec![0u8; len];
            match memory.read(address, &mut buf) {
                Ok(()) => break buf,
                Err(e) if len <= 8 => return Err(e),
                Err(_) => len /= 2,
            }
        };
        let word = |o: usize| {
            let mut q = [0u8; 8];
            q.copy_from_slice(&bytes[o..o + 8]);
            u64::from_le_bytes(q)
        };
        let type_name = self.catalog.type_of_vtable(word(0)).map(str::to_owned);
        let fields = type_name.as_deref().map_or_else(Vec::new, |t| {
            self.catalog
                .fields_of(t)
                .into_iter()
                .map(|field| {
                    let value = match field.offset {
                        None => Err("offset did not resolve on this build".to_owned()),
                        Some(off) => {
                            let size = field.value_type.size();
                            let start = off as usize;
                            let mut tmp = vec![0u8; size];
                            let slice = if start + size <= bytes.len() {
                                Some(&bytes[start..start + size])
                            } else if memory.read(address + u64::from(off), &mut tmp).is_ok() {
                                Some(&tmp[..])
                            } else {
                                None
                            };
                            slice
                                .and_then(|s| field.value_type.decode(s))
                                .ok_or_else(|| format!("cannot read +0x{off:X}"))
                        }
                    };
                    FieldReading { field, value }
                })
                .collect()
        });
        let words = (0..bytes.len() / 8)
            .map(|i| {
                let raw = word(i * 8);
                WordReading {
                    offset: (i * 8) as u32,
                    raw,
                    hint: self.hint(raw, (i * 8) as u32),
                }
            })
            .collect();
        Ok(ObjectView {
            address,
            type_name,
            fields,
            words,
        })
    }
}

/// Builds an explorer over the mock game ([`crate::mockworld::MockWorld`]).
#[must_use]
pub fn mock_explorer(world: Arc<crate::mockworld::MockWorld>) -> CatalogExplorer {
    let mapped = world.image_mapped();
    let image = PeImage::from_mapped(&mapped, world.load_base()).expect("mock image parses");
    let table = crate::mockworld::MockWorld::table();
    let res = crate::resolver::resolve(&table, "mock", &image, &Default::default());
    let catalog = Catalog::build(
        "mock game",
        Some(&image),
        world.load_base(),
        Some(&table),
        Some(&res),
        &|_| None,
    );
    let instances = world.instances();
    CatalogExplorer::new(Arc::new(catalog), Some(world as Arc<dyn MemoryAccess>))
        .with_instances(instances, "mock")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mockworld::{MockWorld, INVENTORY_ADDRESS, NPC_ADDRESS, PLAYER_ADDRESS};
    use fablex_bridge_api::FieldValue;

    fn explorer() -> CatalogExplorer {
        mock_explorer(Arc::new(MockWorld::new(0, 0)))
    }

    #[test]
    fn types_filter_and_detail() {
        let ex = explorer();
        assert_eq!(ex.types("").len(), 4);
        let chars: Vec<String> = ex.types("char").into_iter().map(|t| t.name).collect();
        assert_eq!(chars, ["game::Character", "game::PlayerCharacter"]);
        let d = ex.type_detail("game::PlayerCharacter").unwrap();
        assert_eq!(d.bases, ["game::Character", "game::Actor"]);
        assert_eq!(d.summary.slot_count, 3);
        assert_eq!(d.slots[2].ids, ["character.apply_damage"]);
        let field_ids: Vec<&str> = d.fields.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            field_ids,
            [
                "actor.position_x",
                "character.health",
                "character.max_health",
                "player.gold",
                "player.inventory"
            ]
        );
        assert!(d.ids.contains(&"player.gold".to_owned()));
        // Decorated names work too, and a missing type is None.
        assert!(ex.type_detail(".?AVInventory@@").is_some());
        assert!(ex.type_detail("Nope").is_none());
    }

    #[test]
    fn ids_show_kind_state_and_owner() {
        let ex = explorer();
        let ids = ex.ids("health");
        assert_eq!(ids.len(), 2);
        let h = &ids[0];
        assert_eq!(h.name, "character.health");
        assert_eq!(h.kind, ExplorerIdKind::FieldOffset);
        assert_eq!(h.value, Some(0x130));
        assert_eq!(h.source.as_deref(), Some("scan"));
        assert_eq!(h.owner_type.as_deref(), Some("game::Character"));
    }

    #[test]
    fn inspect_by_address_and_by_singleton() {
        let ex = explorer();
        let v = ex.inspect("world.player_singleton").unwrap();
        assert_eq!(v.address, PLAYER_ADDRESS);
        assert_eq!(v.type_name.as_deref(), Some("game::PlayerCharacter"));
        let health = v
            .fields
            .iter()
            .find(|f| f.field.id == "character.health")
            .unwrap();
        assert_eq!(health.value, Ok(FieldValue::Float(100.0)));
        let gold = v
            .fields
            .iter()
            .find(|f| f.field.id == "player.gold")
            .unwrap();
        assert_eq!(gold.value, Ok(FieldValue::Int(250)));
        assert!(v.words[0]
            .hint
            .starts_with("vtable of game::PlayerCharacter"));
        // The inventory pointer is past the first 0x100 bytes, so it is read separately.
        let inv = v
            .fields
            .iter()
            .find(|f| f.field.id == "player.inventory")
            .unwrap();
        assert_eq!(inv.value, Ok(FieldValue::Int(INVENTORY_ADDRESS as i64)));

        let npc = ex.inspect(&format!("0x{NPC_ADDRESS:X}")).unwrap();
        assert_eq!(npc.type_name.as_deref(), Some("game::Character"));
        assert!(npc.fields.iter().all(|f| f.field.id != "player.gold"));

        assert!(ex
            .inspect("character.health")
            .unwrap_err()
            .contains("field_offset"));
        assert!(ex.inspect("0x10").is_err());
    }

    #[test]
    fn instances_come_from_the_mock_and_from_singletons() {
        let ex = explorer();
        let p = ex.instances("PlayerCharacter");
        assert!(p.is_empty(), "readable names must match fully: {p:?}");
        let p = ex.instances("game::PlayerCharacter");
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(p[0].address, PLAYER_ADDRESS);
        let inv = ex.instances(".?AVInventory@@");
        assert_eq!(inv[0].address, INVENTORY_ADDRESS);
    }

    #[test]
    fn catalog_without_image_still_lists_ids_and_field_owners() {
        let table = MockWorld::table();
        let cat = Catalog::build("table only", None, 0, Some(&table), None, &|_| None);
        let ex = CatalogExplorer::new(Arc::new(cat), None);
        assert!(ex.types("").is_empty());
        let ids = ex.ids("");
        assert!(ids.iter().all(|i| !i.resolved && i.error.is_some()));
        let d = ex.type_detail("game::Character").unwrap();
        assert_eq!(d.fields.len(), 2);
        assert!(ex.inspect("0x1000").is_err());
    }
}

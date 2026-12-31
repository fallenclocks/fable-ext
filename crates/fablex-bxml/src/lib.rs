//! Adapter between `fablex_formats::bxml::BxmlDocument` and `fablex_scene::DataDocument`.
//!
//! This crate exists so `fablex-scene` stays independent of `fablex-formats` while both
//! the CLI and the in-game runtime (`fablex-stage`) share one conversion.
//!
//! Shipped `.bxml` files store every attribute as text. Reading infers a lossless typed view
//! with [`TypedValue::infer_from_attr_string`], so patches can do arithmetic on numeric fields,
//! and writing prints values back with [`TypedValue::to_attr_string`]. Untouched values
//! reproduce their original text exactly.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::{BTreeMap, HashMap};

use fablex_formats::bxml::BxmlAttribute;
use fablex_formats::{BxmlDocument, BxmlNode, FormatError};
use fablex_scene::check::{AuthoredBase, BaseFile};
use fablex_scene::{DataDocument, DataNode, NodeOrigin, TypedValue};

pub mod game_files;
pub mod patch_gen;
pub mod slt_target;
pub mod str_target;
pub mod text_xml;
pub use patch_gen::{
    synthesize_bxml_patch, synthesize_data_patch, synthesize_str_patch, NumericDiffMode,
    PatchGenError, PatchGenOptions, PatchGenOutcome,
};
pub use slt_target::patch_plan_to_slt_plan;
pub use str_target::StrTableTarget;
pub use text_xml::TextXml;

/// Checks mod-authored BXML layers with the same codec for the CLI and runtime.
#[must_use]
pub fn check_mods_dir(
    mods_dir: &std::path::Path,
    opts: &fablex_scene::SceneCheckOptions,
) -> fablex_scene::SceneCheckOutcome {
    check_mods_dir_with_discovery(mods_dir, opts, |_| {})
}

/// Checks authored BXML and `.str` layers and reports installed candidates before load-order filtering.
#[must_use]
pub fn check_mods_dir_with_discovery(
    mods_dir: &std::path::Path,
    opts: &fablex_scene::SceneCheckOptions,
    observe: impl FnOnce(fablex_scene::solver::DiscoveredOwners),
) -> fablex_scene::SceneCheckOutcome {
    fablex_scene::check::check_with_discovery(
        mods_dir,
        opts,
        |target, file| {
            let lower = target.to_ascii_lowercase();
            let (kind, decode): (_, Decoder) = if lower.ends_with(".bxml") {
                ("BXML", decode_bxml_asset)
            } else if lower.ends_with(".xml") {
                ("XML", decode_xml_asset)
            } else if lower.ends_with(".str") {
                ("STR", decode_str_asset)
            } else {
                return None;
            };
            Some(match file {
                BaseFile::Mod(path) => {
                    read_regular_mod_asset(mods_dir, path, kind).and_then(|bytes| decode(&bytes))
                }
                BaseFile::Game(bytes) => decode(bytes),
            })
        },
        observe,
    )
}

type Decoder = fn(&[u8]) -> Result<AuthoredBase, String>;

fn read_regular_mod_asset(
    mods_dir: &std::path::Path,
    path: &std::path::Path,
    kind_label: &str,
) -> Result<Vec<u8>, String> {
    // A linked assets/ root could otherwise turn an external file into a cache input.
    // Discovery canonicalizes the root for single-mod checks such as `fablex check .`.
    let mut current = if path.starts_with(mods_dir) {
        mods_dir.to_owned()
    } else {
        mods_dir.canonicalize().map_err(|e| e.to_string())?
    };
    let relative = path.strip_prefix(&current).map_err(|e| e.to_string())?;
    for component in relative.components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return Err("Asset is outside the mod directory".into());
        }
        current.push(component);
        let meta = current.symlink_metadata().map_err(|e| e.to_string())?;
        #[cfg(windows)]
        let linked = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
        #[cfg(not(windows))]
        let linked = meta.is_symlink();
        if linked {
            return Err("Cannot patch an asset through a link or junction".into());
        }
    }
    // Use the same per-file budget as archive extraction, including if the file grows.
    use std::io::Read;
    const LIMIT: u64 = fablex_formats::DEFAULT_MAX_ZIP_ENTRY_BYTES as u64;
    let metadata = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(format!(
            "Expected a regular {kind_label} file of at most {LIMIT} bytes"
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err(format!("{kind_label} input exceeds {LIMIT} bytes"));
    }
    Ok(bytes)
}

/// Forza Horizon 6 has both kinds of XML under the extension `.xml`.
fn decode_xml_asset(bytes: &[u8]) -> Result<AuthoredBase, String> {
    if bytes.starts_with(&fablex_formats::bxml::BXML_MAGIC) {
        return decode_bxml_asset(bytes);
    }
    if !TextXml::is_likely(bytes) {
        return Err("it holds neither XML text nor binary XML, so it may be encrypted".to_owned());
    }
    let base = TextXml::parse(bytes)?;
    Ok(AuthoredBase {
        document: base.to_data_document(),
        encode: Box::new(move |doc| base.patched(doc)),
    })
}

fn decode_bxml_asset(bytes: &[u8]) -> Result<AuthoredBase, String> {
    if TextXml::is_likely(bytes) {
        return Err(
            "it is plain XML text, and a .bxml file must hold binary XML. Replace the whole file"
                .to_owned(),
        );
    }
    let base = BxmlDocument::from_bytes(bytes).map_err(|e| e.to_string())?;
    Ok(AuthoredBase {
        document: bxml_to_data_document(&base).map_err(|e| e.to_string())?,
        encode: Box::new(move |doc| {
            data_to_bxml_document_with_base(doc, Some(&base))
                .and_then(|out| out.to_bytes())
                .map_err(|e| e.to_string())
        }),
    })
}

fn decode_str_asset(bytes: &[u8]) -> Result<AuthoredBase, String> {
    let base = fablex_formats::StrTable::from_bytes(bytes).map_err(|e| e.to_string())?;
    if let Some(name) = fablex_formats::named_table_name(bytes) {
        return decode_named_table(name.to_owned(), &base);
    }
    let encoding = match base.dialect {
        fablex_formats::StrFormatKind::FstrUtf8 => fablex_formats::StrEncoding::Utf8,
        fablex_formats::StrFormatKind::FstrUtf16Le => fablex_formats::StrEncoding::Utf16Le,
        other => {
            return Err(format!(
                "Patching a .str file supports canonical FSTR tables; got {other:?}"
            ))
        }
    };
    let document = str_table_to_data_document(&base);
    Ok(AuthoredBase {
        document,
        encode: Box::new(move |doc| {
            data_to_str_table(doc, encoding)
                .and_then(|tbl| tbl.to_bytes(encoding).map_err(|e| e.to_string()))
        }),
    })
}

/// A table in the game's own format. Texts can change and entries can go. A new entry needs a hash
/// that only the game can compute.
fn decode_named_table(
    name: String,
    base: &fablex_formats::StrTable,
) -> Result<AuthoredBase, String> {
    let mut hashes = std::collections::HashMap::new();
    for entry in &base.entries {
        let key = entry.key.as_ref().ok_or("the table has no keys")?;
        if hashes.insert(key.clone(), entry.key_hash).is_some() {
            return Err(format!("the key '{key}' occurs twice"));
        }
    }
    Ok(AuthoredBase {
        document: str_table_to_data_document(base),
        encode: Box::new(move |doc| {
            let mut table = data_to_str_table(doc, fablex_formats::StrEncoding::Utf8)?;
            for entry in &mut table.entries {
                let key = entry.key.as_deref().unwrap_or_default();
                entry.key_hash = *hashes.get(key).ok_or_else(|| {
                    format!("'{key}' is not in the game's table, and FableExt cannot add new texts to it")
                })?;
            }
            fablex_formats::encode_named_table(&name, &table.entries).map_err(|e| e.to_string())
        }),
    })
}

/// Converts a [`fablex_formats::StrTable`] into a `Strings/String[@id='...']/@text` [`DataDocument`].
#[must_use]
pub fn str_table_to_data_document(table: &fablex_formats::StrTable) -> DataDocument {
    let mut root = DataNode::new("Strings");
    for entry in &table.entries {
        let key = entry
            .key
            .clone()
            .unwrap_or_else(|| format!("0x{:016x}", entry.key_hash));
        let mut node = DataNode::new("String");
        node.attributes
            .insert("id".to_owned(), TypedValue::String(key));
        node.attributes
            .insert("text".to_owned(), TypedValue::String(entry.value.clone()));
        root.children.push(node);
    }
    DataDocument::new(root)
}

/// Converts a `Strings/String[@id='...']/@text` [`DataDocument`] back into a canonical `FSTR` [`fablex_formats::StrTable`].
pub fn data_to_str_table(
    doc: &DataDocument,
    encoding: fablex_formats::StrEncoding,
) -> Result<fablex_formats::StrTable, String> {
    if doc.root.tag != "Strings" {
        return Err(format!(
            "expected 'Strings' root element for .str table, found '{}'",
            doc.root.tag
        ));
    }
    let mut entries = Vec::with_capacity(doc.root.children.len());
    for child in &doc.root.children {
        if child.tag != "String" {
            return Err(format!(
                "expected 'String' entry inside .str table, found '{}'",
                child.tag
            ));
        }
        let id = match child.attributes.get("id") {
            Some(TypedValue::String(s)) => s.clone(),
            _ => return Err("String entry missing string '@id' attribute".to_owned()),
        };
        let text = match child.attributes.get("text") {
            Some(TypedValue::String(s)) => s.clone(),
            _ => {
                return Err(format!(
                    "String[@id='{id}'] missing string '@text' attribute"
                ))
            }
        };
        entries.push(fablex_formats::StrEntry {
            key_hash: fablex_scene::fnv1a64(&id),
            key: Some(id),
            value: text,
        });
    }
    let dialect = match encoding {
        fablex_formats::StrEncoding::Utf8 => fablex_formats::StrFormatKind::FstrUtf8,
        fablex_formats::StrEncoding::Utf16Le => fablex_formats::StrFormatKind::FstrUtf16Le,
    };
    Ok(fablex_formats::StrTable {
        dialect,
        version: fablex_formats::str_table::FSTR_VERSION,
        entries,
    })
}

/// Encodes a `Strings/String[@id='...']/@text` [`DataDocument`] directly into canonical UTF-8
/// `FSTR` `.str` bytes without requiring callers to depend on `fablex-formats`.
pub fn encode_str_table_utf8(doc: &DataDocument) -> Result<Vec<u8>, String> {
    data_to_str_table(doc, fablex_formats::StrEncoding::Utf8).and_then(|tbl| {
        tbl.to_bytes(fablex_formats::StrEncoding::Utf8)
            .map_err(|e| e.to_string())
    })
}

/// Decodes raw `.str` bytes into a `Strings/String[@id='...']/@text` [`DataDocument`].
pub fn decode_str_table_bytes(bytes: &[u8]) -> Result<DataDocument, String> {
    let tbl = fablex_formats::StrTable::from_bytes(bytes).map_err(|e| e.to_string())?;
    Ok(str_table_to_data_document(&tbl))
}

/// Converts a [`BxmlDocument`] into an engine-agnostic [`DataDocument`] iteratively.
pub fn bxml_to_data_document(doc: &BxmlDocument) -> Result<DataDocument, FormatError> {
    Ok(DataDocument {
        version: u16::from(doc.version),
        root: bxml_node_to_data_node(&doc.root),
    })
}

/// Converts a [`DataDocument`] into a new [`BxmlDocument`] (version 2, default root flag).
///
/// Attributes come out in name order. Use [`data_to_bxml_document_with_base`] when the
/// document was patched from a shipped file, to keep that file's layout.
pub fn data_to_bxml_document(doc: &DataDocument) -> Result<BxmlDocument, FormatError> {
    data_to_bxml_document_with_base(doc, None)
}

/// Converts a [`DataDocument`] back into a [`BxmlDocument`], keeping the layout of `base`.
///
/// From `base` this keeps the version byte, root flag, string-table order and unknown flag
/// bits, and the attribute order of every node that still sits at the same position with the
/// same tag. New attributes go after the original ones in name order.
pub fn data_to_bxml_document_with_base(
    doc: &DataDocument,
    base: Option<&BxmlDocument>,
) -> Result<BxmlDocument, FormatError> {
    let root = data_node_to_bxml_node(&doc.root, base.map(|b| &b.root))?;
    let mut out = BxmlDocument::new(root);
    if let Some(base) = base {
        out.version = base.version;
        out.root_flag = base.root_flag;
        out.string_order = base.string_order.clone();
    }
    // With no base, `out` keeps `BxmlDocument::new`'s defaults (version 2, as FH5 ships).
    // `DataDocument::version` is the patch model's own version, not the container's.
    Ok(out)
}

fn bxml_node_to_data_node(root: &BxmlNode) -> DataNode {
    struct Frame<'a> {
        source: &'a BxmlNode,
        pending_children: std::slice::Iter<'a, BxmlNode>,
        built_children: Vec<DataNode>,
    }

    fn make(node: &BxmlNode) -> Frame<'_> {
        Frame {
            source: node,
            pending_children: node.children.iter(),
            built_children: Vec::with_capacity(node.children.len()),
        }
    }

    let mut stack = vec![make(root)];
    loop {
        let next_child = stack
            .last_mut()
            .expect("stack non-empty")
            .pending_children
            .next();
        if let Some(child) = next_child {
            stack.push(make(child));
            continue;
        }

        let done = stack.pop().expect("stack non-empty");
        let attributes: BTreeMap<String, TypedValue> = done
            .source
            .attributes
            .iter()
            .map(|a| (a.name.clone(), TypedValue::infer_from_attr_string(&a.value)))
            .collect();
        let built = DataNode {
            tag: done.source.tag.clone(),
            attributes,
            children: done.built_children,
            origin: NodeOrigin::default(),
        };
        match stack.last_mut() {
            Some(parent) => parent.built_children.push(built),
            None => return built,
        }
    }
}

/// Identity of a child among its siblings: tag, its `id`/`name` key when present, and the
/// occurrence number among siblings sharing that tag and key. This mirrors the keyed paths
/// patches use, so inserting or removing a sibling does not shift the pairing.
type ChildKey = (String, Option<KeyAttr>, usize);

/// The key attribute's name and normalized value.
type KeyAttr = (&'static str, String);

const KEY_ATTRS: [&str; 2] = ["id", "name"];

/// Normalizes key text the same way on both sides, so `"1e3"` in the base and `F32(1000)` in
/// the patched tree compare equal.
fn normalized_key_text(value: &TypedValue) -> Option<String> {
    value.to_attr_string()
}

fn child_keys<T>(
    children: &[T],
    tag: impl Fn(&T) -> &str,
    key: impl Fn(&T) -> Option<KeyAttr>,
) -> Vec<ChildKey> {
    let mut seen: HashMap<(String, Option<KeyAttr>), usize> = HashMap::new();
    children
        .iter()
        .map(|c| {
            let ident = (tag(c).to_owned(), key(c));
            let occ = seen.entry(ident.clone()).or_insert(0);
            let out = (ident.0, ident.1, *occ);
            *occ += 1;
            out
        })
        .collect()
}

fn base_child_key(node: &BxmlNode) -> Option<KeyAttr> {
    KEY_ATTRS.into_iter().find_map(|k| {
        node.attr(k).and_then(|v| {
            normalized_key_text(&TypedValue::infer_from_attr_string(v)).map(|t| (k, t))
        })
    })
}

fn data_child_key(node: &DataNode) -> Option<KeyAttr> {
    KEY_ATTRS.into_iter().find_map(|k| {
        node.attributes
            .get(k)
            .and_then(normalized_key_text)
            .map(|t| (k, t))
    })
}

/// Pairs each patched child with the base child it came from, by key rather than position.
fn pair_children<'a>(source: &DataNode, base: Option<&'a BxmlNode>) -> Vec<Option<&'a BxmlNode>> {
    let Some(base) = base else {
        return vec![None; source.children.len()];
    };
    let base_keys = child_keys(&base.children, |n| n.tag.as_str(), base_child_key);
    let mut by_key: HashMap<ChildKey, &'a BxmlNode> =
        base_keys.into_iter().zip(base.children.iter()).collect();
    child_keys(&source.children, |n| n.tag.as_str(), data_child_key)
        .into_iter()
        .map(|k| by_key.remove(&k))
        .collect()
}

fn data_node_to_bxml_node(
    root: &DataNode,
    base_root: Option<&BxmlNode>,
) -> Result<BxmlNode, FormatError> {
    struct Frame<'a> {
        source: &'a DataNode,
        base: Option<&'a BxmlNode>,
        child_bases: Vec<Option<&'a BxmlNode>>,
        next_index: usize,
        built_children: Vec<BxmlNode>,
    }

    fn frame<'a>(source: &'a DataNode, base: Option<&'a BxmlNode>) -> Frame<'a> {
        Frame {
            source,
            base,
            child_bases: pair_children(source, base),
            next_index: 0,
            built_children: Vec::with_capacity(source.children.len()),
        }
    }

    let base_root = base_root.filter(|b| b.tag == root.tag);
    let mut stack = vec![frame(root, base_root)];

    loop {
        let top = stack.last_mut().expect("stack non-empty");
        if let Some(child) = top.source.children.get(top.next_index) {
            let child_base = top.child_bases[top.next_index];
            top.next_index += 1;
            stack.push(frame(child, child_base));
            continue;
        }

        let done = stack.pop().expect("stack non-empty");
        let mut node = BxmlNode::new(done.source.tag.clone());
        node.attributes = ordered_attributes(&done.source.attributes, done.base)?;
        node.extra_flags = done.base.map_or(0, |b| b.extra_flags);
        node.children = done.built_children;
        match stack.last_mut() {
            Some(parent) => parent.built_children.push(node),
            None => return Ok(node),
        }
    }
}

fn ordered_attributes(
    attrs: &BTreeMap<String, TypedValue>,
    base: Option<&BxmlNode>,
) -> Result<Vec<BxmlAttribute>, FormatError> {
    let to_attr = |name: &str, value: &TypedValue| -> Result<BxmlAttribute, FormatError> {
        let text = value
            .to_attr_string()
            .ok_or_else(|| FormatError::CorruptArchive {
                context: "bxml_adapter.value",
                detail: format!("NaN value in attribute '{name}'"),
            })?;
        Ok(BxmlAttribute::new(name, text))
    };

    let mut out = Vec::with_capacity(attrs.len());
    if let Some(base) = base {
        for original in &base.attributes {
            if let Some(value) = attrs.get(&original.name) {
                // Unchanged values keep the shipped text exactly (`"1.0"` stays `"1.0"`).
                if TypedValue::infer_from_attr_string(&original.value) == *value {
                    out.push(original.clone());
                } else {
                    out.push(to_attr(&original.name, value)?);
                }
            }
        }
    }
    for (name, value) in attrs {
        let already = base.is_some_and(|b| b.attributes.iter().any(|a| &a.name == name));
        if !already {
            out.push(to_attr(name, value)?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped_like() -> BxmlDocument {
        let root = BxmlNode::new("Items").with_child(
            BxmlNode::new("Item")
                .with_attr("id", "iron_sword")
                .with_attr("price", "120")
                .with_attr("weight", "2.50")
                .with_attr("crit", "0.1")
                .with_attr("tradeable", "true"),
        );
        let bytes = BxmlDocument::new(root).to_bytes().unwrap();
        BxmlDocument::from_bytes(&bytes).unwrap()
    }

    #[test]
    fn infers_lossless_types() {
        let data = bxml_to_data_document(&shipped_like()).unwrap();
        let item = &data.root.children[0];
        assert_eq!(item.attributes["price"], TypedValue::I32(120));
        assert_eq!(item.attributes["crit"], TypedValue::F32(0.1));
        assert_eq!(item.attributes["tradeable"], TypedValue::Bool(true));
        // Decimals are numeric even when they would print differently.
        assert_eq!(item.attributes["weight"], TypedValue::F32(2.5));
        assert_eq!(
            item.attributes["id"],
            TypedValue::String("iron_sword".to_owned())
        );
    }

    #[test]
    fn unchanged_decimals_keep_their_text_and_changed_ones_are_rewritten() {
        let base = shipped_like();
        let mut data = bxml_to_data_document(&base).unwrap();
        let back = data_to_bxml_document_with_base(&data, Some(&base)).unwrap();
        assert_eq!(back.root.children[0].attr("weight"), Some("2.50"));

        data.root.children[0]
            .attributes
            .insert("weight".to_owned(), TypedValue::F32(5.0));
        let back = data_to_bxml_document_with_base(&data, Some(&base)).unwrap();
        assert_eq!(back.root.children[0].attr("weight"), Some("5"));
    }

    #[test]
    fn removing_a_sibling_does_not_shift_base_pairing() {
        // Item a carries an unknown flag bit and a distinctive attribute order.
        let mut a = BxmlNode::new("Item")
            .with_attr("price", "1")
            .with_attr("id", "a");
        a.extra_flags = 0x10;
        let b = BxmlNode::new("Item")
            .with_attr("id", "b")
            .with_attr("price", "2");
        let shop = BxmlNode::new("Shop").with_child(a).with_child(b);
        let bytes = BxmlDocument::new(shop).to_bytes().unwrap();
        let base = BxmlDocument::from_bytes(&bytes).unwrap();

        let mut data = bxml_to_data_document(&base).unwrap();
        data.root.children.remove(0);
        let back = data_to_bxml_document_with_base(&data, Some(&base)).unwrap();
        let only = &back.root.children[0];
        assert_eq!(only.attr("id"), Some("b"));
        assert_eq!(only.extra_flags, 0, "must not inherit a's flags");
        let names: Vec<&str> = only.attributes.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["id", "price"], "must keep b's own attribute order");
    }

    #[test]
    fn inserted_sibling_gets_no_base_and_later_siblings_keep_theirs() {
        let mut b = BxmlNode::new("Item").with_attr("id", "b");
        b.extra_flags = 0x20;
        let base_doc = BxmlDocument::new(
            BxmlNode::new("Shop")
                .with_child(BxmlNode::new("Item").with_attr("id", "a"))
                .with_child(b),
        );
        let base = BxmlDocument::from_bytes(&base_doc.to_bytes().unwrap()).unwrap();
        let mut data = bxml_to_data_document(&base).unwrap();
        let mut new_item = DataNode::new("Item");
        new_item
            .attributes
            .insert("id".to_owned(), TypedValue::String("new".to_owned()));
        data.root.children.insert(1, new_item);
        let back = data_to_bxml_document_with_base(&data, Some(&base)).unwrap();
        assert_eq!(back.root.children[1].extra_flags, 0);
        assert_eq!(back.root.children[2].attr("id"), Some("b"));
        assert_eq!(back.root.children[2].extra_flags, 0x20);
    }

    #[test]
    fn no_base_writes_the_shipped_default_version() {
        let data = DataDocument::new(DataNode::new("R"));
        assert_eq!(data.version, 1);
        let out = data_to_bxml_document(&data).unwrap();
        assert_eq!(out.version, fablex_formats::bxml::BXML_DEFAULT_VERSION);
    }

    #[test]
    fn unchanged_round_trip_with_base_is_byte_identical() {
        let base = shipped_like();
        let data = bxml_to_data_document(&base).unwrap();
        let back = data_to_bxml_document_with_base(&data, Some(&base)).unwrap();
        assert_eq!(back.to_bytes().unwrap(), base.to_bytes().unwrap());
    }

    #[test]
    fn patched_value_keeps_attribute_order() {
        let base = shipped_like();
        let mut data = bxml_to_data_document(&base).unwrap();
        let item = &mut data.root.children[0];
        item.attributes
            .insert("price".to_owned(), TypedValue::I32(150));
        item.attributes
            .insert("enchant".to_owned(), TypedValue::String("fire".to_owned()));
        let back = data_to_bxml_document_with_base(&data, Some(&base)).unwrap();
        let names: Vec<&str> = back.root.children[0]
            .attributes
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["id", "price", "weight", "crit", "tradeable", "enchant"]
        );
        assert_eq!(back.root.children[0].attr("price"), Some("150"));
    }

    #[test]
    fn nan_is_rejected() {
        let mut node = DataNode::new("R");
        node.attributes
            .insert("x".to_owned(), TypedValue::F32(f32::NAN));
        assert!(data_to_bxml_document(&DataDocument::new(node)).is_err());
    }

    #[test]
    fn str_table_round_trips_utf8_and_utf16le_through_data_document() {
        use fablex_formats::{StrEncoding, StrEntry, StrFormatKind, StrTable};

        let utf8_table = StrTable {
            dialect: StrFormatKind::FstrUtf8,
            version: fablex_formats::str_table::FSTR_VERSION,
            entries: vec![
                StrEntry {
                    key_hash: fablex_scene::fnv1a64("ui.hero_title"),
                    key: Some("ui.hero_title".to_owned()),
                    value: "Hero of Bowerstone".to_owned(),
                },
                StrEntry {
                    key_hash: fablex_scene::fnv1a64("item.guild_seal"),
                    key: Some("item.guild_seal".to_owned()),
                    value: "Guild Seal".to_owned(),
                },
            ],
        };

        let data = str_table_to_data_document(&utf8_table);
        assert_eq!(data.root.tag, "Strings");
        assert_eq!(data.root.children.len(), 2);
        assert_eq!(data.root.children[0].tag, "String");
        assert_eq!(
            data.root.children[0].attributes.get("id"),
            Some(&TypedValue::String("ui.hero_title".to_owned()))
        );
        assert_eq!(
            data.root.children[0].attributes.get("text"),
            Some(&TypedValue::String("Hero of Bowerstone".to_owned()))
        );

        let rebuilt = data_to_str_table(&data, StrEncoding::Utf8).expect("encode utf8 str");
        assert_eq!(rebuilt.dialect, StrFormatKind::FstrUtf8);
        assert_eq!(rebuilt.entries, utf8_table.entries);

        let rebuilt16 = data_to_str_table(&data, StrEncoding::Utf16Le).expect("encode utf16le str");
        assert_eq!(rebuilt16.dialect, StrFormatKind::FstrUtf16Le);
        let bytes16 = rebuilt16
            .to_bytes(StrEncoding::Utf16Le)
            .expect("serialize utf16le");
        let parsed16 = StrTable::from_bytes(&bytes16).expect("parse utf16le");
        assert_eq!(parsed16.dialect, StrFormatKind::FstrUtf16Le);
        assert_eq!(parsed16.entries, utf8_table.entries);
    }

    #[test]
    fn check_mods_dir_patches_authored_str_file() {
        use fablex_formats::{StrEncoding, StrEntry, StrFormatKind, StrTable};

        let root =
            std::env::temp_dir().join(format!("fablex_bxml_str_patch_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mod_dir = root.join("locale_mod");
        std::fs::create_dir_all(mod_dir.join("assets").join("text")).unwrap();
        std::fs::create_dir_all(mod_dir.join("patches")).unwrap();

        std::fs::write(
            mod_dir.join("manifest.json"),
            r#"{
              "schema_version": 1,
              "mod_id": "locale_mod",
              "name": "Locale Mod",
              "version": "1.0.0",
              "tiers": {
                "patches": ["patches/rename.patch.json"],
                "assets": true
              }
            }"#,
        )
        .unwrap();

        let base = StrTable {
            dialect: StrFormatKind::FstrUtf8,
            version: fablex_formats::str_table::FSTR_VERSION,
            entries: vec![StrEntry {
                key_hash: fablex_scene::fnv1a64("title.default"),
                key: Some("title.default".to_owned()),
                value: "Chicken Chaser".to_owned(),
            }],
        };
        std::fs::write(
            mod_dir.join("assets").join("text").join("en.str"),
            base.to_bytes(StrEncoding::Utf8).unwrap(),
        )
        .unwrap();

        std::fs::write(
            mod_dir.join("patches").join("rename.patch.json"),
            r#"{
              "schema_version": 1,
              "target": "text/en.str",
              "operations": [
                {
                  "op": "set",
                  "path": "Strings/String[@id='title.default']/@text",
                  "value": "Arseface"
                }
              ]
            }"#,
        )
        .unwrap();

        let outcome = check_mods_dir(&root, &fablex_scene::SceneCheckOptions::default());
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            outcome.report.ok,
            "diagnostics: {:?}",
            outcome.report.diagnostics
        );
        let (_, patched_doc) = outcome
            .patched_documents
            .iter()
            .find(|(k, _)| k.as_str() == "text/en.str")
            .expect("patched .str document present");
        let parsed = data_to_str_table(patched_doc, StrEncoding::Utf8).expect("valid patched FSTR");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].key.as_deref(), Some("title.default"));
        assert_eq!(parsed.entries[0].value, "Arseface");
        assert!(
            outcome
                .vfs
                .active_overrides()
                .iter()
                .any(|l| l.vpath.as_str() == "text/en.str"),
            "expected patched .str layer mounted in VFS"
        );
    }
}

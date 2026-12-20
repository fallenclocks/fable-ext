//! Adapter between `forzatech_formats::bxml::BxmlDocument` and `fablex_scene::DataDocument`.
//!
//! This crate exists so `fablex-scene` stays independent of `forzatech-formats` while both
//! the CLI and the in-game runtime (`fablex-stage`) share one conversion.
//!
//! Shipped `.bxml` files store every attribute as text. Reading infers a lossless typed view
//! with [`TypedValue::infer_from_attr_string`], so patches can do arithmetic on numeric fields,
//! and writing prints values back with [`TypedValue::to_attr_string`]. Untouched values
//! reproduce their original text exactly.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::{BTreeMap, HashMap};

use fablex_scene::{DataDocument, DataNode, TypedValue};
use forzatech_formats::bxml::BxmlAttribute;
use forzatech_formats::{BxmlDocument, BxmlNode, FormatError};

pub mod patch_gen;
pub mod slt_target;
pub mod str_target;
pub use patch_gen::{
    synthesize_bxml_patch, synthesize_data_patch, synthesize_str_patch, NumericDiffMode,
    PatchGenError, PatchGenOptions, PatchGenOutcome,
};
pub use slt_target::patch_plan_to_slt_plan;
pub use str_target::StrTableTarget;

/// Checks mod-authored BXML layers with the same codec for the CLI and runtime.
#[must_use]
pub fn check_mods_dir(
    mods_dir: &std::path::Path,
    opts: &fablex_scene::SceneCheckOptions,
) -> fablex_scene::SceneCheckOutcome {
    check_mods_dir_with_discovery(mods_dir, opts, |_| {})
}

/// Checks authored BXML layers and reports installed candidates before load-order filtering.
#[must_use]
pub fn check_mods_dir_with_discovery(
    mods_dir: &std::path::Path,
    opts: &fablex_scene::SceneCheckOptions,
    observe: impl FnOnce(fablex_scene::solver::DiscoveredOwners),
) -> fablex_scene::SceneCheckOutcome {
    fablex_scene::check::check_with_discovery(
        mods_dir,
        opts,
        |target, path| {
            target
                .to_ascii_lowercase()
                .ends_with(".bxml")
                .then(|| decode_asset(mods_dir, path))
        },
        observe,
    )
}

fn decode_asset(
    mods_dir: &std::path::Path,
    path: &std::path::Path,
) -> Result<fablex_scene::check::AuthoredBase, String> {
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
    const LIMIT: u64 = forzatech_formats::DEFAULT_MAX_ZIP_ENTRY_BYTES as u64;
    let metadata = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err(format!(
            "Expected a regular BXML file of at most {LIMIT} bytes"
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err(format!("BXML input exceeds {LIMIT} bytes"));
    }
    let base = BxmlDocument::from_bytes(&bytes).map_err(|e| e.to_string())?;
    Ok(fablex_scene::check::AuthoredBase {
        document: bxml_to_data_document(&base).map_err(|e| e.to_string())?,
        encode: Box::new(move |doc| {
            data_to_bxml_document_with_base(doc, Some(&base))
                .and_then(|out| out.to_bytes())
                .map_err(|e| e.to_string())
        }),
    })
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
        assert_eq!(out.version, forzatech_formats::bxml::BXML_DEFAULT_VERSION);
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
}

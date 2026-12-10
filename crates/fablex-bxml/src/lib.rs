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

use std::collections::BTreeMap;

use fablex_scene::{DataDocument, DataNode, TypedValue};
use forzatech_formats::bxml::{BxmlAttribute, BXML_DEFAULT_VERSION, BXML_MAX_VERSION};
use forzatech_formats::{BxmlDocument, BxmlNode, FormatError};

/// Converts a [`BxmlDocument`] into an engine-agnostic [`DataDocument`] iteratively.
pub fn bxml_to_data_document(doc: &BxmlDocument) -> Result<DataDocument, FormatError> {
    Ok(DataDocument {
        version: u16::from(doc.version),
        root: bxml_node_to_data_node(&doc.root),
    })
}

/// Converts a [`DataDocument`] into a new [`BxmlDocument`].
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
    } else {
        out.version = u8::try_from(doc.version)
            .ok()
            .filter(|v| *v <= BXML_MAX_VERSION)
            .unwrap_or(BXML_DEFAULT_VERSION);
    }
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

fn data_node_to_bxml_node(
    root: &DataNode,
    base_root: Option<&BxmlNode>,
) -> Result<BxmlNode, FormatError> {
    struct Frame<'a> {
        source: &'a DataNode,
        base: Option<&'a BxmlNode>,
        next_index: usize,
        built_children: Vec<BxmlNode>,
    }

    let base_root = base_root.filter(|b| b.tag == root.tag);
    let mut stack = vec![Frame {
        source: root,
        base: base_root,
        next_index: 0,
        built_children: Vec::with_capacity(root.children.len()),
    }];

    loop {
        let top = stack.last_mut().expect("stack non-empty");
        if let Some(child) = top.source.children.get(top.next_index) {
            let child_base = top
                .base
                .and_then(|b| b.children.get(top.next_index))
                .filter(|b| b.tag == child.tag);
            top.next_index += 1;
            stack.push(Frame {
                source: child,
                base: child_base,
                next_index: 0,
                built_children: Vec::with_capacity(child.children.len()),
            });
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
                out.push(to_attr(&original.name, value)?);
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
        // "2.50" would print back as "2.5", so it stays text.
        assert_eq!(
            item.attributes["weight"],
            TypedValue::String("2.50".to_owned())
        );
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

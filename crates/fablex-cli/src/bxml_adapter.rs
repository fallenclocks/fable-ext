//! Iterative lossless adapter between `forzatech_formats::bxml::BxmlDocument` and
//! `fablex_scene::DataDocument`.
//!
//! Keeping this bridge in `fablex-cli` (and `forzatech-bridge`) preserves strict workspace
//! layer isolation so `fablex-scene` never depends on `forzatech-formats`.

use std::collections::BTreeMap;

use fablex_scene::{DataDocument, DataNode, TypedValue};
use forzatech_formats::{BxmlDocument, BxmlNode, BxmlValue, FormatError};

/// Converts a [`BxmlDocument`] into an engine-agnostic [`DataDocument`] iteratively.
pub fn bxml_to_data_document(doc: &BxmlDocument) -> Result<DataDocument, FormatError> {
    let root = bxml_node_to_data_node(&doc.root)?;
    Ok(DataDocument {
        version: doc.version,
        root,
    })
}

/// Converts an engine-agnostic [`DataDocument`] back into a [`BxmlDocument`] iteratively.
pub fn data_to_bxml_document(doc: &DataDocument) -> Result<BxmlDocument, FormatError> {
    let root = data_node_to_bxml_node(&doc.root)?;
    Ok(BxmlDocument {
        version: doc.version,
        root,
    })
}

fn bxml_node_to_data_node(root: &BxmlNode) -> Result<DataNode, FormatError> {
    struct Frame<'a> {
        tag: &'a str,
        attributes: BTreeMap<String, TypedValue>,
        pending_children: std::slice::Iter<'a, BxmlNode>,
        built_children: Vec<DataNode>,
    }

    let mut stack = vec![Frame {
        tag: root.tag.as_str(),
        attributes: convert_bxml_attrs(&root.attributes),
        pending_children: root.children.iter(),
        built_children: Vec::with_capacity(root.children.len()),
    }];

    loop {
        let next_child = {
            let top = stack.last_mut().expect("stack non-empty");
            top.pending_children.next()
        };

        if let Some(child) = next_child {
            stack.push(Frame {
                tag: child.tag.as_str(),
                attributes: convert_bxml_attrs(&child.attributes),
                pending_children: child.children.iter(),
                built_children: Vec::with_capacity(child.children.len()),
            });
            continue;
        }

        let done = stack.pop().expect("stack non-empty");
        let built = DataNode {
            tag: done.tag.to_owned(),
            attributes: done.attributes,
            children: done.built_children,
        };
        if let Some(parent) = stack.last_mut() {
            parent.built_children.push(built);
        } else {
            return Ok(built);
        }
    }
}

fn data_node_to_bxml_node(root: &DataNode) -> Result<BxmlNode, FormatError> {
    struct Frame<'a> {
        tag: &'a str,
        attributes: BTreeMap<String, BxmlValue>,
        pending_children: std::slice::Iter<'a, DataNode>,
        built_children: Vec<BxmlNode>,
    }

    let mut stack = vec![Frame {
        tag: root.tag.as_str(),
        attributes: convert_data_attrs(&root.attributes)?,
        pending_children: root.children.iter(),
        built_children: Vec::with_capacity(root.children.len()),
    }];

    loop {
        let next_child = {
            let top = stack.last_mut().expect("stack non-empty");
            top.pending_children.next()
        };

        if let Some(child) = next_child {
            stack.push(Frame {
                tag: child.tag.as_str(),
                attributes: convert_data_attrs(&child.attributes)?,
                pending_children: child.children.iter(),
                built_children: Vec::with_capacity(child.children.len()),
            });
            continue;
        }

        let done = stack.pop().expect("stack non-empty");
        let built = BxmlNode {
            tag: done.tag.to_owned(),
            attributes: done.attributes,
            children: done.built_children,
        };
        if let Some(parent) = stack.last_mut() {
            parent.built_children.push(built);
        } else {
            return Ok(built);
        }
    }
}

fn convert_bxml_attrs(src: &BTreeMap<String, BxmlValue>) -> BTreeMap<String, TypedValue> {
    src.iter()
        .map(|(k, v)| (k.clone(), bxml_to_typed_value(v)))
        .collect()
}

fn convert_data_attrs(
    src: &BTreeMap<String, TypedValue>,
) -> Result<BTreeMap<String, BxmlValue>, FormatError> {
    let mut out = BTreeMap::new();
    for (k, v) in src {
        out.insert(k.clone(), typed_to_bxml_value(k, v)?);
    }
    Ok(out)
}

fn bxml_to_typed_value(val: &BxmlValue) -> TypedValue {
    match val {
        BxmlValue::I32(v) => TypedValue::I32(*v),
        BxmlValue::F32(v) => TypedValue::F32(*v),
        BxmlValue::Bool(v) => TypedValue::Bool(*v),
        BxmlValue::Vec3(v) => TypedValue::Vec3(*v),
        BxmlValue::String(s) => TypedValue::String(s.clone()),
        BxmlValue::Hash(h) => TypedValue::Hash(*h),
    }
}

fn typed_to_bxml_value(key: &str, val: &TypedValue) -> Result<BxmlValue, FormatError> {
    match val {
        TypedValue::I32(v) => Ok(BxmlValue::I32(*v)),
        TypedValue::F32(v) => {
            if v.is_nan() {
                return Err(FormatError::CorruptArchive {
                    context: "bxml_adapter.f32",
                    detail: format!("NaN float in attribute '{key}'"),
                });
            }
            Ok(BxmlValue::F32(*v))
        }
        TypedValue::Bool(v) => Ok(BxmlValue::Bool(*v)),
        TypedValue::Vec3(vec) => {
            if vec.iter().any(|lane| lane.is_nan()) {
                return Err(FormatError::CorruptArchive {
                    context: "bxml_adapter.vec3",
                    detail: format!("NaN component in vec3 attribute '{key}'"),
                });
            }
            Ok(BxmlValue::Vec3(*vec))
        }
        TypedValue::String(s) => Ok(BxmlValue::String(s.clone())),
        TypedValue::Hash(h) => Ok(BxmlValue::Hash(*h)),
    }
}

//! Structured typed binary XML (`.bxml`) reader and deterministic writer.
//!
//! Both [`BxmlDocument::from_bytes`] and [`BxmlDocument::to_bytes`] are strictly iterative
//! (zero recursion) and enforce [`MAX_BXML_DEPTH`] (`256`), guaranteeing immunity against
//! call-stack overflow on deeply nested adversarial inputs.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::FormatError;
use crate::reader::{checked_capacity, ByteReader};

/// Four-byte `.bxml` file magic (`b"BXML"`).
pub const BXML_MAGIC: [u8; 4] = *b"BXML";

/// Supported canonical `.bxml` codec version (`1`).
pub const BXML_VERSION: u16 = 1;

/// Maximum permitted tree nesting depth (root is depth `1`; depth `257` is rejected).
pub const MAX_BXML_DEPTH: usize = 256;

/// Maximum interned strings permitted in a single `.bxml` document.
pub const MAX_BXML_STRINGS: usize = 1_000_000;

/// Maximum total nodes permitted in a single `.bxml` document.
pub const MAX_BXML_NODES: usize = 1_000_000;

/// Maximum attributes permitted on a single `.bxml` node.
pub const MAX_BXML_ATTRS_PER_NODE: usize = 65_535;

const TAG_I32: u8 = 0x01;
const TAG_F32: u8 = 0x02;
const TAG_BOOL: u8 = 0x03;
const TAG_VEC3: u8 = 0x04;
const TAG_STRING: u8 = 0x05;
const TAG_HASH: u8 = 0x06;

/// Typed attribute value stored inside a [`BxmlNode`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum BxmlValue {
    /// 32-bit signed integer.
    I32(i32),
    /// 32-bit IEEE-754 floating-point scalar (non-NaN).
    F32(f32),
    /// Boolean flag.
    Bool(bool),
    /// 3-component IEEE-754 floating-point vector (all lanes non-NaN).
    Vec3([f32; 3]),
    /// Interned UTF-8 string.
    String(String),
    /// 64-bit unsigned identifier hash.
    Hash(u64),
}

/// Element node in a typed `.bxml` tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BxmlNode {
    /// Element tag name.
    pub tag: String,
    /// Ordered map of typed attributes (`BTreeMap` guarantees deterministic serialization).
    pub attributes: BTreeMap<String, BxmlValue>,
    /// Ordered child elements.
    pub children: Vec<BxmlNode>,
}

impl BxmlNode {
    /// Creates an empty node with the given tag name.
    pub fn new(tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            attributes: BTreeMap::new(),
            children: Vec::new(),
        }
    }
}

/// Complete typed `.bxml` document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BxmlDocument {
    /// Format version (currently [`BXML_VERSION`]).
    pub version: u16,
    /// Root element of the document tree.
    pub root: BxmlNode,
}

/// Concise inspection summary for a `.bxml` document (used by `fablex inspect`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BxmlSummary {
    /// Format version number.
    pub version: u16,
    /// Root element tag name.
    pub root_tag: String,
    /// Total number of element nodes in the tree.
    pub node_count: usize,
    /// Total number of attributes across all nodes.
    pub attribute_count: usize,
    /// Maximum nesting depth observed (`1` for a single root node).
    pub max_depth: usize,
    /// Total byte length of the inspected input buffer.
    pub total_bytes: usize,
}

impl BxmlDocument {
    /// Creates a new version-1 `.bxml` document with the given root node.
    pub fn new(root: BxmlNode) -> Self {
        Self {
            version: BXML_VERSION,
            root,
        }
    }

    /// Serializes this document deterministically into canonical binary `.bxml` bytes.
    ///
    /// Uses an explicit heap stack (zero recursion) and rejects `NaN` floats, unsupported
    /// version numbers, and trees deeper than [`MAX_BXML_DEPTH`].
    pub fn to_bytes(&self) -> Result<Vec<u8>, FormatError> {
        if self.version != BXML_VERSION {
            return Err(FormatError::UnsupportedVersion {
                format: "bxml",
                version: self.version.to_string(),
            });
        }

        // Pass 1: iteratively validate tree constraints and collect all unique strings.
        let mut unique_strings: BTreeSet<&str> = BTreeSet::new();
        let mut total_nodes = 0usize;
        let mut stack: Vec<(&BxmlNode, usize)> = vec![(&self.root, 1)];

        while let Some((node, depth)) = stack.pop() {
            if depth > MAX_BXML_DEPTH {
                return Err(FormatError::DepthLimitExceeded {
                    context: "bxml.encode",
                    depth,
                    max_depth: MAX_BXML_DEPTH,
                });
            }
            total_nodes += 1;
            if total_nodes > MAX_BXML_NODES {
                return Err(FormatError::BoundsOverflow {
                    context: "bxml.encode.nodes",
                    detail: format!("node count exceeded safety cap {MAX_BXML_NODES}"),
                });
            }
            if node.attributes.len() > MAX_BXML_ATTRS_PER_NODE {
                return Err(FormatError::BoundsOverflow {
                    context: "bxml.encode.attrs",
                    detail: format!(
                        "attribute count {} exceeds safety cap {MAX_BXML_ATTRS_PER_NODE}",
                        node.attributes.len()
                    ),
                });
            }

            unique_strings.insert(node.tag.as_str());
            for (key, value) in &node.attributes {
                unique_strings.insert(key.as_str());
                match value {
                    BxmlValue::F32(v) => {
                        if v.is_nan() {
                            return Err(FormatError::CorruptArchive {
                                context: "bxml.encode.f32",
                                detail: format!(
                                    "NaN float in attribute '{key}' cannot be encoded in BXML"
                                ),
                            });
                        }
                    }
                    BxmlValue::Vec3(vec) => {
                        if vec.iter().any(|lane| lane.is_nan()) {
                            return Err(FormatError::CorruptArchive {
                                context: "bxml.encode.vec3",
                                detail: format!(
                                    "NaN component in vec3 attribute '{key}' cannot be encoded in BXML"
                                ),
                            });
                        }
                    }
                    BxmlValue::String(s) => {
                        unique_strings.insert(s.as_str());
                    }
                    BxmlValue::I32(_) | BxmlValue::Bool(_) | BxmlValue::Hash(_) => {}
                }
            }

            for child in node.children.iter().rev() {
                stack.push((child, depth + 1));
            }
        }

        if unique_strings.len() > MAX_BXML_STRINGS {
            return Err(FormatError::BoundsOverflow {
                context: "bxml.encode.strings",
                detail: format!(
                    "string count {} exceeds safety cap {MAX_BXML_STRINGS}",
                    unique_strings.len()
                ),
            });
        }

        // Build deterministic sorted string table + index map.
        let mut string_indices: BTreeMap<&str, u32> = BTreeMap::new();
        let mut string_table = Vec::new();
        for (idx, s) in unique_strings.into_iter().enumerate() {
            let idx_u32 = u32::try_from(idx).map_err(|_| FormatError::BoundsOverflow {
                context: "bxml.encode.string_index",
                detail: "string index exceeds u32::MAX".to_string(),
            })?;
            let len_u32 = u32::try_from(s.len()).map_err(|_| FormatError::BoundsOverflow {
                context: "bxml.encode.string_len",
                detail: "string byte length exceeds u32::MAX".to_string(),
            })?;
            string_indices.insert(s, idx_u32);
            string_table.extend_from_slice(&len_u32.to_le_bytes());
            string_table.extend_from_slice(s.as_bytes());
        }

        let string_count_u32 =
            u32::try_from(string_indices.len()).map_err(|_| FormatError::BoundsOverflow {
                context: "bxml.encode.string_count",
                detail: "string count exceeds u32::MAX".to_string(),
            })?;
        let string_table_bytes_u32 =
            u32::try_from(string_table.len()).map_err(|_| FormatError::BoundsOverflow {
                context: "bxml.encode.string_table_bytes",
                detail: "string table byte length exceeds u32::MAX".to_string(),
            })?;

        let mut out = Vec::with_capacity(
            16usize
                .saturating_add(string_table.len())
                .saturating_add(total_nodes.saturating_mul(16)),
        );
        out.extend_from_slice(&BXML_MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // flags = 0
        out.extend_from_slice(&string_count_u32.to_le_bytes());
        out.extend_from_slice(&string_table_bytes_u32.to_le_bytes());
        out.extend_from_slice(&string_table);

        // Pass 2: iterative pre-order node stream encoding.
        let mut encode_stack: Vec<&BxmlNode> = vec![&self.root];
        while let Some(node) = encode_stack.pop() {
            let tag_idx = string_indices[node.tag.as_str()];
            let attr_count =
                u32::try_from(node.attributes.len()).map_err(|_| FormatError::BoundsOverflow {
                    context: "bxml.encode.attr_count",
                    detail: "attribute count exceeds u32::MAX".to_string(),
                })?;
            let child_count =
                u32::try_from(node.children.len()).map_err(|_| FormatError::BoundsOverflow {
                    context: "bxml.encode.child_count",
                    detail: "child count exceeds u32::MAX".to_string(),
                })?;

            out.extend_from_slice(&tag_idx.to_le_bytes());
            out.extend_from_slice(&attr_count.to_le_bytes());
            out.extend_from_slice(&child_count.to_le_bytes());

            for (key, value) in &node.attributes {
                let key_idx = string_indices[key.as_str()];
                out.extend_from_slice(&key_idx.to_le_bytes());
                match value {
                    BxmlValue::I32(v) => {
                        out.push(TAG_I32);
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                    BxmlValue::F32(v) => {
                        out.push(TAG_F32);
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                    BxmlValue::Bool(v) => {
                        out.push(TAG_BOOL);
                        out.push(u8::from(*v));
                    }
                    BxmlValue::Vec3(vec) => {
                        out.push(TAG_VEC3);
                        for lane in vec {
                            out.extend_from_slice(&lane.to_le_bytes());
                        }
                    }
                    BxmlValue::String(s) => {
                        out.push(TAG_STRING);
                        let str_idx = string_indices[s.as_str()];
                        out.extend_from_slice(&str_idx.to_le_bytes());
                    }
                    BxmlValue::Hash(h) => {
                        out.push(TAG_HASH);
                        out.extend_from_slice(&h.to_le_bytes());
                    }
                }
            }

            // Push children in reverse so they are popped and encoded in original forward order.
            for child in node.children.iter().rev() {
                encode_stack.push(child);
            }
        }

        Ok(out)
    }

    /// Parses a binary `.bxml` buffer into a [`BxmlDocument`] using a bounded iterative stack.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut reader = ByteReader::new(bytes);
        let magic = reader.read_array::<4>("bxml.magic")?;
        if magic != BXML_MAGIC {
            return Err(FormatError::InvalidMagic {
                format: "bxml",
                expected: "b\"BXML\"",
                found: magic.to_vec(),
            });
        }
        let version = reader.read_u16_le("bxml.version")?;
        let flags = reader.read_u16_le("bxml.flags")?;
        if version != BXML_VERSION || flags != 0 {
            return Err(FormatError::UnsupportedVersion {
                format: "bxml",
                version: format!("v{version} (flags=0x{flags:04x})"),
            });
        }

        let string_count = reader.read_u32_le("bxml.string_count")? as usize;
        let string_table_bytes = reader.read_u32_le("bxml.string_table_bytes")? as usize;

        let table_slice = reader.read_bytes(string_table_bytes, "bxml.string_table")?;
        let cap = checked_capacity(
            string_count,
            4,
            table_slice.len(),
            MAX_BXML_STRINGS,
            "bxml.strings",
        )?;

        let mut strings: Vec<&str> = Vec::with_capacity(cap);
        let mut table_reader = ByteReader::new(table_slice);
        for _ in 0..string_count {
            let byte_len = table_reader.read_u32_le("bxml.string.len")? as usize;
            let start = table_reader.position();
            let raw = table_reader.read_bytes(byte_len, "bxml.string.bytes")?;
            let text = std::str::from_utf8(raw).map_err(|err| FormatError::InvalidUtf8 {
                context: "bxml.string_table",
                offset: 16 + start,
                detail: err.to_string(),
            })?;
            strings.push(text);
        }
        if table_reader.remaining() != 0 {
            return Err(FormatError::CorruptArchive {
                context: "bxml.string_table",
                detail: format!(
                    "string table has {} trailing unconsumed slack bytes",
                    table_reader.remaining()
                ),
            });
        }

        // Iterative pre-order tree reconstruction.
        struct DecodeFrame {
            node: BxmlNode,
            remaining_children: usize,
        }

        let max_decoded_string_bytes = bytes
            .len()
            .saturating_mul(8)
            .clamp(64 * 1024, 64 * 1024 * 1024);
        let mut decoded_string_bytes = 0usize;
        let mut total_nodes = 0usize;
        let mut pending_children = 1usize;
        let mut stack: Vec<DecodeFrame> = Vec::new();

        let root = loop {
            let depth = stack.len() + 1;
            if depth > MAX_BXML_DEPTH {
                return Err(FormatError::DepthLimitExceeded {
                    context: "bxml.decode",
                    depth,
                    max_depth: MAX_BXML_DEPTH,
                });
            }
            total_nodes += 1;
            if total_nodes > MAX_BXML_NODES {
                return Err(FormatError::BoundsOverflow {
                    context: "bxml.decode.nodes",
                    detail: format!("node count exceeded safety cap {MAX_BXML_NODES}"),
                });
            }
            pending_children = pending_children.saturating_sub(1);

            let tag_idx = reader.read_u32_le("bxml.node.tag_idx")? as usize;
            let tag = lookup_string_budgeted(
                &strings,
                tag_idx,
                &mut decoded_string_bytes,
                max_decoded_string_bytes,
                "bxml.node.tag_idx",
            )?;
            let attr_count = reader.read_u32_le("bxml.node.attr_count")? as usize;
            let child_count = reader.read_u32_le("bxml.node.child_count")? as usize;

            // Validate counts against remaining bytes and global pending subtree budget before allocating.
            let _ = checked_capacity(
                attr_count,
                6,
                reader.remaining(),
                MAX_BXML_ATTRS_PER_NODE,
                "bxml.node.attrs",
            )?;
            let child_cap = checked_capacity(
                child_count,
                12,
                reader.remaining(),
                MAX_BXML_NODES,
                "bxml.node.children",
            )?;

            pending_children = pending_children.checked_add(child_count).ok_or_else(|| {
                FormatError::BoundsOverflow {
                    context: "bxml.node.pending_children",
                    detail: format!("pending child count overflow adding {child_count}"),
                }
            })?;
            if !total_nodes
                .checked_add(pending_children)
                .is_some_and(|n| n <= MAX_BXML_NODES)
            {
                return Err(FormatError::BoundsOverflow {
                    context: "bxml.node.pending_children",
                    detail: format!(
                        "total + pending nodes ({total_nodes} + {pending_children}) exceeds safety cap {MAX_BXML_NODES}"
                    ),
                });
            }
            let min_attr_bytes =
                attr_count
                    .checked_mul(6)
                    .ok_or_else(|| FormatError::BoundsOverflow {
                        context: "bxml.node.attrs",
                        detail: format!("attribute byte size overflow for {attr_count} attributes"),
                    })?;
            let min_pending_bytes =
                pending_children
                    .checked_mul(12)
                    .ok_or_else(|| FormatError::BoundsOverflow {
                        context: "bxml.node.pending_children",
                        detail: format!(
                            "pending child byte size overflow for {pending_children} nodes"
                        ),
                    })?;
            let min_needed = min_attr_bytes
                .checked_add(min_pending_bytes)
                .ok_or_else(|| FormatError::BoundsOverflow {
                    context: "bxml.node.pending_children",
                    detail:
                        "combined attribute and pending child byte requirement overflowed usize"
                            .to_string(),
                })?;
            if min_needed > reader.remaining() {
                return Err(FormatError::Truncated {
                    context: "bxml.node.pending_children",
                    offset: reader.position(),
                    needed: min_needed,
                    available: reader.remaining(),
                });
            }

            let mut attributes = BTreeMap::new();
            for _ in 0..attr_count {
                let key_idx = reader.read_u32_le("bxml.attr.key_idx")? as usize;
                let key = lookup_string_budgeted(
                    &strings,
                    key_idx,
                    &mut decoded_string_bytes,
                    max_decoded_string_bytes,
                    "bxml.attr.key_idx",
                )?;
                let tag_offset = reader.position();
                let value_tag = reader.read_u8("bxml.attr.value_tag")?;

                let value = match value_tag {
                    TAG_I32 => BxmlValue::I32(reader.read_i32_le("bxml.attr.i32")?),
                    TAG_F32 => {
                        let v = reader.read_f32_le("bxml.attr.f32")?;
                        if v.is_nan() {
                            return Err(FormatError::CorruptArchive {
                                context: "bxml.attr.f32",
                                detail: format!("NaN f32 value encountered for attribute '{key}'"),
                            });
                        }
                        BxmlValue::F32(v)
                    }
                    TAG_BOOL => {
                        let b_offset = reader.position();
                        let b = reader.read_u8("bxml.attr.bool")?;
                        match b {
                            0 => BxmlValue::Bool(false),
                            1 => BxmlValue::Bool(true),
                            other => {
                                return Err(FormatError::InvalidValueTag {
                                    context: "bxml.attr.bool",
                                    tag: other,
                                    offset: b_offset,
                                });
                            }
                        }
                    }
                    TAG_VEC3 => {
                        let x = reader.read_f32_le("bxml.attr.vec3.x")?;
                        let y = reader.read_f32_le("bxml.attr.vec3.y")?;
                        let z = reader.read_f32_le("bxml.attr.vec3.z")?;
                        if x.is_nan() || y.is_nan() || z.is_nan() {
                            return Err(FormatError::CorruptArchive {
                                context: "bxml.attr.vec3",
                                detail: format!("NaN component in vec3 attribute '{key}'"),
                            });
                        }
                        BxmlValue::Vec3([x, y, z])
                    }
                    TAG_STRING => {
                        let str_idx = reader.read_u32_le("bxml.attr.string_idx")? as usize;
                        let s = lookup_string_budgeted(
                            &strings,
                            str_idx,
                            &mut decoded_string_bytes,
                            max_decoded_string_bytes,
                            "bxml.attr.string_idx",
                        )?;
                        BxmlValue::String(s)
                    }
                    TAG_HASH => BxmlValue::Hash(reader.read_u64_le("bxml.attr.hash")?),
                    other => {
                        return Err(FormatError::InvalidValueTag {
                            context: "bxml.attr.value_tag",
                            tag: other,
                            offset: tag_offset,
                        });
                    }
                };

                match attributes.entry(key) {
                    Entry::Occupied(occ) => {
                        return Err(FormatError::CorruptArchive {
                            context: "bxml.attr.duplicate",
                            detail: format!(
                                "duplicate attribute key '{}' on element '{tag}'",
                                occ.key()
                            ),
                        });
                    }
                    Entry::Vacant(vac) => {
                        vac.insert(value);
                    }
                }
            }

            let node = BxmlNode {
                tag,
                attributes,
                children: Vec::with_capacity(child_cap.min(64)),
            };

            if child_count > 0 {
                stack.push(DecodeFrame {
                    node,
                    remaining_children: child_count,
                });
                continue;
            }

            // Leaf node finished: unwind any completed ancestor frames iteratively.
            let mut finished = node;
            let completed_root = loop {
                let Some(mut parent) = stack.pop() else {
                    break Some(finished);
                };
                parent.node.children.push(finished);
                parent.remaining_children -= 1;
                if parent.remaining_children == 0 {
                    finished = parent.node;
                } else {
                    stack.push(parent);
                    break None;
                }
            };

            if let Some(root) = completed_root {
                break root;
            }
        };

        if reader.remaining() != 0 {
            return Err(FormatError::CorruptArchive {
                context: "bxml.trailing_bytes",
                detail: format!(
                    "found {} trailing bytes after root node",
                    reader.remaining()
                ),
            });
        }

        Ok(Self { version, root })
    }

    /// Computes an inspection summary iteratively without recursion.
    pub fn summary(&self, total_bytes: usize) -> BxmlSummary {
        let mut node_count = 0usize;
        let mut attribute_count = 0usize;
        let mut max_depth = 0usize;
        let mut stack: Vec<(&BxmlNode, usize)> = vec![(&self.root, 1)];

        while let Some((node, depth)) = stack.pop() {
            node_count += 1;
            attribute_count += node.attributes.len();
            if depth > max_depth {
                max_depth = depth;
            }
            for child in &node.children {
                stack.push((child, depth + 1));
            }
        }

        BxmlSummary {
            version: self.version,
            root_tag: self.root.tag.clone(),
            node_count,
            attribute_count,
            max_depth,
            total_bytes,
        }
    }
}

fn lookup_string_budgeted(
    strings: &[&str],
    index: usize,
    decoded_bytes: &mut usize,
    max_decoded_bytes: usize,
    context: &'static str,
) -> Result<String, FormatError> {
    let &s = strings
        .get(index)
        .ok_or_else(|| FormatError::BoundsOverflow {
            context,
            detail: format!(
                "string index {index} out of bounds for table of length {}",
                strings.len()
            ),
        })?;
    let next = decoded_bytes
        .checked_add(s.len())
        .ok_or_else(|| FormatError::BoundsOverflow {
            context,
            detail: "cumulative decoded BXML string bytes overflowed usize".to_string(),
        })?;
    if next > max_decoded_bytes {
        return Err(FormatError::BoundsOverflow {
            context,
            detail: format!(
                "cumulative decoded BXML string bytes {next} exceeds safety budget {max_decoded_bytes}"
            ),
        });
    }
    *decoded_bytes = next;
    Ok(s.to_owned())
}

/// Classification of a single semantic difference between two [`BxmlDocument`] trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BxmlDiffKind {
    /// An element node was added in `after`.
    AddedNode,
    /// An element node present in `before` was removed in `after`.
    RemovedNode,
    /// An attribute was added on an element in `after`.
    AddedAttribute,
    /// An attribute present in `before` was removed in `after`.
    RemovedAttribute,
    /// An attribute's typed value changed between `before` and `after`.
    ChangedAttribute,
}

/// Single deterministic semantic difference entry produced by [`diff_bxml_documents`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BxmlDiffEntry {
    /// Canonical keyed path to the affected element (e.g. `Shop[@id="bowerstone"]/Item[@id="iron_sword"]`).
    pub path: String,
    /// Classification of the semantic change.
    pub kind: BxmlDiffKind,
    /// Attribute name for attribute-level differences (`None` for node additions/removals).
    #[serde(default)]
    pub attribute: Option<String>,
    /// Value prior to the change (populated for `RemovedAttribute` and `ChangedAttribute`).
    #[serde(default)]
    pub before: Option<BxmlValue>,
    /// Value after the change (populated for `AddedAttribute` and `ChangedAttribute`).
    #[serde(default)]
    pub after: Option<BxmlValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum DiffChildKey {
    Keyed {
        tag: String,
        attr: &'static str,
        val: String,
        occ: usize,
    },
    Indexed {
        tag: String,
        occ: usize,
    },
}

struct ChildDescriptor {
    key: DiffChildKey,
    segment: String,
}

enum DiffWorkItem<'a> {
    Compare {
        before: &'a BxmlNode,
        after: &'a BxmlNode,
        path: String,
    },
    Emit(BxmlDiffEntry),
}

/// Computes a deterministic semantic before→after diff between two [`BxmlDocument`] trees.
///
/// Uses an explicit heap stack (zero recursion) so deeply nested trees cannot overflow the call
/// stack. Element path segments use `Tag[@id="..."]` or `Tag[@name="..."]` when an `id` or `name`
/// attribute is present, falling back to `Tag[index]` per-tag occurrence order.
pub fn diff_bxml_documents(before: &BxmlDocument, after: &BxmlDocument) -> Vec<BxmlDiffEntry> {
    if before.root.tag != after.root.tag {
        return vec![
            BxmlDiffEntry {
                path: format_root_segment(&before.root),
                kind: BxmlDiffKind::RemovedNode,
                attribute: None,
                before: None,
                after: None,
            },
            BxmlDiffEntry {
                path: format_root_segment(&after.root),
                kind: BxmlDiffKind::AddedNode,
                attribute: None,
                before: None,
                after: None,
            },
        ];
    }

    let mut diffs = Vec::new();
    let mut stack = vec![DiffWorkItem::Compare {
        before: &before.root,
        after: &after.root,
        path: format_root_segment(&after.root),
    }];

    while let Some(item) = stack.pop() {
        match item {
            DiffWorkItem::Emit(entry) => diffs.push(entry),
            DiffWorkItem::Compare {
                before: b_node,
                after: a_node,
                path,
            } => {
                diff_attributes(&path, &b_node.attributes, &a_node.attributes, &mut diffs);

                if b_node.children.is_empty() && a_node.children.is_empty() {
                    continue;
                }

                let b_desc = describe_children(&b_node.children);
                let a_desc = describe_children(&a_node.children);

                let mut b_index: BTreeMap<&DiffChildKey, usize> = BTreeMap::new();
                for (i, d) in b_desc.iter().enumerate() {
                    b_index.insert(&d.key, i);
                }

                let mut a_index: BTreeMap<&DiffChildKey, usize> = BTreeMap::new();
                for (j, d) in a_desc.iter().enumerate() {
                    a_index.insert(&d.key, j);
                }

                let mut consumed_before = vec![false; b_node.children.len()];
                let mut before_cursor = 0usize;
                let mut child_work: Vec<DiffWorkItem<'_>> = Vec::new();

                for (j, ad) in a_desc.iter().enumerate() {
                    if let Some(&i) = b_index.get(&ad.key) {
                        while before_cursor < i {
                            if !consumed_before[before_cursor]
                                && !a_index.contains_key(&b_desc[before_cursor].key)
                            {
                                consumed_before[before_cursor] = true;
                                child_work.push(DiffWorkItem::Emit(BxmlDiffEntry {
                                    path: join_diff_path(&path, &b_desc[before_cursor].segment),
                                    kind: BxmlDiffKind::RemovedNode,
                                    attribute: None,
                                    before: None,
                                    after: None,
                                }));
                            }
                            before_cursor += 1;
                        }
                        if before_cursor == i {
                            before_cursor += 1;
                        }
                        consumed_before[i] = true;
                        child_work.push(DiffWorkItem::Compare {
                            before: &b_node.children[i],
                            after: &a_node.children[j],
                            path: join_diff_path(&path, &ad.segment),
                        });
                    } else {
                        while before_cursor < b_desc.len()
                            && !a_index.contains_key(&b_desc[before_cursor].key)
                        {
                            if !consumed_before[before_cursor] {
                                consumed_before[before_cursor] = true;
                                child_work.push(DiffWorkItem::Emit(BxmlDiffEntry {
                                    path: join_diff_path(&path, &b_desc[before_cursor].segment),
                                    kind: BxmlDiffKind::RemovedNode,
                                    attribute: None,
                                    before: None,
                                    after: None,
                                }));
                            }
                            before_cursor += 1;
                        }
                        child_work.push(DiffWorkItem::Emit(BxmlDiffEntry {
                            path: join_diff_path(&path, &ad.segment),
                            kind: BxmlDiffKind::AddedNode,
                            attribute: None,
                            before: None,
                            after: None,
                        }));
                    }
                }

                for (k, bd) in b_desc.iter().enumerate() {
                    if !consumed_before[k] && !a_index.contains_key(&bd.key) {
                        child_work.push(DiffWorkItem::Emit(BxmlDiffEntry {
                            path: join_diff_path(&path, &bd.segment),
                            kind: BxmlDiffKind::RemovedNode,
                            attribute: None,
                            before: None,
                            after: None,
                        }));
                    }
                }

                for work in child_work.into_iter().rev() {
                    stack.push(work);
                }
            }
        }
    }

    diffs
}

fn diff_attributes(
    node_path: &str,
    before: &BTreeMap<String, BxmlValue>,
    after: &BTreeMap<String, BxmlValue>,
    out: &mut Vec<BxmlDiffEntry>,
) {
    let mut b_iter = before.iter().peekable();
    let mut a_iter = after.iter().peekable();

    loop {
        match (b_iter.peek().copied(), a_iter.peek().copied()) {
            (Some((bk, bv)), Some((ak, av))) => match bk.cmp(ak) {
                std::cmp::Ordering::Less => {
                    out.push(BxmlDiffEntry {
                        path: node_path.to_owned(),
                        kind: BxmlDiffKind::RemovedAttribute,
                        attribute: Some(bk.clone()),
                        before: Some(bv.clone()),
                        after: None,
                    });
                    b_iter.next();
                }
                std::cmp::Ordering::Greater => {
                    out.push(BxmlDiffEntry {
                        path: node_path.to_owned(),
                        kind: BxmlDiffKind::AddedAttribute,
                        attribute: Some(ak.clone()),
                        before: None,
                        after: Some(av.clone()),
                    });
                    a_iter.next();
                }
                std::cmp::Ordering::Equal => {
                    if bv != av {
                        out.push(BxmlDiffEntry {
                            path: node_path.to_owned(),
                            kind: BxmlDiffKind::ChangedAttribute,
                            attribute: Some(bk.clone()),
                            before: Some(bv.clone()),
                            after: Some(av.clone()),
                        });
                    }
                    b_iter.next();
                    a_iter.next();
                }
            },
            (Some((bk, bv)), None) => {
                out.push(BxmlDiffEntry {
                    path: node_path.to_owned(),
                    kind: BxmlDiffKind::RemovedAttribute,
                    attribute: Some(bk.clone()),
                    before: Some(bv.clone()),
                    after: None,
                });
                b_iter.next();
            }
            (None, Some((ak, av))) => {
                out.push(BxmlDiffEntry {
                    path: node_path.to_owned(),
                    kind: BxmlDiffKind::AddedAttribute,
                    attribute: Some(ak.clone()),
                    before: None,
                    after: Some(av.clone()),
                });
                a_iter.next();
            }
            (None, None) => break,
        }
    }
}

fn describe_children(children: &[BxmlNode]) -> Vec<ChildDescriptor> {
    let mut keyed_counts: BTreeMap<(&str, &str, String), usize> = BTreeMap::new();
    let mut tag_counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(children.len());

    for child in children {
        if let Some((attr, val)) = extract_node_key(child) {
            let map_key = (child.tag.as_str(), attr, val.clone());
            let occ = *keyed_counts.get(&map_key).unwrap_or(&0);
            keyed_counts.insert(map_key, occ + 1);
            let segment = format_keyed_segment(&child.tag, attr, &val, occ);
            out.push(ChildDescriptor {
                key: DiffChildKey::Keyed {
                    tag: child.tag.clone(),
                    attr,
                    val,
                    occ,
                },
                segment,
            });
        } else {
            let occ = *tag_counts.get(child.tag.as_str()).unwrap_or(&0);
            tag_counts.insert(child.tag.as_str(), occ + 1);
            let segment = format!("{}[{occ}]", child.tag);
            out.push(ChildDescriptor {
                key: DiffChildKey::Indexed {
                    tag: child.tag.clone(),
                    occ,
                },
                segment,
            });
        }
    }

    out
}

fn format_root_segment(node: &BxmlNode) -> String {
    if let Some((attr, val)) = extract_node_key(node) {
        format_keyed_segment(&node.tag, attr, &val, 0)
    } else {
        node.tag.clone()
    }
}

fn extract_node_key(node: &BxmlNode) -> Option<(&'static str, String)> {
    for key_attr in ["id", "name"] {
        if let Some(val) = node.attributes.get(key_attr) {
            let formatted = match val {
                BxmlValue::String(s) => Some(s.clone()),
                BxmlValue::I32(v) => Some(v.to_string()),
                BxmlValue::Bool(v) => Some(v.to_string()),
                BxmlValue::Hash(h) => Some(format!("0x{h:016x}")),
                BxmlValue::F32(_) | BxmlValue::Vec3(_) => None,
            };
            if let Some(s) = formatted {
                return Some((key_attr, s));
            }
        }
    }
    None
}

fn format_keyed_segment(tag: &str, attr: &str, val: &str, occ: usize) -> String {
    let escaped = val.replace('\\', "\\\\").replace('"', "\\\"");
    if occ == 0 {
        format!("{tag}[@{attr}=\"{escaped}\"]")
    } else {
        format!("{tag}[@{attr}=\"{escaped}\"][{occ}]")
    }
}

fn join_diff_path(parent: &str, segment: &str) -> String {
    format!("{parent}/{segment}")
}

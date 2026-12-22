//! ForzaTech binary XML (`.bxml`) reader and deterministic writer.
//!
//! This codec follows the layout documented by the open-source
//! [ForzaTools](https://github.com/Nenkai/ForzaTools) project (MIT, `ForzaTools.BinaryXML`).
//! It is an independent Rust implementation, not a port of that code.
//!
//! # Layout (all integers little-endian)
//!
//! ```text
//! magic          [u8; 4]   b"BXML"
//! version        u8        <= 2 (FH5 writes 2)
//! string_count   i32
//! string_bytes   i32       byte size of the string table that follows
//! strings        string_count × { len: i16, bytes: [u8; len] }
//! root_flag      u8        observed as 1
//! root           node
//!
//! node:
//!   flags        u8        0x01 IsNode | 0x02 HasAttributes | 0x04 HasChildren
//!   name         index
//!   if HasAttributes: attr_count u8, attr_count × { name: index, value: index }
//!   if HasChildren:   child_count i16, child_count × node
//!
//! index: u8 when string_count <= 0xFF, u16 when <= 0xFFFF, otherwise u32
//! ```
//!
//! Every name and attribute value is an interned string. The format carries no numeric types and
//! no text content: typed views (numbers, booleans) are an adapter concern, not part of the file.
//!
//! Parsing and writing are iterative (no recursion) and bounded by [`MAX_BXML_DEPTH`], so
//! adversarial nesting cannot overflow the call stack.
//!
//! # Needs in-game verification
//! - String lengths are treated as UTF-8 byte counts. ForzaTools' writer emits a character
//!   count, which is identical for ASCII; non-ASCII strings are unconfirmed.
//! - The meaning of `root_flag` is unknown; it is preserved on round trip.
//! - Whether the game requires a particular string-table order is unknown. Strings keep the
//!   order read from the source file; new strings are appended in sorted order.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::error::FormatError;
use crate::reader::{checked_capacity, ByteReader};

/// Four-byte `.bxml` file magic (`b"BXML"`, `0x4C4D5842` as a little-endian `u32`).
pub const BXML_MAGIC: [u8; 4] = *b"BXML";

/// Highest container version this codec reads (FH5 writes `2`).
pub const BXML_MAX_VERSION: u8 = 2;

/// Version written by [`BxmlDocument::new`].
pub const BXML_DEFAULT_VERSION: u8 = 2;

/// Root flag byte written by [`BxmlDocument::new`] (the value observed in shipped files).
pub const BXML_DEFAULT_ROOT_FLAG: u8 = 1;

/// Maximum permitted tree nesting depth (root is depth `1`; depth `257` is rejected).
pub const MAX_BXML_DEPTH: usize = 256;

/// Maximum interned strings permitted in a single `.bxml` document.
pub const MAX_BXML_STRINGS: usize = 1_000_000;

/// Maximum total nodes permitted in a single `.bxml` document.
pub const MAX_BXML_NODES: usize = 1_000_000;

/// Maximum attributes on one node (the count is stored as a `u8`).
pub const MAX_BXML_ATTRS_PER_NODE: usize = u8::MAX as usize;

/// Maximum children on one node (the count is stored as an `i16`).
pub const MAX_BXML_CHILDREN_PER_NODE: usize = i16::MAX as usize;

/// Maximum byte length of one interned string (the length is stored as an `i16`).
pub const MAX_BXML_STRING_BYTES: usize = i16::MAX as usize;

/// Node flag: the record is an element node.
pub const BXML_FLAG_IS_NODE: u8 = 0x01;
/// Node flag: an attribute list follows the node name.
pub const BXML_FLAG_HAS_ATTRIBUTES: u8 = 0x02;
/// Node flag: a child list follows the attributes.
pub const BXML_FLAG_HAS_CHILDREN: u8 = 0x04;

const KNOWN_FLAGS: u8 = BXML_FLAG_IS_NODE | BXML_FLAG_HAS_ATTRIBUTES | BXML_FLAG_HAS_CHILDREN;

/// One `name="value"` attribute. Both sides are interned strings in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BxmlAttribute {
    /// Attribute name.
    pub name: String,
    /// Attribute value, exactly as stored.
    pub value: String,
}

impl BxmlAttribute {
    /// Creates an attribute.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// Element node in a `.bxml` tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BxmlNode {
    /// Element tag name.
    pub tag: String,
    /// Attributes in file order. Names are unique within a node.
    #[serde(default)]
    pub attributes: Vec<BxmlAttribute>,
    /// Child elements in file order.
    #[serde(default)]
    pub children: Vec<BxmlNode>,
    /// Flag bits other than the three documented ones, preserved on round trip.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub extra_flags: u8,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

impl BxmlNode {
    /// Creates an empty node with the given tag name.
    pub fn new(tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            attributes: Vec::new(),
            children: Vec::new(),
            extra_flags: 0,
        }
    }

    /// Builder form of [`BxmlNode::set_attr`].
    #[must_use]
    pub fn with_attr(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.set_attr(name, value);
        self
    }

    /// Builder form that appends a child.
    #[must_use]
    pub fn with_child(mut self, child: BxmlNode) -> Self {
        self.children.push(child);
        self
    }

    /// Returns the value of attribute `name`, if present.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_str())
    }

    /// Sets attribute `name`, replacing its value in place or appending it at the end.
    pub fn set_attr(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let value = value.into();
        if let Some(existing) = self.attributes.iter_mut().find(|a| a.name == name) {
            existing.value = value;
        } else {
            self.attributes.push(BxmlAttribute { name, value });
        }
    }

    /// Removes attribute `name`, returning its value if it was present.
    pub fn remove_attr(&mut self, name: &str) -> Option<String> {
        let idx = self.attributes.iter().position(|a| a.name == name)?;
        Some(self.attributes.remove(idx).value)
    }

    fn flags(&self) -> u8 {
        let mut flags = BXML_FLAG_IS_NODE | (self.extra_flags & !KNOWN_FLAGS);
        if !self.attributes.is_empty() {
            flags |= BXML_FLAG_HAS_ATTRIBUTES;
        }
        if !self.children.is_empty() {
            flags |= BXML_FLAG_HAS_CHILDREN;
        }
        flags
    }
}

/// Complete `.bxml` document.
///
/// Equality compares `version`, `root_flag` and the tree; the remembered string-table order is
/// a serialization hint and is ignored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BxmlDocument {
    /// Container version byte (`<=` [`BXML_MAX_VERSION`]).
    pub version: u8,
    /// Byte between the string table and the root node (meaning unknown; preserved).
    #[serde(default = "default_root_flag")]
    pub root_flag: u8,
    /// Root element of the document tree.
    pub root: BxmlNode,
    /// String-table order read from the source file, reused when writing so an unmodified
    /// document re-serializes byte for byte.
    #[serde(skip)]
    pub string_order: Vec<String>,
}

fn default_root_flag() -> u8 {
    BXML_DEFAULT_ROOT_FLAG
}

impl PartialEq for BxmlDocument {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.root_flag == other.root_flag
            && self.root == other.root
    }
}

/// Concise inspection summary for a `.bxml` document (used by `fablex inspect`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BxmlSummary {
    /// Container version byte.
    pub version: u8,
    /// Root element tag name.
    pub root_tag: String,
    /// Total number of element nodes in the tree.
    pub node_count: usize,
    /// Total number of attributes across all nodes.
    pub attribute_count: usize,
    /// Number of distinct strings the document interns.
    pub string_count: usize,
    /// Maximum nesting depth observed (`1` for a single root node).
    pub max_depth: usize,
    /// Total byte length of the inspected input buffer.
    pub total_bytes: usize,
}

#[derive(Clone, Copy)]
enum IndexWidth {
    U8,
    U16,
    U32,
}

impl IndexWidth {
    fn for_count(count: usize) -> Self {
        if count > usize::from(u16::MAX) {
            Self::U32
        } else if count > usize::from(u8::MAX) {
            Self::U16
        } else {
            Self::U8
        }
    }

    fn bytes(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16 => 2,
            Self::U32 => 4,
        }
    }
}

fn write_index(out: &mut Vec<u8>, width: IndexWidth, index: usize) {
    match width {
        // Truncation is safe: the width was chosen from the table length.
        IndexWidth::U8 => out.push(index as u8),
        IndexWidth::U16 => out.extend_from_slice(&(index as u16).to_le_bytes()),
        IndexWidth::U32 => out.extend_from_slice(&(index as u32).to_le_bytes()),
    }
}

fn read_index(
    reader: &mut ByteReader<'_>,
    width: IndexWidth,
    table_len: usize,
    context: &'static str,
) -> Result<usize, FormatError> {
    let offset = reader.position();
    let idx = match width {
        IndexWidth::U8 => usize::from(reader.read_u8(context)?),
        IndexWidth::U16 => usize::from(reader.read_u16_le(context)?),
        IndexWidth::U32 => reader.read_u32_le(context)? as usize,
    };
    if idx >= table_len {
        return Err(FormatError::BoundsOverflow {
            context,
            detail: format!(
                "string index {idx} at offset {offset} out of bounds for table of length {table_len}"
            ),
        });
    }
    Ok(idx)
}

fn limit_err(context: &'static str, detail: String) -> FormatError {
    FormatError::BoundsOverflow { context, detail }
}

impl BxmlDocument {
    /// Creates a version-2 document with the default root flag.
    pub fn new(root: BxmlNode) -> Self {
        Self {
            version: BXML_DEFAULT_VERSION,
            root_flag: BXML_DEFAULT_ROOT_FLAG,
            root,
            string_order: Vec::new(),
        }
    }

    /// Serializes this document into `.bxml` bytes.
    ///
    /// Output is deterministic: strings remembered in [`BxmlDocument::string_order`] keep their
    /// position (unused ones are dropped) and any new strings follow in byte-wise sorted order.
    pub fn to_bytes(&self) -> Result<Vec<u8>, FormatError> {
        if self.version > BXML_MAX_VERSION {
            return Err(FormatError::UnsupportedVersion {
                format: "bxml",
                version: format!("v{}", self.version),
            });
        }

        // Pass 1: validate limits and collect every string the tree uses.
        let mut used: BTreeSet<&str> = BTreeSet::new();
        let mut node_count = 0usize;
        let mut stack: Vec<(&BxmlNode, usize)> = vec![(&self.root, 1)];
        while let Some((node, depth)) = stack.pop() {
            if depth > MAX_BXML_DEPTH {
                return Err(FormatError::DepthLimitExceeded {
                    context: "bxml.write.depth",
                    depth,
                    max_depth: MAX_BXML_DEPTH,
                });
            }
            node_count += 1;
            if node_count > MAX_BXML_NODES {
                return Err(limit_err(
                    "bxml.write.nodes",
                    format!("node count exceeds {MAX_BXML_NODES}"),
                ));
            }
            if node.attributes.len() > MAX_BXML_ATTRS_PER_NODE {
                return Err(limit_err(
                    "bxml.write.attributes",
                    format!(
                        "node '{}' has {} attributes; the format allows {MAX_BXML_ATTRS_PER_NODE}",
                        node.tag,
                        node.attributes.len()
                    ),
                ));
            }
            if node.children.len() > MAX_BXML_CHILDREN_PER_NODE {
                return Err(limit_err(
                    "bxml.write.children",
                    format!(
                        "node '{}' has {} children; the format allows {MAX_BXML_CHILDREN_PER_NODE}",
                        node.tag,
                        node.children.len()
                    ),
                ));
            }
            used.insert(node.tag.as_str());
            let mut seen_names: BTreeSet<&str> = BTreeSet::new();
            for attr in &node.attributes {
                if !seen_names.insert(attr.name.as_str()) {
                    return Err(FormatError::CorruptArchive {
                        context: "bxml.write.attributes",
                        detail: format!(
                            "node '{}' has duplicate attribute '{}'",
                            node.tag, attr.name
                        ),
                    });
                }
                used.insert(attr.name.as_str());
                used.insert(attr.value.as_str());
            }
            for child in &node.children {
                stack.push((child, depth + 1));
            }
        }

        // String table: remembered order first, then new strings sorted.
        let mut table: Vec<&str> = Vec::with_capacity(used.len());
        let mut index_of: HashMap<&str, usize> = HashMap::with_capacity(used.len());
        for s in &self.string_order {
            let s = s.as_str();
            if used.contains(s) && !index_of.contains_key(s) {
                index_of.insert(s, table.len());
                table.push(s);
            }
        }
        for &s in &used {
            if !index_of.contains_key(s) {
                index_of.insert(s, table.len());
                table.push(s);
            }
        }
        if table.len() > MAX_BXML_STRINGS {
            return Err(limit_err(
                "bxml.write.strings",
                format!("string count {} exceeds {MAX_BXML_STRINGS}", table.len()),
            ));
        }
        let width = IndexWidth::for_count(table.len());

        let mut out = Vec::with_capacity(64 + node_count * 8);
        out.extend_from_slice(&BXML_MAGIC);
        out.push(self.version);
        out.extend_from_slice(&(table.len() as i32).to_le_bytes());
        let size_at = out.len();
        out.extend_from_slice(&0i32.to_le_bytes());
        let table_start = out.len();
        for s in &table {
            if s.len() > MAX_BXML_STRING_BYTES {
                return Err(limit_err(
                    "bxml.write.string",
                    format!(
                        "string of {} bytes exceeds the {MAX_BXML_STRING_BYTES}-byte limit",
                        s.len()
                    ),
                ));
            }
            out.extend_from_slice(&(s.len() as i16).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        let table_bytes = out.len() - table_start;
        let table_bytes_i32 = i32::try_from(table_bytes).map_err(|_| {
            limit_err(
                "bxml.write.string_table",
                format!("string table of {table_bytes} bytes overflows i32"),
            )
        })?;
        out[size_at..size_at + 4].copy_from_slice(&table_bytes_i32.to_le_bytes());
        out.push(self.root_flag);

        // Pass 2: pre-order write. Each node's child count precedes its children, so a plain
        // depth-first stack yields the on-disk order.
        let mut stack: Vec<&BxmlNode> = vec![&self.root];
        while let Some(node) = stack.pop() {
            out.push(node.flags());
            write_index(&mut out, width, index_of[node.tag.as_str()]);
            if !node.attributes.is_empty() {
                out.push(node.attributes.len() as u8);
                for attr in &node.attributes {
                    write_index(&mut out, width, index_of[attr.name.as_str()]);
                    write_index(&mut out, width, index_of[attr.value.as_str()]);
                }
            }
            if !node.children.is_empty() {
                out.extend_from_slice(&(node.children.len() as i16).to_le_bytes());
                for child in node.children.iter().rev() {
                    stack.push(child);
                }
            }
        }

        Ok(out)
    }

    /// Parses a `.bxml` buffer using a bounded iterative stack.
    ///
    /// Trailing bytes after the root node are accepted only if they are all zero (padding).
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
        let version = reader.read_u8("bxml.version")?;
        if version > BXML_MAX_VERSION {
            return Err(FormatError::UnsupportedVersion {
                format: "bxml",
                version: format!("v{version}"),
            });
        }

        let string_count = reader.read_i32_le("bxml.string_count")?;
        let string_count = usize::try_from(string_count).map_err(|_| {
            limit_err(
                "bxml.string_count",
                format!("negative count {string_count}"),
            )
        })?;
        let table_bytes = reader.read_i32_le("bxml.string_table_bytes")?;
        let table_bytes = usize::try_from(table_bytes).map_err(|_| {
            limit_err(
                "bxml.string_table_bytes",
                format!("negative size {table_bytes}"),
            )
        })?;
        let table_offset = reader.position();
        let table_slice = reader.read_bytes(table_bytes, "bxml.string_table")?;
        let cap = checked_capacity(
            string_count,
            2,
            table_slice.len(),
            MAX_BXML_STRINGS,
            "bxml.string_count",
        )?;

        let mut strings: Vec<String> = Vec::with_capacity(cap);
        let mut table_reader = ByteReader::new(table_slice);
        for _ in 0..string_count {
            let at = table_offset + table_reader.position();
            let len = table_reader.read_u16_le("bxml.string.len")?;
            if len > i16::MAX as u16 {
                return Err(limit_err(
                    "bxml.string.len",
                    format!("negative string length at offset {at}"),
                ));
            }
            let raw = table_reader.read_bytes(usize::from(len), "bxml.string.bytes")?;
            let s = std::str::from_utf8(raw).map_err(|e| FormatError::InvalidUtf8 {
                context: "bxml.string.bytes",
                offset: at + 2,
                detail: e.to_string(),
            })?;
            strings.push(s.to_owned());
        }
        if table_reader.remaining() != 0 {
            return Err(FormatError::CorruptArchive {
                context: "bxml.string_table",
                detail: format!(
                    "declared string table size {table_bytes} leaves {} unread bytes",
                    table_reader.remaining()
                ),
            });
        }

        let root_flag = reader.read_u8("bxml.root_flag")?;
        let width = IndexWidth::for_count(strings.len());
        let table_len = strings.len();

        // Iterative pre-order read. Each open frame is a node still waiting for children.
        struct Frame {
            node: BxmlNode,
            remaining: usize,
        }
        let mut frames: Vec<Frame> = Vec::new();
        let mut node_count = 0usize;
        // Children announced but not yet read, across all open frames. Checked against the
        // remaining input so nested over-claims cannot force large allocations.
        let mut pending_children = 0usize;
        // Each node clones its strings, so cap the decoded total to stop a tiny file that
        // references one long string thousands of times from expanding into gigabytes.
        let max_decoded = bytes
            .len()
            .saturating_mul(8)
            .clamp(64 * 1024, 64 * 1024 * 1024);
        let mut decoded = 0usize;
        let mut take = |idx: usize, context: &'static str| -> Result<String, FormatError> {
            let s = &strings[idx];
            decoded = decoded.saturating_add(s.len());
            if decoded > max_decoded {
                return Err(limit_err(
                    context,
                    format!("decoded string bytes exceed the {max_decoded}-byte budget"),
                ));
            }
            Ok(s.clone())
        };
        let root: BxmlNode = loop {
            node_count += 1;
            if node_count > MAX_BXML_NODES {
                return Err(limit_err(
                    "bxml.nodes",
                    format!("node count exceeds {MAX_BXML_NODES}"),
                ));
            }
            let depth = frames.len() + 1;
            if depth > MAX_BXML_DEPTH {
                return Err(FormatError::DepthLimitExceeded {
                    context: "bxml.read.depth",
                    depth,
                    max_depth: MAX_BXML_DEPTH,
                });
            }

            let flags = reader.read_u8("bxml.node.flags")?;
            let name = read_index(&mut reader, width, table_len, "bxml.node.name")?;
            let mut node = BxmlNode::new(take(name, "bxml.node.name")?);
            pending_children = pending_children.saturating_sub(1);
            node.extra_flags = flags & !KNOWN_FLAGS;

            if flags & BXML_FLAG_HAS_ATTRIBUTES != 0 {
                let count = usize::from(reader.read_u8("bxml.node.attr_count")?);
                checked_capacity(
                    count,
                    2 * width.bytes(),
                    reader.remaining(),
                    MAX_BXML_ATTRS_PER_NODE,
                    "bxml.node.attr_count",
                )?;
                node.attributes.reserve_exact(count);
                for _ in 0..count {
                    let k = read_index(&mut reader, width, table_len, "bxml.attr.name")?;
                    let v = read_index(&mut reader, width, table_len, "bxml.attr.value")?;
                    if node.attributes.iter().any(|a| a.name == strings[k]) {
                        return Err(FormatError::CorruptArchive {
                            context: "bxml.attr.name",
                            detail: format!(
                                "node '{}' repeats attribute '{}'",
                                node.tag, strings[k]
                            ),
                        });
                    }
                    let name = take(k, "bxml.attr.name")?;
                    let value = take(v, "bxml.attr.value")?;
                    node.attributes.push(BxmlAttribute { name, value });
                }
            }

            let child_count = if flags & BXML_FLAG_HAS_CHILDREN != 0 {
                let raw = reader.read_u16_le("bxml.node.child_count")?;
                if raw > i16::MAX as u16 {
                    return Err(limit_err(
                        "bxml.node.child_count",
                        format!("negative child count on node '{}'", node.tag),
                    ));
                }
                let count = usize::from(raw);
                pending_children += count;
                let min_child = 1 + width.bytes();
                if pending_children.saturating_mul(min_child) > reader.remaining() {
                    return Err(FormatError::Truncated {
                        context: "bxml.node.pending_children",
                        offset: reader.position(),
                        needed: pending_children.saturating_mul(min_child),
                        available: reader.remaining(),
                    });
                }
                node.children.reserve(count.min(4096));
                count
            } else {
                0
            };

            if child_count > 0 {
                frames.push(Frame {
                    node,
                    remaining: child_count,
                });
                continue;
            }

            // Node is complete: attach it, closing every parent whose last child just arrived.
            let mut done = node;
            let finished = loop {
                match frames.last_mut() {
                    None => break Some(done),
                    Some(parent) => {
                        parent.node.children.push(done);
                        parent.remaining -= 1;
                        if parent.remaining > 0 {
                            break None;
                        }
                        done = frames.pop().expect("frame present").node;
                    }
                }
            };
            if let Some(root) = finished {
                break root;
            }
        };

        let trailing_at = reader.position();
        let trailing = reader.read_bytes(reader.remaining(), "bxml.trailing")?;
        if trailing.iter().any(|&b| b != 0) {
            return Err(FormatError::CorruptArchive {
                context: "bxml.trailing",
                detail: format!(
                    "{} unexpected non-zero bytes after the root node at offset {trailing_at}",
                    trailing.len()
                ),
            });
        }

        Ok(Self {
            version,
            root_flag,
            root,
            string_order: strings,
        })
    }

    /// Computes an inspection summary iteratively without recursion.
    pub fn summary(&self, total_bytes: usize) -> BxmlSummary {
        let mut node_count = 0usize;
        let mut attribute_count = 0usize;
        let mut max_depth = 0usize;
        let mut strings: BTreeSet<&str> = BTreeSet::new();
        let mut stack: Vec<(&BxmlNode, usize)> = vec![(&self.root, 1)];

        while let Some((node, depth)) = stack.pop() {
            node_count += 1;
            attribute_count += node.attributes.len();
            max_depth = max_depth.max(depth);
            strings.insert(&node.tag);
            for a in &node.attributes {
                strings.insert(&a.name);
                strings.insert(&a.value);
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
            string_count: strings.len(),
            max_depth,
            total_bytes,
        }
    }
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
    pub before: Option<String>,
    /// Value after the change (populated for `AddedAttribute` and `ChangedAttribute`).
    #[serde(default)]
    pub after: Option<String>,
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
    before: &[BxmlAttribute],
    after: &[BxmlAttribute],
    out: &mut Vec<BxmlDiffEntry>,
) {
    let before: BTreeMap<&str, &str> = before
        .iter()
        .map(|a| (a.name.as_str(), a.value.as_str()))
        .collect();
    let after: BTreeMap<&str, &str> = after
        .iter()
        .map(|a| (a.name.as_str(), a.value.as_str()))
        .collect();
    let mut b_iter = before.iter().peekable();
    let mut a_iter = after.iter().peekable();

    loop {
        match (b_iter.peek().copied(), a_iter.peek().copied()) {
            (Some((bk, bv)), Some((ak, av))) => match bk.cmp(ak) {
                std::cmp::Ordering::Less => {
                    out.push(BxmlDiffEntry {
                        path: node_path.to_owned(),
                        kind: BxmlDiffKind::RemovedAttribute,
                        attribute: Some(bk.to_string()),
                        before: Some(bv.to_string()),
                        after: None,
                    });
                    b_iter.next();
                }
                std::cmp::Ordering::Greater => {
                    out.push(BxmlDiffEntry {
                        path: node_path.to_owned(),
                        kind: BxmlDiffKind::AddedAttribute,
                        attribute: Some(ak.to_string()),
                        before: None,
                        after: Some(av.to_string()),
                    });
                    a_iter.next();
                }
                std::cmp::Ordering::Equal => {
                    if bv != av {
                        out.push(BxmlDiffEntry {
                            path: node_path.to_owned(),
                            kind: BxmlDiffKind::ChangedAttribute,
                            attribute: Some(bk.to_string()),
                            before: Some(bv.to_string()),
                            after: Some(av.to_string()),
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
                    attribute: Some(bk.to_string()),
                    before: Some(bv.to_string()),
                    after: None,
                });
                b_iter.next();
            }
            (None, Some((ak, av))) => {
                out.push(BxmlDiffEntry {
                    path: node_path.to_owned(),
                    kind: BxmlDiffKind::AddedAttribute,
                    attribute: Some(ak.to_string()),
                    before: None,
                    after: Some(av.to_string()),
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
    ["id", "name"]
        .into_iter()
        .find_map(|key_attr| node.attr(key_attr).map(|v| (key_attr, v.to_owned())))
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

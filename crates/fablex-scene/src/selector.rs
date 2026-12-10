//! Attribute-keyed selector parser (`KeyedPath`) enforcing `schemas/patch.schema.json`
//! and strictly rejecting positional `[N]` indexing (`FX-E201`).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::data_doc::{is_valid_ident, DataDocument, DataNode};

/// Single equality predicate (`@attr='value'`) inside a [`PathSegment`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AttrPredicate {
    /// Attribute identifier (without leading `@`).
    pub attr: String,
    /// Unescaped literal value string.
    pub value: String,
}

/// Single element step in a [`KeyedPath`] (`Tag` or `Tag[@id='foo' and @tier='2']`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathSegment {
    /// Element tag identifier.
    pub tag: String,
    /// Zero or more attribute equality predicates combined with `and`.
    pub predicates: Vec<AttrPredicate>,
}

impl PathSegment {
    /// Returns `true` when `node` matches this segment's tag and all predicates.
    #[must_use]
    pub fn matches_node(&self, node: &DataNode) -> bool {
        if node.tag != self.tag {
            return false;
        }
        self.predicates.iter().all(|pred| {
            node.attributes
                .get(&pred.attr)
                .is_some_and(|val| val.matches_predicate(&pred.value))
        })
    }

    /// Formats this segment into canonical single-quoted form.
    #[must_use]
    pub fn canonical_string(&self) -> String {
        if self.predicates.is_empty() {
            return self.tag.clone();
        }
        let preds: Vec<String> = self
            .predicates
            .iter()
            .map(|p| {
                if p.value.contains('\'') {
                    format!("@{}=\"{}\"", p.attr, p.value)
                } else {
                    format!("@{}='{}'", p.attr, p.value)
                }
            })
            .collect();
        format!("{}[{}]", self.tag, preds.join(" and "))
    }
}

/// Validated attribute-keyed selector path (`Items/Weapon[@id='sword_iron']/@base_damage`).
///
/// Strictly rejects positional `[N]`, functions like `[last()]`, empty `[]`,
/// leading/trailing slashes, `//`, unquoted predicate values, and bare `@attr` paths.
#[derive(Debug, Clone, Eq)]
pub struct KeyedPath {
    /// Ordered element segments (at least 1).
    pub segments: Vec<PathSegment>,
    /// Optional trailing attribute target (`/@attr`).
    pub attr: Option<String>,
    raw: String,
    canonical: String,
}

impl KeyedPath {
    /// Maximum allowed selector length matching `schemas/patch.schema.json`.
    pub const MAX_LEN: usize = 2048;

    /// Parses and strictly validates an attribute-keyed selector string (`FX-E201`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let char_len = raw.chars().count();
        if char_len == 0 || char_len > Self::MAX_LEN {
            return Err(format!(
                "keyed selector length {char_len} must be between 1 and {}",
                Self::MAX_LEN
            ));
        }

        if raw.starts_with('/') || raw.ends_with('/') {
            return Err(format!(
                "keyed selector '{raw}' must not begin or end with '/'"
            ));
        }
        if raw.starts_with('@') {
            return Err(format!(
                "keyed selector '{raw}' must include at least one element segment before '@attr'"
            ));
        }
        if raw.bytes().any(|b| b <= 0x1F || b == 0x7F) {
            return Err("keyed selector must not contain control characters".to_owned());
        }

        let raw_parts = split_outside_quotes(raw)?;
        if raw_parts.is_empty() {
            return Err("keyed selector must contain at least one element segment".to_owned());
        }

        let mut segments: Vec<PathSegment> = Vec::with_capacity(raw_parts.len());
        let mut attr: Option<String> = None;

        for (idx, part) in raw_parts.iter().enumerate() {
            if part.is_empty() {
                return Err(format!(
                    "keyed selector '{raw}' contains an empty '//' segment"
                ));
            }
            let is_last = idx + 1 == raw_parts.len();
            if let Some(attr_name) = part.strip_prefix('@') {
                if !is_last {
                    return Err(format!(
                        "attribute selector '@{attr_name}' is only permitted as the final segment"
                    ));
                }
                if !is_valid_ident(attr_name) {
                    return Err(format!(
                        "invalid attribute identifier '@{attr_name}' in selector '{raw}'"
                    ));
                }
                attr = Some(attr_name.to_owned());
                break;
            }

            segments.push(parse_element_segment(part, raw)?);
        }

        if segments.is_empty() {
            return Err(format!(
                "keyed selector '{raw}' must start with an element segment"
            ));
        }

        let mut canonical = segments
            .iter()
            .map(PathSegment::canonical_string)
            .collect::<Vec<_>>()
            .join("/");
        if let Some(ref a) = attr {
            canonical.push_str("/@");
            canonical.push_str(a);
        }

        Ok(Self {
            segments,
            attr,
            raw: raw.to_owned(),
            canonical,
        })
    }

    /// Returns the original selector string as authored.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns the normalized canonical string representation for conflict matching.
    #[must_use]
    pub fn canonical_key(&self) -> &str {
        &self.canonical
    }

    /// Returns the canonical node-only path (without trailing `/@attr`).
    #[must_use]
    pub fn node_canonical_key(&self) -> String {
        self.segments
            .iter()
            .map(PathSegment::canonical_string)
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Returns the parent node's canonical [`KeyedPath`], or `None` for the root node.
    #[must_use]
    pub fn parent_node_path(&self) -> Option<Self> {
        let node_seg_count = self.segments.len();
        if node_seg_count <= 1 {
            return None;
        }
        let segs = self.segments[..node_seg_count - 1].to_vec();
        let canonical = segs
            .iter()
            .map(PathSegment::canonical_string)
            .collect::<Vec<_>>()
            .join("/");
        Some(Self {
            segments: segs,
            attr: None,
            raw: canonical.clone(),
            canonical,
        })
    }

    /// Returns the trailing attribute name, if this path targets an attribute (`/@attr`).
    #[must_use]
    pub fn target_attr(&self) -> Option<&str> {
        self.attr.as_deref()
    }

    /// Returns `true` if `self` refers to the same node/attribute or a strict descendant
    /// inside `ancestor` (used for `FX-E216` removed-subtree detection and `FX-E209` overlap).
    #[must_use]
    pub fn is_same_or_descendant_of(&self, ancestor: &Self) -> bool {
        if ancestor.attr.is_some() {
            return self.canonical == ancestor.canonical;
        }
        if self.segments.len() < ancestor.segments.len() {
            return false;
        }
        for (self_seg, anc_seg) in self.segments.iter().zip(ancestor.segments.iter()) {
            if self_seg.tag != anc_seg.tag {
                return false;
            }
            for anc_pred in &anc_seg.predicates {
                if !self_seg
                    .predicates
                    .iter()
                    .any(|sp| sp.attr == anc_pred.attr && sp.value == anc_pred.value)
                {
                    return false;
                }
            }
        }
        true
    }

    /// Returns `true` if two selector targets overlap (one is ancestor/same as the other).
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.is_same_or_descendant_of(other) || other.is_same_or_descendant_of(self)
    }

    /// Resolves all index-path chains `[child_idx_1, child_idx_2, ...]` from `doc.root`
    /// matching this selector's element segments.
    ///
    /// An empty inner `Vec<usize>` represents `doc.root` itself.
    #[must_use]
    pub fn resolve_node_paths(&self, doc: &DataDocument) -> Vec<Vec<usize>> {
        let Some(first) = self.segments.first() else {
            return Vec::new();
        };
        if !first.matches_node(&doc.root) {
            return Vec::new();
        }
        let mut current: Vec<Vec<usize>> = vec![Vec::new()];
        for seg in &self.segments[1..] {
            let mut next = Vec::new();
            for path in current {
                if let Some(node) = get_node_by_indices(&doc.root, &path) {
                    for (idx, child) in node.children.iter().enumerate() {
                        if seg.matches_node(child) {
                            let mut child_path = path.clone();
                            child_path.push(idx);
                            next.push(child_path);
                        }
                    }
                }
            }
            current = next;
            if current.is_empty() {
                break;
            }
        }
        current
    }
}

/// Borrows an element node inside `root` by child index path.
#[must_use]
pub fn get_node_by_indices<'a>(root: &'a DataNode, indices: &[usize]) -> Option<&'a DataNode> {
    let mut cur = root;
    for &idx in indices {
        cur = cur.children.get(idx)?;
    }
    Some(cur)
}

/// Mutably borrows an element node inside `root` by child index path.
#[must_use]
pub fn get_node_by_indices_mut<'a>(
    root: &'a mut DataNode,
    indices: &[usize],
) -> Option<&'a mut DataNode> {
    let mut cur = root;
    for &idx in indices {
        cur = cur.children.get_mut(idx)?;
    }
    Some(cur)
}

impl PartialEq for KeyedPath {
    fn eq(&self, other: &Self) -> bool {
        self.canonical == other.canonical
    }
}

impl std::hash::Hash for KeyedPath {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.canonical.hash(state);
    }
}

impl fmt::Display for KeyedPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

impl FromStr for KeyedPath {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for KeyedPath {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.raw)
    }
}

impl<'de> Deserialize<'de> for KeyedPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

fn split_outside_quotes(raw: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut in_quote: Option<u8> = None;
    let mut bracket_depth = 0usize;
    let mut start = 0usize;
    let bytes = raw.as_bytes();

    for (idx, &b) in bytes.iter().enumerate() {
        match in_quote {
            Some(q) => {
                if b == q {
                    in_quote = None;
                }
            }
            None => match b {
                b'\'' | b'"' => {
                    if bracket_depth == 0 {
                        return Err(format!(
                            "unexpected quote character outside predicate in '{raw}'"
                        ));
                    }
                    in_quote = Some(b);
                }
                b'[' => bracket_depth += 1,
                b']' => {
                    if bracket_depth == 0 {
                        return Err(format!("unmatched ']' in keyed selector '{raw}'"));
                    }
                    bracket_depth -= 1;
                }
                b'/' if bracket_depth == 0 => {
                    parts.push(&raw[start..idx]);
                    start = idx + 1;
                }
                _ => {}
            },
        }
    }

    if in_quote.is_some() {
        return Err(format!("unclosed quote literal in keyed selector '{raw}'"));
    }
    if bracket_depth != 0 {
        return Err(format!("unclosed '[' bracket in keyed selector '{raw}'"));
    }
    parts.push(&raw[start..]);
    Ok(parts)
}

fn parse_element_segment(segment: &str, full_path: &str) -> Result<PathSegment, String> {
    let Some(open_idx) = segment.find('[') else {
        if segment.contains(']') {
            return Err(format!(
                "unexpected ']' in segment '{segment}' of '{full_path}'"
            ));
        }
        if !is_valid_ident(segment) {
            return Err(format!(
                "invalid element tag identifier '{segment}' in selector '{full_path}'"
            ));
        }
        return Ok(PathSegment {
            tag: segment.to_owned(),
            predicates: Vec::new(),
        });
    };

    let tag = &segment[..open_idx];
    if !is_valid_ident(tag) {
        return Err(format!(
            "invalid element tag identifier '{tag}' in selector '{full_path}'"
        ));
    }
    let rest = &segment[open_idx..];
    if !rest.ends_with(']') {
        return Err(format!(
            "predicate block in segment '{segment}' must end with ']'"
        ));
    }
    let inner = &rest[1..rest.len() - 1];
    // Forbid chained brackets like [@id='a'][0] or [@id='a'][@b='c'] per schema
    if contains_unquoted_bracket(inner) {
        return Err(format!(
            "chained or nested bracket selectors (positional '[N]') are forbidden in '{full_path}'"
        ));
    }

    let predicates = parse_predicates(inner, full_path)?;
    Ok(PathSegment {
        tag: tag.to_owned(),
        predicates,
    })
}

fn contains_unquoted_bracket(s: &str) -> bool {
    let mut quote: Option<u8> = None;
    for &b in s.as_bytes() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'\'' || b == b'"' => quote = Some(b),
            None if b == b'[' || b == b']' => return true,
            None => {}
        }
    }
    false
}

fn parse_predicates(inner: &str, full_path: &str) -> Result<Vec<AttrPredicate>, String> {
    let mut cursor = inner.trim();
    if cursor.is_empty() {
        return Err(format!(
            "empty predicate '[]' is forbidden in keyed selector '{full_path}'"
        ));
    }

    let mut preds = Vec::new();
    loop {
        if !cursor.starts_with('@') {
            return Err(format!(
                "positional index or non-attribute predicate '{cursor}' is forbidden in keyed selector '{full_path}' (must use @attr='value')"
            ));
        }
        let after_at = &cursor[1..];
        let Some(eq_idx) = after_at.find('=') else {
            return Err(format!(
                "predicate '@{after_at}' must use '=' comparison in '{full_path}'"
            ));
        };
        let attr_raw = after_at[..eq_idx].trim_end_matches(' ');
        if !is_valid_ident(attr_raw) {
            return Err(format!(
                "invalid predicate attribute '@{attr_raw}' in '{full_path}'"
            ));
        }

        let after_eq = after_at[eq_idx + 1..].trim_start_matches(' ');
        let Some(quote_char) = after_eq.chars().next().filter(|c| *c == '\'' || *c == '"') else {
            return Err(format!(
                "predicate value for '@{attr_raw}' must be single- or double-quoted in '{full_path}'"
            ));
        };
        let after_open_quote = &after_eq[quote_char.len_utf8()..];
        let Some(close_idx) = after_open_quote.find(quote_char) else {
            return Err(format!(
                "unterminated quoted predicate value for '@{attr_raw}' in '{full_path}'"
            ));
        };
        let val_str = &after_open_quote[..close_idx];
        preds.push(AttrPredicate {
            attr: attr_raw.to_owned(),
            value: val_str.to_owned(),
        });

        let rem = &after_open_quote[close_idx + quote_char.len_utf8()..];
        let rem_trimmed = rem.trim();
        if rem_trimmed.is_empty() {
            break;
        }
        // Require ` +and +` separator matching schemas/patch.schema.json
        if !rem.starts_with(' ') {
            return Err(format!(
                "missing whitespace before 'and' combinator in '{full_path}'"
            ));
        }
        let after_space = rem.trim_start_matches(' ');
        let Some(after_and) = after_space.strip_prefix("and") else {
            return Err(format!(
                "unexpected predicate combinator '{after_space}' in '{full_path}' (only 'and' is allowed)"
            ));
        };
        if !after_and.starts_with(' ') {
            return Err(format!(
                "missing whitespace after 'and' combinator in '{full_path}'"
            ));
        }
        cursor = after_and.trim_start_matches(' ');
    }

    Ok(preds)
}

//! Plain-text XML files, for data patches.
//!
//! A patch sees the same tree as for binary XML. The text between an element's tags is its
//! attribute [`TEXT_ATTR`], so `<Price>120</Price>` is changed with `Price/@_text`.
//!
//! [`TextXml::patched`] does not write the file anew. It changes only the characters that a patch
//! asks for, so comments, indentation, line endings, quotes and the encoding stay as they are.
//!
//! A file that is not well-formed is refused with its line number. The exceptions are mistakes that
//! Forza's own files have: a loose `&`, and empty lines before the XML declaration. Nothing is
//! loaded from outside the file, and a DOCTYPE that declares entities is refused.

use std::collections::BTreeSet;
use std::ops::Range;

use fablex_formats::bxml::{BXML_MAGIC, MAX_BXML_DEPTH, MAX_BXML_NODES};
use fablex_scene::{DataDocument, DataNode, NodeOrigin, TypedValue};

/// The attribute that stands for the text between an element's tags.
///
/// Only an element without child elements has it. An element with a real attribute of this name
/// keeps that one, and its text cannot be patched.
pub const TEXT_ATTR: &str = "_text";

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";
const UTF16_LE_BOM: &[u8] = b"\xFF\xFE";
const UTF16_BE_BOM: &[u8] = b"\xFE\xFF";

/// A plain-text XML file, with the place of everything that a patch can change.
#[derive(Debug, Clone)]
pub struct TextXml {
    text: String,
    encoding: Encoding,
    /// The file names an encoding that is only known to agree on ASCII.
    ascii_only: bool,
    /// In document order. The first is the root.
    elements: Vec<Element>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

#[derive(Debug, Clone)]
struct Element {
    name: Range<usize>,
    attributes: Vec<Attribute>,
    /// Where a new attribute goes.
    attributes_end: usize,
    /// Between the tags. For `<a/>` it is the `/>`.
    content: Range<usize>,
    /// The name in the end tag. `None` for `<a/>`.
    end_name: Option<Range<usize>>,
    /// From `<` to the last `>`.
    span: Range<usize>,
    children: Vec<usize>,
    text: Text,
}

#[derive(Debug, Clone)]
struct Attribute {
    name: String,
    value: String,
    /// Between the quotes.
    raw: Range<usize>,
}

/// Text directly inside an element. White space alone does not count.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Text {
    None,
    /// One stretch, without the white space around it, or one whole CDATA section.
    One {
        raw: Range<usize>,
        value: String,
    },
    /// Split up by comments, CDATA sections or child elements.
    Pieces,
}

type Edit = (Range<usize>, String);

impl TextXml {
    /// Whether `bytes` start like XML text: a `<` after a byte order mark and white space.
    #[must_use]
    pub fn is_likely(bytes: &[u8]) -> bool {
        if bytes.starts_with(&BXML_MAGIC) {
            return false;
        }
        let bytes = bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes);
        let utf16 = bytes.starts_with(UTF16_LE_BOM) || bytes.starts_with(UTF16_BE_BOM);
        // A half of a UTF-16 character of white space is a zero.
        let first = bytes[if utf16 { 2 } else { 0 }..]
            .iter()
            .find(|b| !b.is_ascii_whitespace() && !(utf16 && **b == 0));
        first == Some(&b'<')
    }

    /// Reads a file. The error says what is wrong, and on which line.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let (text, encoding) = decode(bytes)?;
        let mut parser = Parser {
            text: &text,
            at: 0,
            elements: Vec::new(),
        };
        let ascii_only = parser
            .document(encoding)
            .map_err(|(at, reason)| format!("line {}: {reason}", line(&text, at)))?;
        let elements = parser.elements;
        Ok(Self {
            text,
            encoding,
            ascii_only,
            elements,
        })
    }

    /// Every value as `(tag, attribute, value)`, in document order, with an element's text under
    /// [`TEXT_ATTR`].
    pub fn values(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.elements.iter().flat_map(|element| {
            let tag = &self.text[element.name.clone()];
            let attributes = element.attributes.iter();
            attributes
                .map(move |a| (tag, a.name.as_str(), a.value.as_str()))
                .chain(element.patchable_text().map(|(_, v)| (tag, TEXT_ATTR, v)))
        })
    }

    /// The tree that patches work on. Each node's [`DataNode::origin`] is its element here.
    #[must_use]
    pub fn to_data_document(&self) -> DataDocument {
        // Children come after their parent, so walking backwards has them ready.
        let mut nodes: Vec<Option<DataNode>> = vec![None; self.elements.len()];
        for (i, element) in self.elements.iter().enumerate().rev() {
            let mut node = DataNode::new(&self.text[element.name.clone()]);
            node.origin = NodeOrigin(Some(i));
            for attribute in &element.attributes {
                let value = TypedValue::infer_from_attr_string(&attribute.value);
                node.attributes.insert(attribute.name.clone(), value);
            }
            if let Some((_, value)) = element.patchable_text() {
                let value = TypedValue::infer_from_attr_string(value);
                node.attributes.insert(TEXT_ATTR.to_owned(), value);
            }
            node.children = element
                .children
                .iter()
                .filter_map(|&child| nodes[child].take())
                .collect();
            nodes[i] = Some(node);
        }
        let root = nodes.first_mut().and_then(Option::take);
        DataDocument::new(root.expect("a parsed file has a root"))
    }

    /// This file with the changes in `doc`, a patched copy of [`Self::to_data_document`].
    pub fn patched(&self, doc: &DataDocument) -> Result<Vec<u8>, String> {
        if doc.root.origin.0 != Some(0) {
            return Err("the root element is not the file's own".to_owned());
        }
        let mut edits: Vec<Edit> = Vec::new();
        let mut open = vec![(&doc.root, 0)];
        while let Some((node, index)) = open.pop() {
            let element = &self.elements[index];
            if self.text[element.name.clone()] != node.tag {
                check_name(&node.tag)?;
                edits.push((element.name.clone(), node.tag.clone()));
                if let Some(end) = &element.end_name {
                    edits.push((end.clone(), node.tag.clone()));
                }
            }
            self.edit_attributes(node, element, &mut edits)?;
            self.edit_text(node, element, &mut edits)?;
            self.edit_children(node, element, &mut edits, &mut open)?;
        }
        // An insertion goes before a change that starts at the same place.
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        let mut out = String::with_capacity(self.text.len() + 256);
        let mut at = 0;
        for (range, new) in edits {
            let kept = self.text.get(at..range.start);
            out.push_str(kept.ok_or("two changes overlap")?);
            out.push_str(&new);
            at = range.end;
        }
        out.push_str(&self.text[at..]);
        Ok(encode(&out, self.encoding))
    }

    fn edit_attributes(
        &self,
        node: &DataNode,
        element: &Element,
        edits: &mut Vec<Edit>,
    ) -> Result<(), String> {
        let mut end_of_previous = element.name.end;
        for attribute in &element.attributes {
            let end = attribute.raw.end + 1;
            match node.attributes.get(&attribute.name) {
                None => edits.push((end_of_previous..end, String::new())),
                Some(value) if TypedValue::infer_from_attr_string(&attribute.value) != *value => {
                    let quote = &self.text[attribute.raw.end..end];
                    let new = self.escape(value, quote.chars().next())?;
                    edits.push((attribute.raw.clone(), new));
                }
                Some(_) => {}
            }
            end_of_previous = end;
        }
        for (name, value) in &node.attributes {
            if element.has_attribute(name) || name == TEXT_ATTR {
                continue;
            }
            check_name(name)?;
            let value = self.escape(value, Some('"'))?;
            let at = element.attributes_end;
            edits.push((at..at, format!(" {name}=\"{value}\"")));
        }
        Ok(())
    }

    fn edit_text(
        &self,
        node: &DataNode,
        element: &Element,
        edits: &mut Vec<Edit>,
    ) -> Result<(), String> {
        if element.has_attribute(TEXT_ATTR) {
            return Ok(());
        }
        let wanted = node.attributes.get(TEXT_ATTR);
        if wanted.is_some() && !node.children.is_empty() {
            return Err(both_kinds(&node.tag));
        }
        match (element.patchable_text(), wanted) {
            (Some((raw, _)), None) => edits.push((raw.clone(), String::new())),
            (Some((raw, old)), Some(new)) => {
                if TypedValue::infer_from_attr_string(old) != *new {
                    edits.push((raw.clone(), self.escape(new, None)?));
                }
            }
            (None, None) => {}
            (None, Some(_)) if element.text != Text::None => {
                return Err(format!(
                    "the text of <{}> is in several pieces, so it cannot be patched",
                    node.tag
                ));
            }
            (None, Some(new)) => {
                let new = self.escape(new, None)?;
                edits.push(element.insertion(&node.tag, new));
            }
        }
        Ok(())
    }

    fn edit_children<'a>(
        &self,
        node: &'a DataNode,
        element: &Element,
        edits: &mut Vec<Edit>,
        open: &mut Vec<(&'a DataNode, usize)>,
    ) -> Result<(), String> {
        let indent = element.children.first().map_or("", |&first| {
            let start = self.elements[first].span.start;
            &self.text[self.line_break_before(start)..start]
        });
        let mut remaining = element.children.iter().copied();
        let mut at = element.content.start;
        let mut into_empty = String::new();
        for child in &node.children {
            let Some(origin) = child.origin.0 else {
                let new = self.render(child)?;
                if element.end_name.is_none() {
                    into_empty.push_str(&new);
                } else {
                    edits.push((at..at, format!("{indent}{new}")));
                }
                continue;
            };
            loop {
                let next = remaining.next().ok_or("an element was moved")?;
                at = self.elements[next].span.end;
                if next == origin {
                    break;
                }
                edits.push(self.removal(next));
            }
            open.push((child, origin));
        }
        edits.extend(remaining.map(|gone| self.removal(gone)));
        if !into_empty.is_empty() {
            edits.push(element.insertion(&node.tag, into_empty));
        }
        Ok(())
    }

    /// An element's removal, with its line if nothing comes before it there.
    fn removal(&self, element: usize) -> Edit {
        let span = &self.elements[element].span;
        (self.line_break_before(span.start)..span.end, String::new())
    }

    /// Where the line break before `at` starts, if only white space is between them. Else `at`.
    fn line_break_before(&self, at: usize) -> usize {
        let before = self.text[..at].trim_end_matches([' ', '\t']);
        match before.strip_suffix('\n') {
            // Some of Forza's files end their lines with two carriage returns.
            Some(line) => line.trim_end_matches('\r').len(),
            None => at,
        }
    }

    /// A node that a patch added, on one line.
    fn render(&self, node: &DataNode) -> Result<String, String> {
        enum Step<'a> {
            Open(&'a DataNode),
            Close(&'a str),
        }
        let mut out = String::new();
        let mut steps = vec![Step::Open(node)];
        while let Some(step) = steps.pop() {
            let node = match step {
                Step::Open(node) => node,
                Step::Close(tag) => {
                    out.push_str(&format!("</{tag}>"));
                    continue;
                }
            };
            check_name(&node.tag)?;
            out.push('<');
            out.push_str(&node.tag);
            for (name, value) in node.attributes.iter().filter(|(n, _)| *n != TEXT_ATTR) {
                check_name(name)?;
                let value = self.escape(value, Some('"'))?;
                out.push_str(&format!(" {name}=\"{value}\""));
            }
            let text = node.attributes.get(TEXT_ATTR);
            if text.is_none() && node.children.is_empty() {
                out.push_str("/>");
                continue;
            }
            out.push('>');
            if let Some(text) = text {
                if !node.children.is_empty() {
                    return Err(both_kinds(&node.tag));
                }
                out.push_str(&self.escape(text, None)?);
            }
            steps.push(Step::Close(&node.tag));
            steps.extend(node.children.iter().rev().map(Step::Open));
        }
        Ok(out)
    }

    /// `value` as it stands in the file, between `quote`s or as an element's text.
    fn escape(&self, value: &TypedValue, quote: Option<char>) -> Result<String, String> {
        let value = value.to_attr_string().ok_or("a value is not a number")?;
        let mut out = String::with_capacity(value.len());
        for c in value.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' if quote == Some(c) => out.push_str("&quot;"),
                '\'' if quote == Some(c) => out.push_str("&apos;"),
                // A reader turns these into spaces or line feeds.
                '\r' => out.push_str("&#13;"),
                '\t' | '\n' if quote.is_some() => out.push_str(&format!("&#{};", u32::from(c))),
                _ if !is_xml_char(c) => {
                    return Err(format!(
                        "XML cannot hold the character U+{:04X}",
                        u32::from(c)
                    ));
                }
                _ if self.ascii_only && !c.is_ascii() => {
                    out.push_str(&format!("&#{};", u32::from(c)));
                }
                _ => out.push(c),
            }
        }
        Ok(out)
    }
}

impl Element {
    fn has_attribute(&self, name: &str) -> bool {
        self.attributes.iter().any(|a| a.name == name)
    }

    fn patchable_text(&self) -> Option<(&Range<usize>, &str)> {
        match &self.text {
            Text::One { raw, value }
                if self.children.is_empty() && !self.has_attribute(TEXT_ATTR) =>
            {
                Some((raw, value))
            }
            _ => None,
        }
    }

    /// Puts `new` in front of the content.
    fn insertion(&self, tag: &str, new: String) -> Edit {
        if self.end_name.is_some() {
            (self.content.start..self.content.start, new)
        } else {
            (self.content.clone(), format!(">{new}</{tag}>"))
        }
    }
}

fn both_kinds(tag: &str) -> String {
    format!("<{tag}> would hold both text and child elements")
}

/// The names that a patch can write (`ident` in `schemas/patch.schema.json`).
fn check_name(name: &str) -> Result<(), String> {
    let first = |c: char| c.is_ascii_alphabetic() || c == '_';
    let rest = |c: char| first(c) || c.is_ascii_digit() || matches!(c, '.' | '-');
    if name.starts_with(first) && name.chars().all(rest) {
        Ok(())
    } else {
        Err(format!("'{name}' is not a name that XML allows"))
    }
}

fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{FFFD}' | '\u{10000}'..)
}

fn line(text: &str, at: usize) -> usize {
    let before = &text.as_bytes()[..at.min(text.len())];
    1 + before.iter().filter(|b| **b == b'\n').count()
}

fn decode(bytes: &[u8]) -> Result<(String, Encoding), String> {
    let utf16 = |half: fn([u8; 2]) -> u16| {
        let (pairs, rest) = bytes[2..].as_chunks::<2>();
        if !rest.is_empty() {
            return Err("its UTF-16 text is cut off".to_owned());
        }
        char::decode_utf16(pairs.iter().map(|p| half(*p)))
            .collect::<Result<String, _>>()
            .map_err(|_| "its UTF-16 text is damaged".to_owned())
    };
    if bytes.starts_with(UTF16_LE_BOM) {
        return Ok((utf16(u16::from_le_bytes)?, Encoding::Utf16Le));
    }
    if bytes.starts_with(UTF16_BE_BOM) {
        return Ok((utf16(u16::from_be_bytes)?, Encoding::Utf16Be));
    }
    let (rest, encoding) = match bytes.strip_prefix(UTF8_BOM) {
        Some(rest) => (rest, Encoding::Utf8Bom),
        None => (bytes, Encoding::Utf8),
    };
    match std::str::from_utf8(rest) {
        Ok(text) => Ok((text.to_owned(), encoding)),
        Err(_) => Err("its text is neither UTF-8 nor UTF-16".to_owned()),
    }
}

fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    let utf16 = |bom: &[u8], halves: fn(u16) -> [u8; 2]| {
        let mut out = bom.to_vec();
        out.extend(text.encode_utf16().flat_map(halves));
        out
    };
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => [UTF8_BOM, text.as_bytes()].concat(),
        Encoding::Utf16Le => utf16(UTF16_LE_BOM, u16::to_le_bytes),
        Encoding::Utf16Be => utf16(UTF16_BE_BOM, u16::to_be_bytes),
    }
}

/// A place in the text, and what is wrong there.
type Problem = (usize, String);

struct Parser<'a> {
    text: &'a str,
    at: usize,
    elements: Vec<Element>,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn fail<T>(&self, reason: impl Into<String>) -> Result<T, Problem> {
        Err((self.at, reason.into()))
    }

    fn skip_space(&mut self) {
        self.at = self.text.len() - self.rest().trim_start_matches(is_space).len();
    }

    /// Moves behind the next `end`, and returns the place of what was before it.
    fn until(&mut self, end: &str, what: &str) -> Result<Range<usize>, Problem> {
        let start = self.at;
        match self.rest().find(end) {
            Some(length) => {
                self.at += length + end.len();
                Ok(start..start + length)
            }
            None => self.fail(format!("{what} has no end")),
        }
    }

    fn name(&mut self) -> Result<Range<usize>, Problem> {
        let start = self.at;
        let ends = |c: char| is_space(c) || "<>/=\"'&?!".contains(c);
        let length = self.rest().find(ends).unwrap_or(self.rest().len());
        let good = |c: char| c.is_alphabetic() || matches!(c, '_' | ':');
        if !self.rest()[..length].starts_with(good) {
            return self.fail("a name is missing or starts with a wrong character");
        }
        self.at += length;
        Ok(start..self.at)
    }

    /// Reads everything. Returns [`TextXml::ascii_only`].
    fn document(&mut self, encoding: Encoding) -> Result<bool, Problem> {
        if let Some(bad) = self.text.find(|c| !is_xml_char(c)) {
            return Err((bad, "it holds a character that XML does not allow".into()));
        }
        let mut ascii_only = false;
        self.skip_space();
        if self.rest().starts_with("<?xml") && self.rest()[5..].starts_with(is_space) {
            let declaration = self.until("?>", "the XML declaration")?;
            let named = declared_encoding(&self.text[declaration]).unwrap_or("utf-8");
            let utf16 = matches!(encoding, Encoding::Utf16Le | Encoding::Utf16Be);
            ascii_only = !utf16
                && !["utf-8", "utf8"]
                    .iter()
                    .any(|n| named.eq_ignore_ascii_case(n));
            if ascii_only && !self.text.is_ascii() {
                return self.fail(format!("it is not clear how to read text in '{named}'"));
            }
        }
        // Elements whose end tag has not come yet.
        let mut open: Vec<usize> = Vec::new();
        loop {
            let start = self.at;
            let length = self.rest().find('<').unwrap_or(self.rest().len());
            self.at += length;
            self.add_text(&open, start..self.at)?;
            let rest = self.rest();
            if rest.is_empty() {
                break;
            } else if rest.starts_with("<!--") {
                self.at += 4;
                self.until("-->", "a comment")?;
            } else if rest.starts_with("<?") {
                self.until("?>", "a processing instruction")?;
            } else if rest.starts_with("<![CDATA[") {
                self.at += 9;
                let inner = self.until("]]>", "a CDATA section")?;
                let Some(&element) = open.last() else {
                    return self.fail("there is text outside the root element");
                };
                let value = self.text[inner].replace("\r\n", "\n");
                self.set_text(element, start + length..self.at, value);
            } else if rest.starts_with("<!") {
                self.doctype()?;
            } else if rest.starts_with("</") {
                self.end_tag(&mut open)?;
            } else {
                self.start_tag(&mut open)?;
            }
        }
        if let Some(&element) = open.last() {
            let name = self.elements[element].name.clone();
            return Err((name.start, format!("<{}> has no end tag", &self.text[name])));
        }
        if self.elements.is_empty() {
            return self.fail("it has no elements");
        }
        Ok(ascii_only)
    }

    fn add_text(&mut self, open: &[usize], range: Range<usize>) -> Result<(), Problem> {
        let chunk = &self.text[range.clone()];
        let text = chunk.trim_matches(is_space);
        if text.is_empty() {
            return Ok(());
        }
        let start = range.end - chunk.trim_start_matches(is_space).len();
        let Some(&element) = open.last() else {
            return Err((start, "there is text outside the root element".into()));
        };
        let value = unescape(text, false).map_err(|reason| (start, reason))?;
        self.set_text(element, start..start + text.len(), value);
        Ok(())
    }

    fn set_text(&mut self, element: usize, raw: Range<usize>, value: String) {
        let text = &mut self.elements[element].text;
        *text = match text {
            Text::None => Text::One { raw, value },
            _ => Text::Pieces,
        };
    }

    fn doctype(&mut self) -> Result<(), Problem> {
        if !self.rest().starts_with("<!DOCTYPE") || !self.elements.is_empty() {
            return self.fail("'<!' starts nothing that belongs here");
        }
        let mut quote = None;
        for (i, c) in self.rest().char_indices() {
            match (quote, c) {
                (None, '"' | '\'') => quote = Some(c),
                (Some(q), _) if q == c => quote = None,
                (None, '[') => return self.fail("its DOCTYPE has declarations"),
                (None, '>') => {
                    self.at += i + 1;
                    return Ok(());
                }
                _ => {}
            }
        }
        self.fail("the DOCTYPE has no end")
    }

    fn start_tag(&mut self, open: &mut Vec<usize>) -> Result<(), Problem> {
        if open.is_empty() && !self.elements.is_empty() {
            return self.fail("there is a second root element");
        }
        if open.len() >= MAX_BXML_DEPTH || self.elements.len() >= MAX_BXML_NODES {
            return self.fail("it has too many elements, or they are nested too deep");
        }
        let start = self.at;
        self.at += 1;
        let name = self.name()?;
        let mut attributes: Vec<Attribute> = Vec::new();
        let mut names = BTreeSet::new();
        let mut attributes_end = self.at;
        loop {
            let before = self.at;
            self.skip_space();
            if self.rest().starts_with('>') || self.rest().starts_with("/>") {
                break;
            }
            if self.at == before {
                return self.fail("a space, '>' or '/>' is missing in a tag");
            }
            let attribute = self.attribute()?;
            if !names.insert(attribute.name.clone()) {
                return self.fail(format!("the attribute '{}' occurs twice", attribute.name));
            }
            attributes.push(attribute);
            attributes_end = self.at;
        }
        let index = self.elements.len();
        if let Some(&parent) = open.last() {
            self.elements[parent].children.push(index);
        }
        let is_empty = self.rest().starts_with('/');
        let tag_end = self.at;
        self.at += if is_empty { 2 } else { 1 };
        if !is_empty {
            open.push(index);
        }
        // The end tag sets the real values for an element that has one.
        self.elements.push(Element {
            name,
            attributes,
            attributes_end,
            content: if is_empty {
                tag_end..self.at
            } else {
                self.at..self.at
            },
            end_name: None,
            span: start..self.at,
            children: Vec::new(),
            text: Text::None,
        });
        Ok(())
    }

    fn attribute(&mut self) -> Result<Attribute, Problem> {
        let name = self.name()?;
        self.skip_space();
        if !self.rest().starts_with('=') {
            return self.fail("an attribute has no value");
        }
        self.at += 1;
        self.skip_space();
        let quote = match self.rest().as_bytes().first() {
            Some(b'"') => "\"",
            Some(b'\'') => "'",
            _ => return self.fail("an attribute's value has no quotes"),
        };
        self.at += 1;
        let raw = self.until(quote, "an attribute's value")?;
        let value = &self.text[raw.clone()];
        if value.contains('<') {
            return Err((raw.start, "an attribute's value holds a '<'".into()));
        }
        Ok(Attribute {
            name: self.text[name].to_owned(),
            value: unescape(value, true).map_err(|reason| (raw.start, reason))?,
            raw,
        })
    }

    fn end_tag(&mut self, open: &mut Vec<usize>) -> Result<(), Problem> {
        let start = self.at;
        self.at += 2;
        let name = self.name()?;
        let Some(index) = open.pop() else {
            return Err((start, "an end tag has no start tag".into()));
        };
        let expected = &self.text[self.elements[index].name.clone()];
        if self.text[name.clone()] != *expected {
            return Err((
                start,
                format!("</{expected}> is missing before this end tag"),
            ));
        }
        self.skip_space();
        if !self.rest().starts_with('>') {
            return self.fail("an end tag has no '>'");
        }
        self.at += 1;
        let element = &mut self.elements[index];
        element.content.end = start;
        element.end_name = Some(name);
        element.span.end = self.at;
        Ok(())
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

fn declared_encoding(declaration: &str) -> Option<&str> {
    let (_, rest) = declaration.split_once("encoding")?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    rest[1..].split_once(quote).map(|(name, _)| name)
}

/// Resolves references and line endings, as an XML reader does.
fn unescape(raw: &str, in_attribute: bool) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find(['&', '\r', '\n', '\t']) {
        out.push_str(&rest[..at]);
        let found = &rest[at..];
        if let Some(after) = found.strip_prefix('&') {
            let ends = |c: char| !(c.is_alphanumeric() || matches!(c, '#' | '_' | '-' | '.'));
            let length = after.find(ends).unwrap_or(after.len());
            let (name, end) = after.split_at(length);
            // A game's own files can hold a loose '&'. It stands for itself.
            let Some(end) = end.strip_prefix(';').filter(|_| !name.is_empty()) else {
                out.push('&');
                rest = after;
                continue;
            };
            let c = resolve(name)
                .ok_or_else(|| format!("'&{name};' is not a reference that XML knows"))?;
            out.push(c);
            rest = end;
            continue;
        }
        let length = if found.starts_with("\r\n") { 2 } else { 1 };
        out.push(match (in_attribute, found.starts_with('\t')) {
            (true, _) => ' ',
            (false, true) => '\t',
            (false, false) => '\n',
        });
        rest = &found[length..];
    }
    out.push_str(rest);
    Ok(out)
}

fn resolve(reference: &str) -> Option<char> {
    let number = match reference {
        "amp" => return Some('&'),
        "lt" => return Some('<'),
        "gt" => return Some('>'),
        "quot" => return Some('"'),
        "apos" => return Some('\''),
        _ => reference.strip_prefix('#')?,
    };
    let (digits, radix) = match number.strip_prefix('x') {
        Some(hex) => (hex, 16),
        None => (number, 10),
    };
    if !digits.starts_with(|c: char| c.is_digit(radix)) {
        return None;
    }
    let code = u32::from_str_radix(digits, radix).ok()?;
    char::from_u32(code).filter(|c| is_xml_char(*c))
}

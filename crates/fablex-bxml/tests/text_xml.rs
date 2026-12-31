//! Patches on plain-text XML: only what a patch changes may differ in the file.

use std::collections::BTreeSet;

use fablex_bridge_api::VPath;
use fablex_bxml::TextXml;
use fablex_scene::{
    DataDocument, DataNode, ModPatch, PatchDocument, PatchEngine, Severity, TypedValue,
};
use serde_json::{json, Value};

const SHOP: &str = "\r\n<!-- Prices in gold -->\r\n<Shop open='true'>\r\n    <Item id=\"sword\" price=\"120\"  weight=\"2.50\" />\r\n    <!-- Rare -->\r\n    <Item id=\"bow\" price=\"80\"><Note>  Made of yew &amp; ash </Note></Item>\r\n    <Tax>0.10</Tax>\r\n</Shop>\r\n";

fn apply(bytes: &[u8], operations: &Value) -> Result<Vec<u8>, String> {
    let file = TextXml::parse(bytes)?;
    let target = VPath::new("Data/Shop.xml").unwrap();
    let document = PatchDocument::from_json_value(
        json!({ "schema_version": 1, "target": target.as_str(), "operations": operations }),
        "mod_a",
        None,
    )
    .unwrap();
    let patch = ModPatch {
        mod_id: "mod_a".into(),
        source_location: None,
        document,
    };
    let loaded = BTreeSet::from(["mod_a".to_owned()]);
    let result =
        PatchEngine::apply_to_document(&target, &file.to_data_document(), &[patch], &loaded, None);
    assert!(
        result
            .diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error),
        "{:?}",
        result.diagnostics
    );
    file.patched(&result.document.unwrap())
}

/// Applies `operations` to `before`, and checks the whole result.
#[track_caller]
fn becomes(before: &str, operations: &Value, after: &str) {
    let out = apply(before.as_bytes(), operations).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), after);
}

/// As [`becomes`], where the only change to [`SHOP`] is `old` to `new`.
#[track_caller]
fn shop(operation: Value, old: &str, new: &str) {
    assert_eq!(SHOP.matches(old).count(), 1, "{old}");
    becomes(SHOP, &json!([operation]), &SHOP.replace(old, new));
}

fn set(path: &str, value: impl Into<Value>) -> Value {
    json!({ "op": "set", "path": path, "value": value.into() })
}

fn view(text: &str) -> DataNode {
    TextXml::parse(text.as_bytes())
        .unwrap()
        .to_data_document()
        .root
}

fn refusal(bytes: &[u8]) -> String {
    TextXml::parse(bytes).expect_err("must be refused")
}

#[test]
fn an_unchanged_file_keeps_every_byte() {
    let file = TextXml::parse(SHOP.as_bytes()).unwrap();
    let out = file.patched(&file.to_data_document()).unwrap();
    assert_eq!(out, SHOP.as_bytes());
}

#[test]
fn values_change_in_place() {
    shop(
        json!({ "op": "multiply", "path": "Shop/Item[@id='sword']/@price", "value": 2 }),
        "price=\"120\"",
        "price=\"240\"",
    );
    shop(set("Shop/@open", false), "open='true'", "open='false'");
    shop(set("Shop/Tax/@_text", 0.25), "0.10", "0.25");
    shop(
        set("Shop/Item[@id='bow']/Note/@_text", "a < b"),
        "Made of yew &amp; ash",
        "a &lt; b",
    );
}

#[test]
fn attributes_come_and_go() {
    shop(
        json!({ "op": "remove", "path": "Shop/Item[@id='sword']/@weight" }),
        "  weight=\"2.50\"",
        "",
    );
    shop(
        set("Shop/Item[@id='sword']/@name", "\"A\"\t'B'"),
        "\"2.50\" />",
        "\"2.50\" name=\"&quot;A&quot;&#9;'B'\" />",
    );
    shop(set("Shop/Tax/@kind", "vat"), "<Tax>", "<Tax kind=\"vat\">");
}

#[test]
fn elements_come_and_go_with_their_lines() {
    shop(
        json!({ "op": "remove", "path": "Shop/Item[@id='sword']" }),
        "\r\n    <Item id=\"sword\" price=\"120\"  weight=\"2.50\" />",
        "",
    );
    let shield = json!({ "tag": "Item", "attrs": { "id": "shield" }, "children": [
        { "tag": "Note", "attrs": { "_text": "R&D", "lang": "en" } }, { "tag": "Old" }
    ] });
    let written = "<Item id=\"shield\"><Note lang=\"en\">R&amp;D</Note><Old/></Item>";
    for (op, path, old, new) in [
        (
            "append",
            "Shop",
            "</Tax>",
            format!("</Tax>\r\n    {written}"),
        ),
        (
            "prepend",
            "Shop",
            "'true'>",
            format!("'true'>\r\n    {written}"),
        ),
        (
            "insert_after",
            "Shop/Item[@id='sword']",
            "\"2.50\" />",
            format!("\"2.50\" />\r\n    {written}"),
        ),
        (
            "insert_before",
            "Shop/Tax",
            "</Item>",
            format!("</Item>\r\n    {written}"),
        ),
    ] {
        shop(
            json!({ "op": op, "path": path, "value": shield }),
            old,
            &new,
        );
    }
}

#[test]
fn an_element_without_an_end_tag_gets_one_when_it_needs_it() {
    let child = json!([{ "op": "append", "path": "A/B", "value": { "tag": "C" } }]);
    becomes("<A><B x='1' /></A>", &child, "<A><B x='1' ><C/></B></A>");
    let text = json!([set("A/B/@_text", 5), set("A/B/@y", 2)]);
    becomes("<A><B/></A>", &text, "<A><B y=\"2\">5</B></A>");
    becomes("<A><B></B></A>", &text, "<A><B y=\"2\">5</B></A>");
}

#[test]
fn several_changes_in_one_place_keep_their_order() {
    let node = |tag: &str| json!({ "tag": tag });
    becomes(
        "<A><B x='1'/><C/><B x='2'>t</B></A>",
        &json!([
            { "op": "insert_after", "path": "A/B[@x='1']", "value": node("N1") },
            { "op": "insert_before", "path": "A/C", "value": node("N2") },
            { "op": "remove", "path": "A/C" },
            { "op": "upsert", "path": "A/B[@x='2']", "value": { "tag": "B", "attrs": { "y": 3 } } },
            { "op": "remove", "path": "A/B[@x='1']/@x" },
        ]),
        "<A><B/><N1/><N2/><B x='2' y=\"3\">t</B></A>",
    );
}

#[test]
fn what_the_tree_does_not_show_stays_with_its_element() {
    // The two <B> look the same to a patch, apart from x.
    becomes(
        "<A><B id='b' x='1'>one<!-- 1 -->two</B><B id='b' x='2'><?p 2?><![CDATA[<3]]></B></A>",
        &json!([
            { "op": "remove", "path": "A/B[@x='1']" },
            set("A/B[@x='2']/@y", 7),
        ]),
        "<A><B id='b' x='2' y=\"7\"><?p 2?><![CDATA[<3]]></B></A>",
    );
}

#[test]
fn the_tree_shows_values_as_an_xml_reader_does() {
    let root = view(
        "<?xml version=\"1.0\" ?>\n<!DOCTYPE A SYSTEM \"a>b.dtd\">\n<A a='&#65;&lt;&#x42;' b='x\r\ny' n='7'>\n <T> 2.50 </T><C><![CDATA[a & b]]></C><M>x<B/>y</M><R _text='real'>t</R></A>",
    );
    let string = |s: &str| TypedValue::String(s.into());
    assert_eq!(root.attributes["a"], string("A<B"));
    assert_eq!(root.attributes["b"], string("x y"));
    assert_eq!(root.attributes["n"], TypedValue::I32(7));
    let texts: Vec<_> = root
        .children
        .iter()
        .map(|c| c.attributes.get("_text"))
        .collect();
    assert_eq!(
        texts,
        [
            Some(&TypedValue::F32(2.5)),
            Some(&string("a & b")),
            None,
            Some(&string("real"))
        ]
    );
}

/// Forza Horizon 6 has files like these.
#[test]
fn a_loose_ampersand_and_doubled_carriage_returns_are_kept() {
    let text = "<A n='R & D &amp; &'>\r\r\n  <B/>\r\r\n  <C/>\r\r\n</A>";
    let name = TypedValue::String("R & D & &".into());
    assert_eq!(view(text).attributes["n"], name);
    becomes(
        text,
        &json!([
            { "op": "remove", "path": "A/B" },
            { "op": "append", "path": "A", "value": { "tag": "D" } },
        ]),
        "<A n='R & D &amp; &'>\r\r\n  <C/>\r\r\n  <D/>\r\r\n</A>",
    );
}

#[test]
fn the_encoding_is_kept() {
    let text = "<A n='é'>ß</A>";
    let change = json!([set("A/@_text", "ü𝄞")]);
    let wanted = "<A n='é'>ü𝄞</A>";
    let bom = |text: &str| format!("\u{FEFF}{text}");
    assert_eq!(
        apply(bom(text).as_bytes(), &change).unwrap(),
        bom(wanted).as_bytes()
    );
    let to_bytes: [fn(u16) -> [u8; 2]; 2] = [u16::to_le_bytes, u16::to_be_bytes];
    for halves in to_bytes {
        let utf16 = |text: &str| -> Vec<u8> { bom(text).encode_utf16().flat_map(halves).collect() };
        assert!(TextXml::is_likely(&utf16(&format!("\n{text}"))));
        assert_eq!(apply(&utf16(text), &change).unwrap(), utf16(wanted));
    }
    // The characters above 127 of this encoding are not known, so none are written.
    let latin = "<?xml version='1.0' encoding='windows-1252'?><A>x</A>";
    becomes(latin, &change, &latin.replace(">x<", ">&#252;&#119070;<"));
    assert!(refusal(latin.replace(">x<", ">é<").as_bytes()).contains("windows-1252"));
}

#[test]
fn a_change_that_xml_cannot_hold_is_an_error() {
    for (before, change, reason) in [
        (
            "<A>5</A>",
            json!({ "op": "append", "path": "A", "value": { "tag": "B" } }),
            "both text and",
        ),
        ("<A><B/></A>", set("A/@_text", 5), "both text and"),
        ("<A>5<!-- -->6</A>", set("A/@_text", 5), "several pieces"),
        ("<A/>", set("A/@x", "\u{1}"), "U+0001"),
    ] {
        let error = apply(before.as_bytes(), &json!([change])).expect_err(before);
        assert!(error.contains(reason), "{before}: {error}");
    }
}

#[test]
fn a_file_that_is_not_well_formed_is_refused_with_its_line() {
    for (text, reason) in [
        ("<A>\n<B></A>", "line 2: </B> is missing"),
        ("<A/>\n<B/>", "line 2: there is a second root"),
        ("<A/>\n\nx", "line 3: there is text outside"),
        ("<A x='1' x='2'/>", "occurs twice"),
        ("<A x='1'y='2'/>", "a space"),
        ("<A x=1/>", "no quotes"),
        ("<A x/>", "no value"),
        ("<A x='", "has no end"),
        ("<A x='<'/>", "holds a '<'"),
        ("<A>&nbsp;</A>", "&nbsp"),
        ("<A>&#0;</A>", "&#0"),
        ("<!DOCTYPE A [<!ENTITY e 'x'>]><A>&e;</A>", "DOCTYPE"),
        ("<A><!-- </A>", "a comment has no end"),
        ("<A", "missing in a tag"),
        ("<A>", "no end tag"),
        ("< A/>", "a name"),
        ("</A>", "no start tag"),
        ("<!-- only -->", "no elements"),
        ("<A>\u{0}</A>", "does not allow"),
    ] {
        let error = refusal(text.as_bytes());
        assert!(error.contains(reason), "{text}: {error}");
    }
    assert!(refusal(b"<A>\xE9</A>").contains("neither UTF-8"));
    assert!(refusal(b"\xFF\xFE<\0A").contains("cut off"));
    assert!(refusal("<A>".repeat(300).as_bytes()).contains("nested too deep"));
}

/// A small generator, so that a failure repeats.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % n
    }
}

/// The tree as it reads back: a file has no types.
fn normal(node: &DataNode) -> DataNode {
    let mut out = DataNode::new(&node.tag);
    for (name, value) in &node.attributes {
        let text = value.to_attr_string().unwrap();
        out.attributes
            .insert(name.clone(), TypedValue::infer_from_attr_string(&text));
    }
    out.children = node.children.iter().map(normal).collect();
    out
}

fn change(node: &mut DataNode, random: &mut Random) {
    match random.below(8) {
        0 => {
            node.attributes
                .insert("x".into(), TypedValue::String("<'\"&>".into()));
        }
        1 => {
            node.attributes.pop_first();
        }
        2 if node.children.is_empty() => {
            let text = TypedValue::I32(random.below(100) as i32);
            node.attributes.insert("_text".into(), text);
        }
        3 | 4 if !node.attributes.contains_key("_text") => {
            let at = random.below(node.children.len() + 1);
            node.children.insert(at, DataNode::new("New"));
        }
        5 if !node.children.is_empty() => {
            node.children.remove(random.below(node.children.len()));
        }
        6 => node.tag = "Renamed".into(),
        _ => {}
    }
    for child in &mut node.children {
        change(child, random);
    }
}

#[test]
fn any_mix_of_changes_reads_back_as_asked() {
    let texts = [
        SHOP,
        "<A><B/><B></B><B>t</B>\n\t<C a='1' b=\"2\"><D/>\n<D>\n</D></C><!-- c --><E><![CDATA[]]></E></A>",
    ];
    let mut random = Random(7);
    for round in 0..4000 {
        let file = TextXml::parse(texts[round % 2].as_bytes()).unwrap();
        let mut root = file.to_data_document().root;
        change(&mut root, &mut random);
        let wanted = normal(&root);
        let out = file.patched(&DataDocument::new(root)).unwrap();
        let read = TextXml::parse(&out).unwrap().to_data_document().root;
        assert_eq!(read, wanted, "{}", String::from_utf8_lossy(&out));
    }
}

#[test]
fn damaged_files_never_panic() {
    let mut random = Random(11);
    let marks = b"<>/&;\"'=![]-? \n\0\xFFa";
    for _ in 0..20_000 {
        let mut bytes = SHOP.as_bytes().to_vec();
        for _ in 0..=random.below(3) {
            let at = random.below(bytes.len());
            match random.below(3) {
                0 => bytes.truncate(at.max(1)),
                1 => bytes[at] = marks[random.below(marks.len())],
                _ => bytes.insert(at, marks[random.below(marks.len())]),
            }
        }
        if let Ok(file) = TextXml::parse(&bytes) {
            assert_eq!(file.patched(&file.to_data_document()).unwrap(), bytes);
        }
    }
}

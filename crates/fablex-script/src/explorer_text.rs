//! Plain-text rendering of explorer data, shared by the console (`types`, `type`, `ids`,
//! `inspect`) and `fablex explore`, so both print the same lines.

use fablex_bridge_api::{
    ExplorerId, ExplorerIdKind, InstanceRef, ObjectView, TypeDetail, TypeSummary,
};

fn hex(v: u64) -> String {
    format!("0x{v:X}")
}

/// Short name of an ID kind.
#[must_use]
pub const fn kind_name(kind: ExplorerIdKind) -> &'static str {
    match kind {
        ExplorerIdKind::Function => "function",
        ExplorerIdKind::Data => "data",
        ExplorerIdKind::Vtable => "vtable",
        ExplorerIdKind::FieldOffset => "field",
    }
}

/// One line per type: name, slot count, field count, vtable.
#[must_use]
pub fn type_lines(types: &[TypeSummary]) -> Vec<String> {
    types
        .iter()
        .map(|t| {
            let vt = t.vtable.map_or_else(|| "-".to_owned(), hex);
            let fields = if t.field_count > 0 {
                format!("  {} fields", t.field_count)
            } else {
                String::new()
            };
            format!("{}  {} slots{fields}  vtable {vt}", t.name, t.slot_count)
        })
        .collect()
}

/// The full description of one type.
#[must_use]
pub fn type_detail_lines(d: &TypeDetail, instances: &[InstanceRef]) -> Vec<String> {
    let mut out = Vec::new();
    let s = &d.summary;
    out.push(if s.decorated.is_empty() {
        format!("{} (no RTTI; known from field IDs only)", s.name)
    } else {
        format!("{}  ({})", s.name, s.decorated)
    });
    if !d.bases.is_empty() {
        out.push(format!("  bases: {}", d.bases.join(" -> ")));
    }
    if let Some(vt) = s.vtable {
        out.push(format!("  vtable {}  {} slots", hex(vt), s.slot_count));
    }
    for (off, vt) in &d.secondary_vtables {
        out.push(format!(
            "  vtable {} for the subobject at +0x{off:X}",
            hex(*vt)
        ));
    }
    for slot in &d.slots {
        let ids = if slot.ids.is_empty() {
            String::new()
        } else {
            format!("  {}", slot.ids.join(", "))
        };
        out.push(format!("  [{:>3}] {}{ids}", slot.index, hex(slot.target)));
    }
    if d.fields.is_empty() {
        out.push("  no known fields (add field_offset IDs to the table)".to_owned());
    } else {
        out.push("  fields:".to_owned());
        for f in &d.fields {
            let off = f
                .offset
                .map_or_else(|| "  ?  ".to_owned(), |o| format!("+0x{o:X}"));
            out.push(format!(
                "    {off}  {}  {}  (from {})",
                f.value_type.as_str(),
                f.id,
                f.owner
            ));
        }
    }
    if !d.ids.is_empty() {
        out.push(format!("  ids: {}", d.ids.join(", ")));
    }
    for i in instances {
        out.push(format!("  instance {} (via {})", hex(i.address), i.via));
    }
    out
}

/// One line per ID: name, kind, state, value, source or error.
#[must_use]
pub fn id_lines(ids: &[ExplorerId]) -> Vec<String> {
    ids.iter()
        .map(|i| {
            let kind = kind_name(i.kind);
            if i.resolved {
                let value = i.value.map_or_else(
                    || "-".to_owned(),
                    |v| {
                        if i.kind == ExplorerIdKind::FieldOffset {
                            format!("+0x{v:X}")
                        } else {
                            hex(v)
                        }
                    },
                );
                let ty = i
                    .value_type
                    .map(|t| format!(" {}", t.as_str()))
                    .unwrap_or_default();
                format!(
                    "{}  {kind}{ty}  resolved  {value}  ({})",
                    i.name,
                    i.source.as_deref().unwrap_or("?")
                )
            } else {
                format!(
                    "{}  {kind}  unresolved  {}",
                    i.name,
                    i.error.as_deref().unwrap_or("")
                )
            }
        })
        .collect()
}

/// A live object: type, fields with values, then the first words with hints.
#[must_use]
pub fn object_lines(v: &ObjectView) -> Vec<String> {
    let mut out = vec![format!(
        "{}  {}",
        hex(v.address),
        v.type_name.as_deref().unwrap_or("(unknown type)")
    )];
    for f in &v.fields {
        let off = f
            .field
            .offset
            .map_or_else(|| "?".to_owned(), |o| format!("+0x{o:X}"));
        let value = match &f.value {
            Ok(fablex_bridge_api::FieldValue::Int(p))
                if f.field.value_type == fablex_bridge_api::ValueType::Ptr =>
            {
                hex(*p as u64)
            }
            Ok(val) => val.to_string(),
            Err(e) => format!("<{e}>"),
        };
        out.push(format!("  {off}  {} = {value}", f.field.id));
    }
    let mut zeros = 0usize;
    let flush = |out: &mut Vec<String>, zeros: &mut usize| {
        if *zeros > 0 {
            out.push(format!(
                "  ...    {} zero word{}",
                zeros,
                if *zeros == 1 { "" } else { "s" }
            ));
            *zeros = 0;
        }
    };
    for w in &v.words {
        if w.raw == 0 && w.offset > 0 {
            zeros += 1;
            continue;
        }
        flush(&mut out, &mut zeros);
        let hint = if w.hint.is_empty() {
            String::new()
        } else {
            format!("  {}", w.hint)
        };
        out.push(format!("  +0x{:03X}  {:016X}{hint}", w.offset, w.raw));
    }
    flush(&mut out, &mut zeros);
    out
}

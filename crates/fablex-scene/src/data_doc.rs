//! Engine-agnostic typed data DOM (`DataDocument`, `DataNode`, `TypedValue`) and
//! ForzaTech value coercion / arithmetic helpers (`FX-E202`).
//!
//! This module has zero `fablex-formats` dependency; adapters in `fablex-cli` and
//! `forzatech-bridge` map cleanly between `BxmlDocument` and `DataDocument`.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Canonical ForzaTech typed binary field hint matching `schemas/patch.schema.json` (`value_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    /// 32-bit signed integer (`i32`).
    I32,
    /// 32-bit IEEE-754 floating-point scalar (`f32`).
    F32,
    /// Boolean flag (`bool`).
    Bool,
    /// 3-component floating-point vector (`[f32; 3]`).
    Vec3,
    /// UTF-8 string (`String`).
    String,
    /// 64-bit unsigned identifier hash (`u64`).
    Hash,
}

impl ValueType {
    /// Returns the canonical lowercase schema identifier for this value type.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::I32 => "i32",
            Self::F32 => "f32",
            Self::Bool => "bool",
            Self::Vec3 => "vec3",
            Self::String => "string",
            Self::Hash => "hash",
        }
    }
}

impl fmt::Display for ValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Engine-agnostic typed attribute value mirroring ForzaTech binary XML fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum TypedValue {
    /// 32-bit signed integer.
    I32(i32),
    /// 32-bit IEEE-754 float (non-NaN).
    F32(f32),
    /// Boolean flag.
    Bool(bool),
    /// 3D vector `[x, y, z]` (all lanes non-NaN).
    Vec3([f32; 3]),
    /// UTF-8 string value.
    String(String),
    /// 64-bit unsigned identifier hash.
    Hash(u64),
}

impl TypedValue {
    /// Returns the [`ValueType`] discriminant of this value.
    #[must_use]
    pub const fn value_type(&self) -> ValueType {
        match self {
            Self::I32(_) => ValueType::I32,
            Self::F32(_) => ValueType::F32,
            Self::Bool(_) => ValueType::Bool,
            Self::Vec3(_) => ValueType::Vec3,
            Self::String(_) => ValueType::String,
            Self::Hash(_) => ValueType::Hash,
        }
    }

    /// Formats this value for selector predicate comparison (`[@attr='val']`).
    #[must_use]
    pub fn matches_predicate(&self, expected: &str) -> bool {
        match self {
            Self::String(s) => s == expected,
            Self::I32(v) => v.to_string() == expected,
            Self::F32(v) => {
                v.to_string() == expected || expected.parse::<f32>().is_ok_and(|e| e == *v)
            }
            Self::Bool(v) => (if *v { "true" } else { "false" }) == expected,
            Self::Hash(h) => {
                let lower = expected.to_ascii_lowercase();
                format!("0x{h:x}") == lower
                    || format!("0x{h:016x}") == lower
                    || h.to_string() == expected
            }
            Self::Vec3([x, y, z]) => format!("[{x}, {y}, {z}]") == expected,
        }
    }

    /// Infers a typed view of a text attribute value.
    ///
    /// Engine data files store every attribute as text. `"true"`/`"false"` become `Bool`;
    /// integers that print back identically become `I32` (`"25"`, but not `"007"` or `"+5"`);
    /// any finite decimal with a `.` or exponent becomes `F32` (`"1.0"`, `"2.50"`, `"1e3"`),
    /// so numeric patch ops work on them. Everything else stays `String`.
    ///
    /// Writers that have the original text should keep it when the value is unchanged (equal
    /// to re-inferring the original), so untouched values round-trip byte for byte.
    #[must_use]
    pub fn infer_from_attr_string(raw: &str) -> Self {
        match raw {
            "true" => return Self::Bool(true),
            "false" => return Self::Bool(false),
            _ => {}
        }
        if let Ok(v) = raw.parse::<i32>() {
            if v.to_string() == raw {
                return Self::I32(v);
            }
        }
        if looks_like_decimal(raw) {
            if let Ok(v) = raw.parse::<f32>() {
                if v.is_finite() {
                    return Self::F32(v);
                }
            }
        }
        Self::String(raw.to_owned())
    }

    /// Formats this value as attribute text for an engine data file.
    ///
    /// Returns `None` for NaN floats. `Vec3` is written as `x,y,z` and `Hash` as `0x` plus 16
    /// hex digits; neither form has been confirmed against shipped game data yet.
    #[must_use]
    pub fn to_attr_string(&self) -> Option<String> {
        Some(match self {
            Self::I32(v) => v.to_string(),
            Self::F32(v) => {
                if v.is_nan() {
                    return None;
                }
                v.to_string()
            }
            Self::Bool(v) => v.to_string(),
            Self::Vec3(lanes) => {
                if lanes.iter().any(|l| l.is_nan()) {
                    return None;
                }
                format!("{},{},{}", lanes[0], lanes[1], lanes[2])
            }
            Self::String(s) => s.clone(),
            Self::Hash(h) => format!("0x{h:016x}"),
        })
    }

    /// Formats a concise human-readable representation for provenance traces.
    #[must_use]
    pub fn display_compact(&self) -> String {
        match self {
            Self::I32(v) => v.to_string(),
            Self::F32(v) => {
                if v.fract() == 0.0 {
                    format!("{v:.1}")
                } else {
                    format!("{v}")
                }
            }
            Self::Bool(v) => v.to_string(),
            Self::Vec3([x, y, z]) => format!("[{x}, {y}, {z}]"),
            Self::String(s) => format!("\"{s}\""),
            Self::Hash(h) => format!("0x{h:x}"),
        }
    }
}

/// `[+-]digits[.digits][e[+-]digits]` with at least one of `.` or an exponent, and at least
/// one digit before any exponent. Excludes `inf`, `nan`, hex and surrounding whitespace.
fn looks_like_decimal(raw: &str) -> bool {
    let b = raw.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let mut digits = 0;
    let mut decimal_or_exp = false;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < b.len() && b[i] == b'.' {
        decimal_or_exp = true;
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        decimal_or_exp = true;
        i += 1;
        if i < b.len() && matches!(b[i], b'+' | b'-') {
            i += 1;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    decimal_or_exp && i == b.len()
}

impl fmt::Display for TypedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_compact())
    }
}

/// Element node in an engine-agnostic [`DataDocument`] tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataNode {
    /// Element tag name.
    pub tag: String,
    /// Ordered map of typed attributes (`BTreeMap` ensures deterministic iteration).
    #[serde(default)]
    pub attributes: BTreeMap<String, TypedValue>,
    /// Ordered child elements.
    #[serde(default)]
    pub children: Vec<DataNode>,
    /// The element of the source file this node was read from.
    #[serde(skip)]
    pub origin: NodeOrigin,
}

/// Which element of its source file a [`DataNode`] was read from. A node that a patch adds has
/// none. Writers use it to keep what the tree does not show, such as comments.
///
/// It is not part of the data: any two origins compare equal.
#[derive(Debug, Clone, Copy, Default)]
pub struct NodeOrigin(pub Option<usize>);

impl PartialEq for NodeOrigin {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl DataNode {
    /// Creates an empty [`DataNode`] with the given tag name.
    #[must_use]
    pub fn new(tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            attributes: BTreeMap::new(),
            children: Vec::new(),
            origin: NodeOrigin::default(),
        }
    }

    /// Inserts or replaces a typed attribute using builder syntax.
    #[must_use]
    pub fn with_attr(mut self, key: impl Into<String>, value: TypedValue) -> Self {
        self.attributes.insert(key.into(), value);
        self
    }

    /// Appends a child element using builder syntax.
    #[must_use]
    pub fn with_child(mut self, child: DataNode) -> Self {
        self.children.push(child);
        self
    }
}

/// Complete engine-agnostic typed tree document (`version` + `root`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataDocument {
    /// Document codec version (currently `1`).
    pub version: u16,
    /// Root element node.
    pub root: DataNode,
}

impl DataDocument {
    /// Creates a new version-1 [`DataDocument`] with the given root node.
    #[must_use]
    pub fn new(root: DataNode) -> Self {
        Self { version: 1, root }
    }
}

/// Error returned when a patch payload cannot be coerced to the target [`ValueType`] (`FX-E202`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct CoercionError {
    /// Human-readable description of the type coercion failure.
    pub reason: String,
}

impl CoercionError {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

/// Validates and coerces a JSON patch scalar/vec3 value into a [`TypedValue`].
///
/// Precedence for choosing target type: explicit `hint` (`value_type`), else existing
/// target attribute's [`ValueType`], else natural inference from JSON shape.
pub fn coerce_json_value(
    raw: &serde_json::Value,
    hint: Option<ValueType>,
    existing_type: Option<ValueType>,
) -> Result<TypedValue, CoercionError> {
    let target_type = hint.or(existing_type);

    match target_type {
        Some(ValueType::I32) => coerce_i32(raw),
        Some(ValueType::F32) => coerce_f32(raw),
        Some(ValueType::Bool) => match raw {
            serde_json::Value::Bool(b) => Ok(TypedValue::Bool(*b)),
            other => Err(CoercionError::new(format!(
                "expected boolean for value_type 'bool', found {}",
                json_kind_name(other)
            ))),
        },
        Some(ValueType::Vec3) => coerce_vec3(raw),
        Some(ValueType::String) => match raw {
            serde_json::Value::String(s) => Ok(TypedValue::String(s.clone())),
            other => Err(CoercionError::new(format!(
                "expected string for value_type 'string', found {}",
                json_kind_name(other)
            ))),
        },
        Some(ValueType::Hash) => coerce_hash(raw),
        None => infer_json_value(raw),
    }
}

fn coerce_i32(raw: &serde_json::Value) -> Result<TypedValue, CoercionError> {
    match raw {
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i32::try_from(i).map(TypedValue::I32).map_err(|_| {
                    CoercionError::new(format!("integer {i} overflows signed 32-bit range (i32)"))
                })
            } else if let Some(u) = n.as_u64() {
                i32::try_from(u).map(TypedValue::I32).map_err(|_| {
                    CoercionError::new(format!("integer {u} overflows signed 32-bit range (i32)"))
                })
            } else if let Some(f) = n.as_f64() {
                if f.is_finite()
                    && f.fract() == 0.0
                    && f >= f64::from(i32::MIN)
                    && f <= f64::from(i32::MAX)
                {
                    Ok(TypedValue::I32(f as i32))
                } else {
                    Err(CoercionError::new(format!(
                        "number {f} cannot be coerced cleanly to i32"
                    )))
                }
            } else {
                Err(CoercionError::new("non-representable number for i32"))
            }
        }
        other => Err(CoercionError::new(format!(
            "cannot coerce {} ({other}) to i32",
            json_kind_name(other)
        ))),
    }
}

fn coerce_f32(raw: &serde_json::Value) -> Result<TypedValue, CoercionError> {
    match raw {
        serde_json::Value::Number(n) => {
            let f = n
                .as_f64()
                .ok_or_else(|| CoercionError::new("number cannot be represented as f64"))?;
            let f32_val = f as f32;
            if !f32_val.is_finite() {
                return Err(CoercionError::new(format!(
                    "numeric value {f} overflows finite f32 range"
                )));
            }
            Ok(TypedValue::F32(f32_val))
        }
        other => Err(CoercionError::new(format!(
            "cannot coerce {} ({other}) to f32",
            json_kind_name(other)
        ))),
    }
}

fn coerce_vec3(raw: &serde_json::Value) -> Result<TypedValue, CoercionError> {
    let Some(arr) = raw.as_array() else {
        return Err(CoercionError::new(format!(
            "expected 3-element numeric array for vec3, found {}",
            json_kind_name(raw)
        )));
    };
    if arr.len() != 3 {
        return Err(CoercionError::new(format!(
            "expected 3 components for vec3, found {}",
            arr.len()
        )));
    }
    let mut lanes = [0.0f32; 3];
    for (idx, item) in arr.iter().enumerate() {
        let Some(f) = item.as_f64() else {
            return Err(CoercionError::new(format!(
                "vec3 component[{idx}] must be numeric, found {}",
                json_kind_name(item)
            )));
        };
        let v = f as f32;
        if !v.is_finite() {
            return Err(CoercionError::new(format!(
                "vec3 component[{idx}] ({f}) overflows finite f32 range"
            )));
        }
        lanes[idx] = v;
    }
    Ok(TypedValue::Vec3(lanes))
}

fn coerce_hash(raw: &serde_json::Value) -> Result<TypedValue, CoercionError> {
    match raw {
        serde_json::Value::Number(n) => n.as_u64().map(TypedValue::Hash).ok_or_else(|| {
            CoercionError::new(format!("hash number {n} must be an unsigned integer"))
        }),
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if let Some(hex) = trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                if hex.is_empty() || hex.len() > 16 {
                    return Err(CoercionError::new(format!(
                        "invalid hex hash literal '{s}' (must be 1..=16 hex digits)"
                    )));
                }
                u64::from_str_radix(hex, 16)
                    .map(TypedValue::Hash)
                    .map_err(|_| CoercionError::new(format!("invalid hex hash literal '{s}'")))
            } else if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                trimmed
                    .parse::<u64>()
                    .map(TypedValue::Hash)
                    .map_err(|_| CoercionError::new(format!("hash literal '{s}' overflows u64")))
            } else {
                Err(CoercionError::new(format!(
                    "cannot parse '{s}' as 64-bit hash (expected 0x... hex or u64 decimal)"
                )))
            }
        }
        other => Err(CoercionError::new(format!(
            "cannot coerce {} to hash",
            json_kind_name(other)
        ))),
    }
}

fn infer_json_value(raw: &serde_json::Value) -> Result<TypedValue, CoercionError> {
    match raw {
        serde_json::Value::Bool(b) => Ok(TypedValue::Bool(*b)),
        serde_json::Value::String(s) => Ok(TypedValue::String(s.clone())),
        serde_json::Value::Array(_) => coerce_vec3(raw),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if let Ok(i32_val) = i32::try_from(i) {
                    return Ok(TypedValue::I32(i32_val));
                }
                if i >= 0 {
                    return Ok(TypedValue::Hash(i as u64));
                }
                return Err(CoercionError::new(format!(
                    "negative integer {i} overflows i32 range without f32 value_type"
                )));
            }
            if let Some(u) = n.as_u64() {
                return Ok(TypedValue::Hash(u));
            }
            coerce_f32(raw)
        }
        other => Err(CoercionError::new(format!(
            "expected scalar or vec3 value, found {}",
            json_kind_name(other)
        ))),
    }
}

/// Validates that a JSON value matches `numericOrVec3` (finite scalar or 3-element numeric array)
/// and returns either a scalar `f64` or `[f32; 3]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumericOperand {
    /// Scalar numeric operand.
    Scalar(f64),
    /// Component-wise 3D vector operand.
    Vec3([f32; 3]),
}

/// Parses a `numericOrVec3` JSON operand for `add` / `multiply`.
pub fn parse_numeric_operand(raw: &serde_json::Value) -> Result<NumericOperand, CoercionError> {
    match raw {
        serde_json::Value::Number(n) => {
            let f = n
                .as_f64()
                .ok_or_else(|| CoercionError::new("numeric operand is out of range"))?;
            if !f.is_finite() {
                return Err(CoercionError::new("numeric operand must be finite"));
            }
            Ok(NumericOperand::Scalar(f))
        }
        serde_json::Value::Array(_) => {
            let TypedValue::Vec3(v) = coerce_vec3(raw)? else {
                unreachable!();
            };
            Ok(NumericOperand::Vec3(v))
        }
        other => Err(CoercionError::new(format!(
            "expected number or vec3 operand, found {}",
            json_kind_name(other)
        ))),
    }
}

/// Applies `add` to an existing [`TypedValue`] respecting optional explicit `value_type`.
pub fn apply_add(
    current: &TypedValue,
    operand: NumericOperand,
    hint: Option<ValueType>,
) -> Result<TypedValue, CoercionError> {
    if let Some(h) = hint {
        if h != current.value_type()
            && !(h == ValueType::F32 && current.value_type() == ValueType::I32)
        {
            return Err(CoercionError::new(format!(
                "field has type {}, incompatible with explicit value_type {h}",
                current.value_type()
            )));
        }
    }
    match (current, operand) {
        (TypedValue::I32(cur), NumericOperand::Scalar(delta)) => {
            if hint == Some(ValueType::F32) {
                let res = (f64::from(*cur) + delta) as f32;
                if !res.is_finite() {
                    return Err(CoercionError::new("float addition overflowed finite f32"));
                }
                return Ok(TypedValue::F32(res));
            }
            if delta.fract() == 0.0 {
                let d_i64 = delta as i64;
                let sum = i64::from(*cur)
                    .checked_add(d_i64)
                    .ok_or_else(|| CoercionError::new("integer addition overflowed i64"))?;
                let res = i32::try_from(sum).map_err(|_| {
                    CoercionError::new(format!("addition result {sum} overflows i32"))
                })?;
                Ok(TypedValue::I32(res))
            } else if hint == Some(ValueType::I32) {
                Err(CoercionError::new(format!(
                    "cannot add non-integral delta {delta} to i32 attribute"
                )))
            } else {
                let rounded = (f64::from(*cur) + delta).round();
                if rounded >= f64::from(i32::MIN) && rounded <= f64::from(i32::MAX) {
                    Ok(TypedValue::I32(rounded as i32))
                } else {
                    Err(CoercionError::new("addition result overflows i32"))
                }
            }
        }
        (TypedValue::F32(cur), NumericOperand::Scalar(delta)) => {
            if hint == Some(ValueType::I32) {
                return Err(CoercionError::new(
                    "cannot coerce f32 target attribute as i32",
                ));
            }
            let res = (f64::from(*cur) + delta) as f32;
            if !res.is_finite() {
                return Err(CoercionError::new("f32 addition overflowed finite range"));
            }
            Ok(TypedValue::F32(res))
        }
        (TypedValue::Vec3(cur), NumericOperand::Vec3(d)) => {
            let res = [cur[0] + d[0], cur[1] + d[1], cur[2] + d[2]];
            if res.iter().any(|x| !x.is_finite()) {
                return Err(CoercionError::new("vec3 addition overflowed finite range"));
            }
            Ok(TypedValue::Vec3(res))
        }
        (TypedValue::Vec3(cur), NumericOperand::Scalar(d)) => {
            let df = d as f32;
            let res = [cur[0] + df, cur[1] + df, cur[2] + df];
            if res.iter().any(|x| !x.is_finite()) {
                return Err(CoercionError::new("vec3 addition overflowed finite range"));
            }
            Ok(TypedValue::Vec3(res))
        }
        (other, _) => Err(CoercionError::new(format!(
            "cannot apply arithmetic 'add' to attribute of type {}",
            other.value_type()
        ))),
    }
}

/// Applies `multiply` to an existing [`TypedValue`] respecting optional explicit `value_type`.
pub fn apply_multiply(
    current: &TypedValue,
    operand: NumericOperand,
    hint: Option<ValueType>,
) -> Result<TypedValue, CoercionError> {
    if let Some(h) = hint {
        if h != current.value_type()
            && !(h == ValueType::F32 && current.value_type() == ValueType::I32)
        {
            return Err(CoercionError::new(format!(
                "field has type {}, incompatible with explicit value_type {h}",
                current.value_type()
            )));
        }
    }
    match (current, operand) {
        (TypedValue::I32(cur), NumericOperand::Scalar(factor)) => {
            let prod = f64::from(*cur) * factor;
            if !prod.is_finite() {
                return Err(CoercionError::new("multiply produced non-finite result"));
            }
            if hint == Some(ValueType::F32) {
                return Ok(TypedValue::F32(prod as f32));
            }
            let rounded = prod.round();
            if rounded < f64::from(i32::MIN) || rounded > f64::from(i32::MAX) {
                return Err(CoercionError::new(format!(
                    "multiply result {rounded} overflows i32"
                )));
            }
            Ok(TypedValue::I32(rounded as i32))
        }
        (TypedValue::F32(cur), NumericOperand::Scalar(factor)) => {
            if hint == Some(ValueType::I32) {
                return Err(CoercionError::new(
                    "cannot coerce f32 target attribute as i32",
                ));
            }
            let res = (f64::from(*cur) * factor) as f32;
            if !res.is_finite() {
                return Err(CoercionError::new("f32 multiply overflowed finite range"));
            }
            Ok(TypedValue::F32(res))
        }
        (TypedValue::Vec3(cur), NumericOperand::Vec3(f)) => {
            let res = [cur[0] * f[0], cur[1] * f[1], cur[2] * f[2]];
            if res.iter().any(|x| !x.is_finite()) {
                return Err(CoercionError::new("vec3 multiply overflowed finite range"));
            }
            Ok(TypedValue::Vec3(res))
        }
        (TypedValue::Vec3(cur), NumericOperand::Scalar(f)) => {
            let ff = f as f32;
            let res = [cur[0] * ff, cur[1] * ff, cur[2] * ff];
            if res.iter().any(|x| !x.is_finite()) {
                return Err(CoercionError::new("vec3 multiply overflowed finite range"));
            }
            Ok(TypedValue::Vec3(res))
        }
        (other, _) => Err(CoercionError::new(format!(
            "cannot apply arithmetic 'multiply' to attribute of type {}",
            other.value_type()
        ))),
    }
}

/// Applies inclusive `clamp(min, max)` to an existing numeric or `Vec3` [`TypedValue`].
pub fn apply_clamp(
    current: &TypedValue,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<TypedValue, CoercionError> {
    if let (Some(lo), Some(hi)) = (min, max) {
        if lo > hi {
            return Err(CoercionError::new(format!(
                "invalid clamp bounds: min ({lo}) > max ({hi})"
            )));
        }
    }
    match current {
        TypedValue::I32(cur) => {
            let mut val = f64::from(*cur);
            if let Some(lo) = min {
                if val < lo {
                    val = lo;
                }
            }
            if let Some(hi) = max {
                if val > hi {
                    val = hi;
                }
            }
            let rounded = val.round();
            if rounded < f64::from(i32::MIN) || rounded > f64::from(i32::MAX) {
                return Err(CoercionError::new("clamped value overflows i32"));
            }
            Ok(TypedValue::I32(rounded as i32))
        }
        TypedValue::F32(cur) => {
            let mut val = f64::from(*cur);
            if let Some(lo) = min {
                if val < lo {
                    val = lo;
                }
            }
            if let Some(hi) = max {
                if val > hi {
                    val = hi;
                }
            }
            let res = val as f32;
            if !res.is_finite() {
                return Err(CoercionError::new("clamped value is not finite f32"));
            }
            Ok(TypedValue::F32(res))
        }
        TypedValue::Vec3(cur) => {
            let mut out = *cur;
            for lane in &mut out {
                let mut v = f64::from(*lane);
                if let Some(lo) = min {
                    if v < lo {
                        v = lo;
                    }
                }
                if let Some(hi) = max {
                    if v > hi {
                        v = hi;
                    }
                }
                let f = v as f32;
                if !f.is_finite() {
                    return Err(CoercionError::new("clamped vec3 lane is not finite f32"));
                }
                *lane = f;
            }
            Ok(TypedValue::Vec3(out))
        }
        other => Err(CoercionError::new(format!(
            "cannot apply 'clamp' to attribute of type {}",
            other.value_type()
        ))),
    }
}

/// Validates a serialized patch `dataNode` (`{ tag, attrs?, children? }`) and converts it
/// into an engine-agnostic [`DataNode`].
pub fn data_node_from_patch_json(raw: &serde_json::Value) -> Result<DataNode, String> {
    let Some(obj) = raw.as_object() else {
        return Err("dataNode payload must be a JSON object".to_owned());
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "tag" | "attrs" | "children") {
            return Err(format!("unknown field '{key}' in patch dataNode"));
        }
    }
    let Some(tag_val) = obj.get("tag") else {
        return Err("patch dataNode is missing required 'tag' field".to_owned());
    };
    let Some(tag) = tag_val.as_str() else {
        return Err("patch dataNode 'tag' must be a string".to_owned());
    };
    if !is_valid_ident(tag) {
        return Err(format!("invalid element tag identifier '{tag}'"));
    }

    let mut attributes = BTreeMap::new();
    if let Some(attrs_val) = obj.get("attrs") {
        let Some(attrs_obj) = attrs_val.as_object() else {
            return Err("patch dataNode 'attrs' must be an object".to_owned());
        };
        for (k, v) in attrs_obj {
            if !is_valid_ident(k) {
                return Err(format!("invalid attribute identifier '{k}'"));
            }
            let typed = coerce_json_value(v, None, None)
                .map_err(|e| format!("invalid attribute value for '{k}': {e}"))?;
            attributes.insert(k.clone(), typed);
        }
    }

    let mut children = Vec::new();
    if let Some(children_val) = obj.get("children") {
        let Some(arr) = children_val.as_array() else {
            return Err("patch dataNode 'children' must be an array".to_owned());
        };
        for child_raw in arr {
            children.push(data_node_from_patch_json(child_raw)?);
        }
    }

    Ok(DataNode {
        tag: tag.to_owned(),
        attributes,
        children,
        origin: NodeOrigin::default(),
    })
}

/// Validates and converts a non-empty `attrMap` JSON value (`merge_attrs`).
pub fn attr_map_from_patch_json(
    raw: &serde_json::Value,
) -> Result<BTreeMap<String, serde_json::Value>, String> {
    let Some(obj) = raw.as_object() else {
        return Err("merge_attrs 'value' must be a JSON object".to_owned());
    };
    if obj.is_empty() {
        return Err("merge_attrs 'value' must contain at least one attribute".to_owned());
    }
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        if !is_valid_ident(k) {
            return Err(format!("invalid attribute identifier '{k}' in merge_attrs"));
        }
        if !is_scalar_or_vec3_json(v) {
            return Err(format!(
                "attribute '{k}' in merge_attrs must be a scalar or 3-element numeric vec3"
            ));
        }
        out.insert(k.clone(), v.clone());
    }
    Ok(out)
}

/// Returns `true` when `raw` matches `schemas/patch.schema.json` `$defs/scalarOrVec3`.
#[must_use]
pub fn is_scalar_or_vec3_json(raw: &serde_json::Value) -> bool {
    match raw {
        serde_json::Value::String(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::Bool(_) => true,
        serde_json::Value::Array(arr) => arr.len() == 3 && arr.iter().all(|item| item.is_number()),
        _ => false,
    }
}

/// Returns `true` when `raw` matches `schemas/patch.schema.json` `$defs/numericOrVec3`.
#[must_use]
pub fn is_numeric_or_vec3_json(raw: &serde_json::Value) -> bool {
    match raw {
        serde_json::Value::Number(_) => true,
        serde_json::Value::Array(arr) => arr.len() == 3 && arr.iter().all(|item| item.is_number()),
        _ => false,
    }
}

/// Validates a tag or attribute identifier (`^[A-Za-z_][A-Za-z0-9_.-]*$`, `1..=128` chars).
#[must_use]
pub fn is_valid_ident(s: &str) -> bool {
    let len = s.chars().count();
    if len == 0 || len > 128 {
        return false;
    }
    let bytes = s.as_bytes();
    if !matches!(bytes[0], b'A'..=b'Z' | b'a'..=b'z' | b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
}

fn json_kind_name(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod attr_text_tests {
    use super::*;

    #[test]
    fn infers_attr_text() {
        use TypedValue as T;
        for (raw, want) in [
            ("25", T::I32(25)),
            ("-3", T::I32(-3)),
            ("1.0", T::F32(1.0)),
            ("2.50", T::F32(2.5)),
            ("0.250", T::F32(0.25)),
            ("1e3", T::F32(1000.0)),
            ("-.5", T::F32(-0.5)),
            ("true", T::Bool(true)),
        ] {
            assert_eq!(T::infer_from_attr_string(raw), want, "{raw}");
        }
        for raw in [
            "007", "+5", "0x10", "inf", "NaN", "1e", ".", " 1.0", "1.0 ", "abc", "",
        ] {
            assert_eq!(
                T::infer_from_attr_string(raw),
                T::String(raw.to_owned()),
                "{raw}"
            );
        }
    }

    #[test]
    fn f32_predicates_match_equivalent_text() {
        assert!(TypedValue::F32(1.0).matches_predicate("1.0"));
        assert!(TypedValue::F32(1.0).matches_predicate("1"));
        assert!(!TypedValue::F32(1.0).matches_predicate("1.5"));
    }
}

//! Namespaced IDs (`<mod_id>:<name>`) used by tags, families, packages, rules and custom
//! conditions.

/// Namespace of the built-in tags. No mod may define or attach tags in it.
pub const CORE_NAMESPACE: &str = "core";

/// Splits `<namespace>:<name>`, checking both halves.
///
/// The namespace follows the `mod_id` rules (lowercase letters, digits, `_`, `-`, 2 to 64
/// bytes, or `core`). The name is 1 to 128 bytes of lowercase letters, digits, `_`, `-` and `.`.
pub fn split_namespaced(id: &str) -> Result<(&str, &str), String> {
    let Some((ns, name)) = id.split_once(':') else {
        return Err(format!("'{id}' must look like <mod_id>:<name>"));
    };
    if ns != CORE_NAMESPACE {
        fablex_sdk::validate_mod_id(ns)
            .map_err(|e| format!("'{id}': namespace '{ns}' is not a valid mod_id ({e})"))?;
    }
    if name.is_empty() || name.len() > 128 {
        return Err(format!(
            "'{id}': the name after ':' must be 1 to 128 characters"
        ));
    }
    if !name
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
    {
        return Err(format!(
            "'{id}': the name may only use lowercase letters, digits, '_', '-' and '.'"
        ));
    }
    Ok((ns, name))
}

/// Returns `true` when `id` is in `mod_id`'s own namespace.
#[must_use]
pub fn is_own(id: &str, mod_id: &str) -> bool {
    id.split_once(':').is_some_and(|(ns, _)| ns == mod_id)
}

/// Returns the namespace of a namespaced ID (the part before `:`).
#[must_use]
pub fn namespace(id: &str) -> &str {
    id.split_once(':').map_or(id, |(ns, _)| ns)
}

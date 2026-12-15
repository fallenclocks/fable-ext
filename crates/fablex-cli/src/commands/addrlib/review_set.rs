//! Bounded, private inputs for the offline package preview.
use super::{preview, sha256_hex};
use serde::Deserialize;
use std::{collections::BTreeSet, fs, io::Read, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    schema: String,
    batches: Vec<Member>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    selection: String,
    selection_sha256: String,
    review: String,
    review_sha256: String,
}

fn bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    if !fs::symlink_metadata(path)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("expected a regular review file".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("review set size limit exceeded".into());
    }
    Ok(bytes)
}

pub(super) fn load(path: &Path) -> Result<Vec<preview::Batch>, String> {
    let index: Index =
        serde_json::from_slice(&bounded(path, 256 * 1024)?).map_err(|e| e.to_string())?;
    if index.schema != "sledgehammer.review-set/1" || !(2..=64).contains(&index.batches.len()) {
        return Err("expected 2 to 64 review batches".into());
    }
    let dir = path.parent().ok_or("missing review directory")?;
    let mut names = BTreeSet::new();
    let mut remaining = 64 * 1024 * 1024;
    let mut bundles = remaining;
    let mut read = |name: &str, hash: Option<&str>| {
        if (hash.is_some() && name.len() > 128)
            || !name
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            || name.ends_with('.')
            || !names.insert(name.to_ascii_lowercase())
        {
            return Err(String::from("expected unique adjacent review filenames"));
        }
        let budget = if hash.is_some() {
            &mut remaining
        } else {
            &mut bundles
        };
        let bytes = bounded(&dir.join(name), (*budget).min(16 * 1024 * 1024))?;
        *budget -= bytes.len() as u64;
        if hash.is_some_and(|h| sha256_hex(&bytes) != h) {
            return Err("review member digest mismatch".into());
        }
        Ok(bytes)
    };
    index
        .batches
        .into_iter()
        .map(|m| {
            let selection = read(&m.selection, Some(&m.selection_sha256))?;
            let review = read(&m.review, Some(&m.review_sha256))?;
            let bundle = read(&format!("{}.bundle.json", m.selection), None)?;
            preview::batch(&bundle, &selection, &review)
        })
        .collect()
}

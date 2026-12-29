//! Fields without a signature: their offset is written down for some builds, and no code in
//! the table finds it in another one.
//!
//! Such an ID comes from a tool that finds the field by what the objects in memory look like.
//! A scan of the code can say nothing about it, so regeneration and patch day leave it alone:
//! what is stored stays, and a build without its offset is reported.

use std::collections::{BTreeMap, BTreeSet};

use sledgehammer_scan::{Anchor, AnchorTable, BuildEntry, Rva};

use crate::table::IdTable;

/// Why such an ID is broken on a new build.
const WHY: &str = "it has no signature, and this build is not listed for it. Find the field again \
                   and add its offset with addrlib merge";

/// What was taken out of the anchors of a table.
pub(crate) struct Pinned {
    anchors: BTreeMap<String, Anchor>,
    /// The builds as they were.
    builds: BTreeMap<String, BuildEntry>,
}

/// The anchors of a table that code can find, and the others.
pub(crate) fn split(table: &IdTable) -> (AnchorTable, Pinned) {
    let mut found = table.anchors();
    let builds = found.builds.clone();
    let (anchors, rest) = std::mem::take(&mut found.anchors)
        .into_iter()
        .partition(|(_, a)| a.signatures.is_empty());
    found.anchors = rest;
    let pinned = Pinned { anchors, builds };
    for build in found.builds.values_mut() {
        build.offsets.retain(|id, _| !pinned.has(id));
        build.held.retain(|id| !pinned.has(id));
    }
    (found, pinned)
}

impl Pinned {
    fn has(&self, id: &str) -> bool {
        self.anchors.contains_key(id)
    }

    /// Puts everything back as it was.
    pub(crate) fn join(&self, table: &mut AnchorTable) {
        for (sha, before) in &self.builds {
            let offsets = before.offsets.iter().filter(|(id, _)| self.has(id));
            let offsets: BTreeMap<String, Rva> = offsets.map(|(id, o)| (id.clone(), *o)).collect();
            let held = before.held.iter().filter(|id| self.has(id));
            let held: BTreeSet<String> = held.cloned().collect();
            if offsets.is_empty() && held.is_empty() {
                continue;
            }
            let entry = table.builds.entry(sha.clone()).or_insert_with(|| {
                let mut entry = before.clone();
                entry.offsets.clear();
                entry.held.clear();
                entry
            });
            entry.offsets.extend(offsets);
            entry.held.extend(held);
        }
        table.anchors.extend(self.anchors.clone());
    }

    /// Every ID with its offset on the build `sha`, or why it has none, and its offset on the
    /// build `old`.
    pub(crate) fn on<'a>(
        &'a self,
        sha: &str,
        old: Option<&str>,
    ) -> impl Iterator<Item = (&'a String, Result<Rva, String>, Option<Rva>)> + 'a {
        let new = self.builds.get(&sha.to_ascii_lowercase());
        let old = old.and_then(|sha| self.builds.get(sha));
        let at = |build: Option<&BuildEntry>, id: &str| build?.offsets.get(id).copied();
        self.anchors.keys().map(move |id| {
            let here = at(new, id).ok_or_else(|| WHY.to_owned());
            (id, here, at(old, id))
        })
    }
}

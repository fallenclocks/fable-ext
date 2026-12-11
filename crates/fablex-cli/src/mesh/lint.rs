//! Mesh lint rules (`FX-E220`–`FX-E233`).
//!
//! Every rule reads a decoded [`MeshModel`], so it can be tested on synthetic meshes today and
//! runs on real files as soon as a decoder for their version lands. `fablex mesh check` and
//! `fablex check` run the same rules.
//!
//! Findings report counts and the first offending element, never whole buffers.

use std::collections::{BTreeMap, BTreeSet};

use fablex_scene::{Diagnostic, ErrorCode, Severity};

use super::model::{MeshModel, MeshPart, ReferenceBody, Semantic};

/// Bone influences allowed per vertex when neither the decoder nor the caller says otherwise.
pub const DEFAULT_MAX_INFLUENCES: u8 = 8;

/// How far bone weights may stray from a sum of one.
pub const WEIGHT_SUM_TOLERANCE: f32 = 1.0e-3;

/// Slack allowed when checking that the bounding box contains every vertex.
pub const BOUNDS_TOLERANCE: f32 = 1.0e-4;

/// What the rules check against, besides the mesh itself.
#[derive(Debug, Clone)]
pub struct LintContext<'a> {
    /// Mod that ships the file (goes into `mods`); empty for a loose file.
    pub mod_id: &'a str,
    /// File path shown in `location`.
    pub location: &'a str,
    /// Bone names the target skeleton has. Defaults to the model's own skeleton.
    pub target_skeleton: Option<&'a [String]>,
    /// Extra bone ids (`<mod_id>:<bone>`) declared by this mod or others, accepted on top of
    /// the target skeleton.
    pub extra_bones: Option<&'a BTreeSet<String>>,
    /// Body family the author declared for this mesh (from its sidecar data file).
    pub declared_family: Option<&'a str>,
    /// Reference data for the declared family (from the mapping run).
    pub reference_body: Option<&'a ReferenceBody>,
    /// Influence limit used when the decoder does not report one.
    pub default_max_influences: u8,
}

impl<'a> LintContext<'a> {
    /// A context with no target skeleton, no body family and default limits.
    #[must_use]
    pub fn new(mod_id: &'a str, location: &'a str) -> Self {
        Self {
            mod_id,
            location,
            target_skeleton: None,
            extra_bones: None,
            declared_family: None,
            reference_body: None,
            default_max_influences: DEFAULT_MAX_INFLUENCES,
        }
    }
}

/// One lint rule.
pub trait MeshRule {
    /// Diagnostic code this rule emits.
    fn code(&self) -> ErrorCode;
    /// Checks `model` and appends findings to `out`.
    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>);
}

/// All mesh rules, in code order.
#[must_use]
pub fn rules() -> Vec<Box<dyn MeshRule>> {
    vec![
        Box::new(UnknownBone),
        Box::new(NoInfluence),
        Box::new(TooManyInfluences),
        Box::new(WeightSum),
        Box::new(LodChain),
        Box::new(LodAgreement),
        Box::new(LayoutMatchesMaterial),
        Box::new(MissingUv),
        Box::new(MissingTangents),
        Box::new(BodyFamily),
        Box::new(DegenerateTriangles),
        Box::new(BadValues),
        Box::new(BadBounds),
    ]
}

/// Runs every rule on `model`.
#[must_use]
pub fn lint(model: &MeshModel, ctx: &LintContext<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for rule in rules() {
        rule.check(model, ctx, &mut out);
    }
    out
}

fn diag(
    ctx: &LintContext<'_>,
    code: ErrorCode,
    severity: Severity,
    mesh: Option<&str>,
    what: String,
    why: String,
    how: &str,
) -> Diagnostic {
    let mods = if ctx.mod_id.is_empty() {
        Vec::new()
    } else {
        vec![ctx.mod_id.to_owned()]
    };
    let location = match mesh {
        Some(name) => format!("{}#{name}", ctx.location),
        None => ctx.location.to_owned(),
    };
    Diagnostic::new(code, severity, what, mods, why, how.to_owned()).with_location(location)
}

fn mesh_label(part: &MeshPart) -> &str {
    if part.name.is_empty() {
        "(unnamed)"
    } else {
        &part.name
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {many}")
    }
}

// ---------------------------------------------------------------------------------------------
// Skinning
// ---------------------------------------------------------------------------------------------

struct UnknownBone;

impl MeshRule for UnknownBone {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE220
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        let own: Vec<&str> = model
            .skeleton
            .as_ref()
            .map(super::model::Skeleton::names)
            .unwrap_or_default();
        let target: Option<BTreeSet<&str>> = ctx
            .target_skeleton
            .map(|t| t.iter().map(String::as_str).collect());
        for part in &model.meshes {
            let Some(skin) = &part.skin else { continue };
            let mut out_of_range: BTreeSet<u16> = BTreeSet::new();
            let mut missing: BTreeSet<&str> = BTreeSet::new();
            let mut first_vertex = None;
            for (v, influences) in skin.iter().enumerate() {
                for inf in influences.iter().filter(|i| i.weight != 0.0) {
                    match own.get(usize::from(inf.bone)) {
                        None => {
                            out_of_range.insert(inf.bone);
                            first_vertex.get_or_insert(v);
                        }
                        Some(name) => {
                            if let Some(t) = &target {
                                let declared = ctx.extra_bones.is_some_and(|e| e.contains(*name));
                                if !t.contains(name) && !declared {
                                    missing.insert(name);
                                    first_vertex.get_or_insert(v);
                                }
                            }
                        }
                    }
                }
            }
            if out_of_range.is_empty() && missing.is_empty() {
                continue;
            }
            let mut parts = Vec::new();
            if !out_of_range.is_empty() {
                let list: Vec<String> = out_of_range.iter().take(8).map(u16::to_string).collect();
                parts.push(format!(
                    "bone indices {} are past the end of the model's {} skeleton",
                    list.join(", "),
                    plural(own.len(), "bone", "bones")
                ));
            }
            if !missing.is_empty() {
                let list: Vec<&str> = missing.iter().take(8).copied().collect();
                parts.push(format!(
                    "bones {} are not in the target skeleton",
                    list.join(", ")
                ));
            }
            out.push(diag(
                ctx,
                self.code(),
                Severity::Error,
                Some(mesh_label(part)),
                format!(
                    "Mesh '{}' is skinned to bones the skeleton lacks",
                    mesh_label(part)
                ),
                format!(
                    "{} (first at vertex {}). The game would bind those vertices to the wrong bone or to none.",
                    parts.join("; "),
                    first_vertex.unwrap_or(0)
                ),
                "Rename or remove the extra vertex groups in your modeling tool, or rig the mesh to the target skeleton before exporting.",
            ));
        }
    }
}

struct NoInfluence;

impl MeshRule for NoInfluence {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE221
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            let Some(skin) = &part.skin else { continue };
            let bare: Vec<usize> = skin
                .iter()
                .enumerate()
                .filter(|(_, v)| v.iter().all(|i| i.weight == 0.0))
                .map(|(i, _)| i)
                .collect();
            if let Some(&first) = bare.first() {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Error,
                    Some(mesh_label(part)),
                    format!("Mesh '{}' has vertices with no bone weight", mesh_label(part)),
                    format!(
                        "{} of {} have no bone influence (first: vertex {first}). They stay at the origin or stretch when the character moves.",
                        plural(bare.len(), "vertex", "vertices"),
                        skin.len()
                    ),
                    "Weight every vertex to at least one bone (for example with Blender's Weight Paint or 'Assign Automatic from Bones').",
                ));
            }
        }
    }
}

struct TooManyInfluences;

impl MeshRule for TooManyInfluences {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE222
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            let Some(skin) = &part.skin else { continue };
            let limit = usize::from(part.max_influences.unwrap_or(ctx.default_max_influences));
            let over: Vec<(usize, usize)> = skin
                .iter()
                .enumerate()
                .map(|(i, v)| (i, v.iter().filter(|x| x.weight != 0.0).count()))
                .filter(|&(_, n)| n > limit)
                .collect();
            if let Some(&(first, n)) = over.first() {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Error,
                    Some(mesh_label(part)),
                    format!("Mesh '{}' has too many bone influences per vertex", mesh_label(part)),
                    format!(
                        "{} use more than {limit} bones (first: vertex {first} with {n}). Extra influences are dropped, which moves those vertices.",
                        plural(over.len(), "vertex", "vertices")
                    ),
                    "Limit influences per vertex before export (Blender: Weights > Limit Total) and normalize the weights.",
                ));
            }
        }
    }
}

struct WeightSum;

impl MeshRule for WeightSum {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE223
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            let Some(skin) = &part.skin else { continue };
            let mut count = 0usize;
            let mut first: Option<(usize, f32)> = None;
            for (i, v) in skin.iter().enumerate() {
                if v.iter().all(|x| x.weight == 0.0) {
                    continue; // reported by FX-E221
                }
                let sum: f32 = v.iter().map(|x| x.weight).sum();
                if (sum - 1.0).abs() > WEIGHT_SUM_TOLERANCE {
                    count += 1;
                    first.get_or_insert((i, sum));
                }
            }
            if let Some((i, sum)) = first {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Warning,
                    Some(mesh_label(part)),
                    format!("Mesh '{}' has bone weights that do not sum to one", mesh_label(part)),
                    format!(
                        "{} have weights summing to something other than 1 (first: vertex {i}, sum {sum:.4}). The mesh shrinks or swells when it deforms.",
                        plural(count, "vertex", "vertices")
                    ),
                    "Normalize all weights before export (Blender: Weights > Normalize All).",
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// LODs
// ---------------------------------------------------------------------------------------------

struct LodChain;

impl MeshRule for LodChain {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE224
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        if model.meshes.is_empty() {
            return;
        }
        let lods: BTreeSet<u8> = model.meshes.iter().flat_map(MeshPart::lods).collect();
        if !lods.contains(&0) {
            out.push(diag(
                ctx,
                self.code(),
                Severity::Error,
                None,
                "Model has no LOD 0".to_owned(),
                format!(
                    "No mesh is drawn at LOD 0 (LODs present: {}). Nothing would show up close to the camera.",
                    fmt_lods(&lods)
                ),
                "Mark the full-detail meshes as LOD 0 in the sidecar data or the export settings.",
            ));
            return;
        }
        let max = lods.iter().copied().max().unwrap_or(0);
        let gaps: Vec<u8> = (0..=max).filter(|l| !lods.contains(l)).collect();
        if !gaps.is_empty() {
            out.push(diag(
                ctx,
                self.code(),
                Severity::Warning,
                None,
                "Model has a gap in its LOD chain".to_owned(),
                format!(
                    "LODs present: {}; missing: {}. The mesh may vanish at the missing distances.",
                    fmt_lods(&lods),
                    fmt_lods(&gaps.iter().copied().collect())
                ),
                "Provide every LOD between 0 and the lowest detail one, or let one mesh cover several LODs.",
            ));
        }
    }
}

fn fmt_lods(lods: &BTreeSet<u8>) -> String {
    if lods.is_empty() {
        return "none".to_owned();
    }
    lods.iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

struct LodAgreement;

impl MeshRule for LodAgreement {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE225
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        let names: Vec<&str> = model
            .skeleton
            .as_ref()
            .map(super::model::Skeleton::names)
            .unwrap_or_default();
        let mut materials: BTreeMap<u8, BTreeSet<&str>> = BTreeMap::new();
        let mut bones: BTreeMap<u8, BTreeSet<&str>> = BTreeMap::new();
        for part in &model.meshes {
            let mat = model
                .materials
                .get(part.material)
                .map_or("(missing material)", |m| m.name.as_str());
            for lod in part.lods() {
                materials.entry(lod).or_default().insert(mat);
                let set = bones.entry(lod).or_default();
                if let Some(skin) = &part.skin {
                    for inf in skin.iter().flatten().filter(|i| i.weight != 0.0) {
                        if let Some(n) = names.get(usize::from(inf.bone)) {
                            set.insert(n);
                        }
                    }
                }
            }
        }
        let Some((&base_lod, base_mats)) = materials.iter().next() else {
            return;
        };
        let base_bones = bones.get(&base_lod).cloned().unwrap_or_default();
        for (&lod, mats) in materials.iter().skip(1) {
            let mut issues = Vec::new();
            if mats != base_mats {
                let only_base: Vec<&str> = base_mats.difference(mats).copied().collect();
                let only_here: Vec<&str> = mats.difference(base_mats).copied().collect();
                issues.push(format!(
                    "materials differ (only in LOD {base_lod}: [{}]; only in LOD {lod}: [{}])",
                    only_base.join(", "),
                    only_here.join(", ")
                ));
            }
            let here = bones.get(&lod).cloned().unwrap_or_default();
            let extra: Vec<&str> = here.difference(&base_bones).copied().collect();
            if !extra.is_empty() {
                issues.push(format!(
                    "LOD {lod} skins to bones LOD {base_lod} does not use: {}",
                    extra.into_iter().take(8).collect::<Vec<_>>().join(", ")
                ));
            }
            if !issues.is_empty() {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Warning,
                    None,
                    format!("LOD {lod} disagrees with LOD {base_lod}"),
                    format!(
                        "{}. The model can pop or change look when it switches LOD.",
                        issues.join("; ")
                    ),
                    "Use the same materials on every LOD, and skin lower LODs to the same bones (or a subset).",
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Layout, UVs, tangents
// ---------------------------------------------------------------------------------------------

struct LayoutMatchesMaterial;

impl MeshRule for LayoutMatchesMaterial {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE226
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            let Some(material) = model.materials.get(part.material) else {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Error,
                    Some(mesh_label(part)),
                    format!(
                        "Mesh '{}' points at a material that does not exist",
                        mesh_label(part)
                    ),
                    format!(
                        "Material index {} is past the end of the model's {}.",
                        part.material,
                        plural(model.materials.len(), "material", "materials")
                    ),
                    "Re-export the model so every mesh is bound to one of its materials.",
                ));
                continue;
            };
            let Some(expected) = &material.expected_layout else {
                continue;
            };
            if expected != &part.layout {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Error,
                    Some(mesh_label(part)),
                    format!(
                        "Mesh '{}' has a vertex layout its material '{}' cannot read",
                        mesh_label(part),
                        material.name
                    ),
                    format!(
                        "Mesh layout: [{}]. Material expects: [{}]. The shader would read garbage, which shows as exploded or black geometry.",
                        part.layout.describe(),
                        expected.describe()
                    ),
                    "Export with the layout the material expects (fablex fills this in when building from glTF), or bind a material made for this layout.",
                ));
            }
        }
    }
}

struct MissingUv;

impl MeshRule for MissingUv {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE227
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            if part.uv_sets.is_empty() && !part.layout.has(Semantic::TexCoord) {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Warning,
                    Some(mesh_label(part)),
                    format!("Mesh '{}' has no UV set", mesh_label(part)),
                    "Without texture coordinates every texture on this mesh samples one texel."
                        .to_owned(),
                    "Unwrap the mesh (or transfer UVs from the original) before export.",
                ));
            }
        }
    }
}

struct MissingTangents;

impl MeshRule for MissingTangents {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE228
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            let has_normals = !part.normals.is_empty() || part.layout.has(Semantic::Normal);
            let has_uv = !part.uv_sets.is_empty() || part.layout.has(Semantic::TexCoord);
            let has_tangents = !part.tangents.is_empty() || part.layout.has(Semantic::Tangent);
            if has_normals && has_uv && !has_tangents {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Warning,
                    Some(mesh_label(part)),
                    format!("Mesh '{}' has no tangents", mesh_label(part)),
                    "The mesh has normals and UVs but no tangents, so normal maps light it wrongly.".to_owned(),
                    "Export tangents (glTF: enable 'Tangents' in the exporter).",
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Body family
// ---------------------------------------------------------------------------------------------

struct BodyFamily;

impl MeshRule for BodyFamily {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE229
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        let Some(reference) = ctx.reference_body else {
            return;
        };
        let mut issues = Vec::new();
        if let Some(declared) = ctx.declared_family {
            if declared != reference.family {
                issues.push(format!(
                    "declared family '{declared}' but checked against '{}'",
                    reference.family
                ));
            }
        }
        let own: BTreeSet<&str> = model
            .skeleton
            .as_ref()
            .map(|s| s.names().into_iter().collect())
            .unwrap_or_default();
        let missing: Vec<&str> = reference
            .bones
            .iter()
            .map(String::as_str)
            .filter(|b| !own.contains(b))
            .collect();
        if !missing.is_empty() {
            issues.push(format!(
                "{} of the family's bones are missing ({})",
                missing.len(),
                missing
                    .iter()
                    .take(8)
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !reference.seam_vertices.is_empty() {
            let tol = reference.seam_tolerance.max(0.0);
            let tol2 = tol * tol;
            let lod0: Vec<&[f32; 3]> = model
                .meshes
                .iter()
                .filter(|m| m.lod_mask & 1 != 0)
                .flat_map(|m| m.positions.iter())
                .collect();
            let unmatched = reference
                .seam_vertices
                .iter()
                .filter(|s| !lod0.iter().any(|p| dist2(p, s) <= tol2))
                .count();
            if unmatched > 0 {
                issues.push(format!(
                    "{unmatched} of {} seam vertices have no LOD 0 vertex within {tol}",
                    reference.seam_vertices.len()
                ));
            }
        }
        if !issues.is_empty() {
            out.push(diag(
                ctx,
                self.code(),
                Severity::Error,
                None,
                format!("Mesh does not fit body family '{}'", reference.family),
                format!(
                    "{}. Parts made for this family would show gaps or fail to follow the body.",
                    issues.join("; ")
                ),
                "Start from the family's reference body, keep its bones and leave seam vertices where they are.",
            ));
        }
    }
}

fn dist2(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

// ---------------------------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------------------------

struct DegenerateTriangles;

impl MeshRule for DegenerateTriangles {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE230
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            let n = part.positions.len();
            let mut count = 0usize;
            let mut first = None;
            for (t, tri) in part.indices.as_chunks::<3>().0.iter().enumerate() {
                let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
                if a >= n || b >= n || c >= n {
                    continue; // reported by FX-E231
                }
                let degenerate = a == b
                    || b == c
                    || a == c
                    || area2(&part.positions[a], &part.positions[b], &part.positions[c])
                        <= f32::EPSILON * f32::EPSILON;
                if degenerate {
                    count += 1;
                    first.get_or_insert(t);
                }
            }
            if let Some(t) = first {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Warning,
                    Some(mesh_label(part)),
                    format!("Mesh '{}' has degenerate triangles", mesh_label(part)),
                    format!(
                        "{} have zero area or repeat a vertex (first: triangle {t}). They waste draw time and can break tangents.",
                        plural(count, "triangle", "triangles")
                    ),
                    "Merge by distance and delete degenerate geometry before export (Blender: Mesh > Clean Up).",
                ));
            }
        }
    }
}

fn area2(a: &[f32; 3], b: &[f32; 3], c: &[f32; 3]) -> f32 {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let x = u[1] * v[2] - u[2] * v[1];
    let y = u[2] * v[0] - u[0] * v[2];
    let z = u[0] * v[1] - u[1] * v[0];
    x * x + y * y + z * z
}

struct BadValues;

impl MeshRule for BadValues {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE231
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            let n = part.positions.len();
            let mut issues = Vec::new();
            let bad = |vals: &mut dyn Iterator<Item = f32>| vals.filter(|v| !v.is_finite()).count();
            let pos = bad(&mut part.positions.iter().flatten().copied());
            if pos > 0 {
                issues.push(format!("{pos} non-finite position values"));
            }
            let nrm = bad(&mut part.normals.iter().flatten().copied());
            if nrm > 0 {
                issues.push(format!("{nrm} non-finite normal values"));
            }
            let tan = bad(&mut part.tangents.iter().flatten().copied());
            if tan > 0 {
                issues.push(format!("{tan} non-finite tangent values"));
            }
            let uv = bad(&mut part.uv_sets.iter().flatten().flatten().copied());
            if uv > 0 {
                issues.push(format!("{uv} non-finite UV values"));
            }
            if let Some(skin) = &part.skin {
                let w = skin
                    .iter()
                    .flatten()
                    .filter(|i| !i.weight.is_finite() || i.weight < 0.0)
                    .count();
                if w > 0 {
                    issues.push(format!("{w} negative or non-finite bone weights"));
                }
                if skin.len() != n {
                    issues.push(format!(
                        "skin data covers {} vertices but the mesh has {n}",
                        skin.len()
                    ));
                }
            }
            for (label, len) in [
                ("normals", part.normals.len()),
                ("tangents", part.tangents.len()),
            ] {
                if len != 0 && len != n {
                    issues.push(format!("{len} {label} for {n} vertices"));
                }
            }
            for (i, set) in part.uv_sets.iter().enumerate() {
                if set.len() != n {
                    issues.push(format!(
                        "UV set {i} has {} entries for {n} vertices",
                        set.len()
                    ));
                }
            }
            for m in &part.morphs {
                let bad_d = bad(&mut m.positions.iter().chain(&m.normals).flatten().copied());
                if bad_d > 0 {
                    issues.push(format!(
                        "morph target '{}' has {bad_d} non-finite offsets",
                        m.name
                    ));
                }
                if m.positions.len() != n {
                    issues.push(format!(
                        "morph target '{}' has {} position offsets for {n} vertices",
                        m.name,
                        m.positions.len()
                    ));
                }
            }
            if part.indices.len() % 3 != 0 {
                issues.push(format!(
                    "{} indices is not a whole number of triangles",
                    part.indices.len()
                ));
            }
            let oob = part.indices.iter().filter(|&&i| i as usize >= n).count();
            if oob > 0 {
                let max = part.indices.iter().copied().max().unwrap_or(0);
                issues.push(format!(
                    "{oob} indices point past the last vertex (largest {max}, vertex count {n})"
                ));
            }
            if !issues.is_empty() {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Error,
                    Some(mesh_label(part)),
                    format!("Mesh '{}' has invalid values", mesh_label(part)),
                    format!("{}. The game can crash or draw spikes across the screen.", issues.join("; ")),
                    "Re-export the mesh; apply all transforms and remove NaN vertices (Blender: Mesh > Clean Up).",
                ));
            }
            let flat: Vec<&str> = part
                .morphs
                .iter()
                .filter(|m| {
                    !m.positions.is_empty() && m.positions.iter().flatten().all(|v| *v == 0.0)
                })
                .map(|m| m.name.as_str())
                .collect();
            if !flat.is_empty() {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Warning,
                    Some(mesh_label(part)),
                    format!(
                        "Mesh '{}' has morph targets that move nothing: {}",
                        mesh_label(part),
                        flat.join(", ")
                    ),
                    "Every offset is zero, so driving the channel changes nothing on this mesh.".to_owned(),
                    "Sculpt the shape key in Blender, or delete it if this part should not follow the channel.",
                ));
            }
        }
    }
}

struct BadBounds;

impl MeshRule for BadBounds {
    fn code(&self) -> ErrorCode {
        ErrorCode::FxE232
    }

    fn check(&self, model: &MeshModel, ctx: &LintContext<'_>, out: &mut Vec<Diagnostic>) {
        for part in &model.meshes {
            let Some(b) = part.bounds else { continue };
            let finite = b.min.iter().chain(b.max.iter()).all(|v| v.is_finite());
            let inverted = (0..3).any(|k| b.min[k] > b.max[k]);
            let reason = if !finite {
                Some("the box has non-finite corners".to_owned())
            } else if inverted {
                Some(format!("min {:?} is above max {:?}", b.min, b.max))
            } else {
                let outside = part
                    .positions
                    .iter()
                    .filter(|p| p.iter().all(|v| v.is_finite()))
                    .filter(|p| {
                        (0..3).any(|k| {
                            p[k] < b.min[k] - BOUNDS_TOLERANCE || p[k] > b.max[k] + BOUNDS_TOLERANCE
                        })
                    })
                    .count();
                (outside > 0).then(|| {
                    format!(
                        "{} lie outside the box",
                        plural(outside, "vertex", "vertices")
                    )
                })
            };
            if let Some(reason) = reason {
                out.push(diag(
                    ctx,
                    self.code(),
                    Severity::Error,
                    Some(mesh_label(part)),
                    format!("Mesh '{}' has a bad bounding box", mesh_label(part)),
                    format!("{reason}. The game culls the mesh by this box, so it can vanish at the screen edge."),
                    "Recompute bounds on export (fablex does this when building from glTF).",
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------------------------

/// One shipped asset path and the mod that ships it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShippedPath {
    /// Mod id.
    pub mod_id: String,
    /// Virtual path relative to `assets/`, with `/` separators.
    pub vpath: String,
    /// File on disk, for `location`.
    pub file: String,
}

/// `FX-E233`: paths that differ from another shipped path, or from a known game path, only by
/// letter case. Windows treats them as the same file while the virtual file system does not,
/// so the override silently misses or two mods fight over one file.
#[must_use]
pub fn case_only_path_collisions(
    shipped: &[ShippedPath],
    known_game_paths: &[String],
) -> Vec<Diagnostic> {
    let mut by_folded: BTreeMap<String, Vec<&ShippedPath>> = BTreeMap::new();
    for p in shipped {
        by_folded.entry(p.vpath.to_lowercase()).or_default().push(p);
    }
    let game: BTreeMap<String, &String> = known_game_paths
        .iter()
        .map(|g| (g.to_lowercase(), g))
        .collect();
    let mut out = Vec::new();
    for (folded, group) in &by_folded {
        let spellings: BTreeSet<&str> = group.iter().map(|p| p.vpath.as_str()).collect();
        if spellings.len() > 1 {
            let mods: Vec<String> = group.iter().map(|p| p.mod_id.clone()).collect();
            let list: Vec<String> = group
                .iter()
                .map(|p| format!("'{}' ({})", p.vpath, p.mod_id))
                .collect();
            out.push(
                Diagnostic::new(
                    ErrorCode::FxE233,
                    Severity::Warning,
                    format!("Asset paths differ only by letter case: {folded}"),
                    mods,
                    format!(
                        "{}. On Windows these are one file, so the overrides collide unpredictably.",
                        list.join(", ")
                    ),
                    "Spell the path exactly like the game's own file.",
                )
                .with_location(group[0].file.clone()),
            );
        }
        if let Some(original) = game.get(folded) {
            for p in group.iter().filter(|p| p.vpath != **original) {
                out.push(
                    Diagnostic::new(
                        ErrorCode::FxE233,
                        Severity::Warning,
                        format!("Asset path differs from the game's only by letter case: {}", p.vpath),
                        vec![p.mod_id.clone()],
                        format!(
                            "The game's file is '{original}'. The override may not apply on every loader."
                        ),
                        "Rename the file to match the game's spelling exactly.",
                    )
                    .with_location(p.file.clone()),
                );
            }
        }
    }
    out
}

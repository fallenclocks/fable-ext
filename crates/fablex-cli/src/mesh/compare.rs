//! Compares two decoded models by value.
//!
//! Used to check a build: the written bytes are decoded again and compared with what went in.
//! Game layouts quantize data, so bytes cannot be compared; values are compared within a
//! tolerance instead.

use super::model::{Aabb, Influence, MeshModel, MeshPart};

/// Bounding box of a point list, `None` when empty.
#[must_use]
pub fn compute_bounds(points: &[[f32; 3]]) -> Option<Aabb> {
    let first = *points.first()?;
    let mut b = Aabb {
        min: first,
        max: first,
    };
    for p in points {
        for (i, &v) in p.iter().enumerate() {
            b.min[i] = b.min[i].min(v);
            b.max[i] = b.max[i].max(v);
        }
    }
    Some(b)
}

/// Most differences reported before giving up.
const MAX_DIFFS: usize = 20;

/// Lists differences between `a` (what went in) and `b` (what came back), up to 20.
/// Floats may differ by `tol`. Zero-weight influences and influence order are ignored.
#[must_use]
pub fn compare_models(a: &MeshModel, b: &MeshModel, tol: f32) -> Vec<String> {
    let mut d = Diffs(Vec::new());
    let names = |m: &MeshModel| {
        m.materials
            .iter()
            .map(|x| x.name.clone())
            .collect::<Vec<_>>()
    };
    d.eq("material names", &names(a), &names(b));
    d.eq("morph target names", &a.morph_targets, &b.morph_targets);
    match (&a.skeleton, &b.skeleton) {
        (Some(sa), Some(sb)) => {
            d.eq("bone names", &sa.names(), &sb.names());
            for (x, y) in sa.bones.iter().zip(&sb.bones) {
                d.eq(
                    &format!("parent of bone '{}'", x.name),
                    &x.parent,
                    &y.parent,
                );
                d.floats(
                    &format!("rest translation of bone '{}'", x.name),
                    &x.rest.translation,
                    &y.rest.translation,
                    tol,
                );
                d.floats(
                    &format!("rest rotation of bone '{}'", x.name),
                    &x.rest.rotation,
                    &y.rest.rotation,
                    tol,
                );
                d.floats(
                    &format!("rest scale of bone '{}'", x.name),
                    &x.rest.scale,
                    &y.rest.scale,
                    tol,
                );
            }
        }
        (None, None) => {}
        _ => d.push("one model has a skeleton and the other does not".to_owned()),
    }
    d.eq("mesh part count", &a.meshes.len(), &b.meshes.len());
    for (i, (x, y)) in a.meshes.iter().zip(&b.meshes).enumerate() {
        compare_part(&mut d, i, x, y, tol);
        if d.0.len() >= MAX_DIFFS {
            break;
        }
    }
    d.0.truncate(MAX_DIFFS);
    d.0
}

fn compare_part(d: &mut Diffs, i: usize, x: &MeshPart, y: &MeshPart, tol: f32) {
    let p = format!("part {i} '{}'", x.name);
    d.eq(&format!("{p} name"), &x.name, &y.name);
    d.eq(&format!("{p} LOD mask"), &x.lod_mask, &y.lod_mask);
    d.eq(&format!("{p} material"), &x.material, &y.material);
    d.eq(&format!("{p} indices"), &x.indices, &y.indices);
    d.vecs(&format!("{p} positions"), &x.positions, &y.positions, tol);
    d.vecs(&format!("{p} normals"), &x.normals, &y.normals, tol);
    d.vecs(&format!("{p} tangents"), &x.tangents, &y.tangents, tol);
    d.eq(
        &format!("{p} UV set count"),
        &x.uv_sets.len(),
        &y.uv_sets.len(),
    );
    for (s, (ua, ub)) in x.uv_sets.iter().zip(&y.uv_sets).enumerate() {
        d.vecs(&format!("{p} UV set {s}"), ua, ub, tol);
    }
    match (&x.skin, &y.skin) {
        (Some(sa), Some(sb)) => {
            d.eq(&format!("{p} skinned vertex count"), &sa.len(), &sb.len());
            for (v, (ia, ib)) in sa.iter().zip(sb).enumerate() {
                let (na, nb) = (norm_influences(ia), norm_influences(ib));
                let same = na.len() == nb.len()
                    && na
                        .iter()
                        .zip(&nb)
                        .all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() <= tol);
                if !same {
                    d.push(format!(
                        "{p} weights differ first at vertex {v}: {na:?} vs {nb:?}"
                    ));
                    break;
                }
            }
        }
        (None, None) => {}
        _ => d.push(format!("{p}: one is skinned and the other is not")),
    }
    let morph_names = |m: &MeshPart| m.morphs.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
    d.eq(&format!("{p} morphs"), &morph_names(x), &morph_names(y));
    for (ma, mb) in x.morphs.iter().zip(&y.morphs) {
        d.vecs(
            &format!("{p} morph '{}' positions", ma.name),
            &ma.positions,
            &mb.positions,
            tol,
        );
        d.vecs(
            &format!("{p} morph '{}' normals", ma.name),
            &ma.normals,
            &mb.normals,
            tol,
        );
    }
}

fn norm_influences(v: &[Influence]) -> Vec<(u16, f32)> {
    let mut out: Vec<(u16, f32)> = v
        .iter()
        .filter(|i| i.weight != 0.0)
        .map(|i| (i.bone, i.weight))
        .collect();
    out.sort_by_key(|x| x.0);
    out
}

struct Diffs(Vec<String>);

impl Diffs {
    fn push(&mut self, s: String) {
        self.0.push(s);
    }

    fn eq<T: PartialEq + std::fmt::Debug>(&mut self, what: &str, a: &T, b: &T) {
        if a != b {
            let (sa, sb) = (format!("{a:?}"), format!("{b:?}"));
            if sa.len() + sb.len() > 200 {
                self.push(format!("{what} differ"));
            } else {
                self.push(format!("{what}: {sa} vs {sb}"));
            }
        }
    }

    fn floats(&mut self, what: &str, a: &[f32], b: &[f32], tol: f32) {
        if a.len() != b.len() || a.iter().zip(b).any(|(x, y)| (x - y).abs() > tol) {
            self.push(format!("{what}: {a:?} vs {b:?}"));
        }
    }

    fn vecs<const N: usize>(&mut self, what: &str, a: &[[f32; N]], b: &[[f32; N]], tol: f32) {
        if a.len() != b.len() {
            self.push(format!("{what}: {} vs {} values", a.len(), b.len()));
            return;
        }
        if let Some(i) = a
            .iter()
            .zip(b)
            .position(|(x, y)| x.iter().zip(y).any(|(p, q)| (p - q).abs() > tol))
        {
            self.push(format!(
                "{what} differ first at vertex {i}: {:?} vs {:?}",
                a[i], b[i]
            ));
        }
    }
}

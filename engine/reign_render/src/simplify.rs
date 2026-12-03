//! Quadric edge-collapse simplification, for levels of detail.
//!
//! Corners at the same place with the same texture coordinates, colour and
//! part are welded first, so a flat-shaded model (a copy of each corner per
//! face, differing only in normal) simplifies like a smooth one and comes
//! out flat-shaded again. Edges where the texture, colour or material
//! changes, and open borders, are features: their corners only slide along
//! them, so seams and silhouettes hold. Each collapse moves a corner onto a
//! neighbour (no new positions, so texture coordinates stay exact), picked
//! cheapest first by how far it strays from the planes of the faces merged
//! into it; collapses that would fold a face over are refused.

use std::collections::HashMap;

use crate::math3d::Vec3;
use crate::mesh::{MeshData, Vertex3D};

/// A sum of squared distances to planes, normalised by `weight`.
#[derive(Clone, Copy, Default)]
struct Quadric {
    /// a², ab, ac, ad, b², bc, bd, c², cd, d².
    q: [f64; 10],
    weight: f64,
}

impl Quadric {
    fn plane(n: [f64; 3], d: f64, weight: f64) -> Quadric {
        let [a, b, c] = n;
        let w = weight;
        Quadric {
            q: [
                a * a * w,
                a * b * w,
                a * c * w,
                a * d * w,
                b * b * w,
                b * c * w,
                b * d * w,
                c * c * w,
                c * d * w,
                d * d * w,
            ],
            weight,
        }
    }

    fn add(&mut self, o: &Quadric) {
        for (a, b) in self.q.iter_mut().zip(o.q) {
            *a += b;
        }
        self.weight += o.weight;
    }

    /// The mean squared distance from `p` to the planes.
    fn error(&self, p: [f64; 3]) -> f64 {
        let [x, y, z] = p;
        let q = &self.q;
        let e = q[0] * x * x
            + 2.0 * q[1] * x * y
            + 2.0 * q[2] * x * z
            + 2.0 * q[3] * x
            + q[4] * y * y
            + 2.0 * q[5] * y * z
            + 2.0 * q[6] * y
            + q[7] * z * z
            + 2.0 * q[8] * z
            + q[9];
        e.abs() / self.weight.max(1e-12)
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

/// How a corner may move.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Anywhere onto a neighbour.
    Free,
    /// Only along its two feature edges.
    Slide,
    /// Never.
    Locked,
}

/// A welded corner: a position, and the original vertex its other data
/// comes from.
#[derive(Clone, Copy)]
struct Wedge {
    pos: u32,
    vertex: u32,
}

/// `mesh` with about `ratio` (0 to 1) of its triangles. See the module.
pub fn simplify(mesh: &MeshData, ratio: f32) -> MeshData {
    let tri_count = mesh.indices.len() / 3;
    if ratio >= 1.0 || tri_count < 8 {
        return mesh.clone();
    }
    let target = ((tri_count as f32 * ratio.max(0.0)).ceil() as usize).max(2);
    let parts: Vec<std::ops::Range<u32>> = if mesh.submeshes.is_empty() {
        std::iter::once(0..mesh.indices.len() as u32).collect()
    } else {
        mesh.submeshes.clone()
    };
    let at = |i: u32| {
        let p = mesh.vertices[i as usize].position;
        [p.x as f64, p.y as f64, p.z as f64]
    };

    // Flat-shaded models get flat normals back; smooth ones keep theirs,
    // with hard edges as features.
    let (mut flat_corners, mut corners) = (0usize, 0usize);
    for t in mesh.indices.as_chunks::<3>().0 {
        let n = cross(sub(at(t[1]), at(t[0])), sub(at(t[2]), at(t[0])));
        let len = length(n);
        if len <= 1e-12 {
            continue;
        }
        for &i in t {
            let vn = mesh.vertices[i as usize].normal;
            let vn = [vn.x as f64, vn.y as f64, vn.z as f64];
            corners += 1;
            if dot(n, vn) / (len * length(vn).max(1e-12)) > 0.99 {
                flat_corners += 1;
            }
        }
    }
    let flat = corners > 0 && flat_corners * 4 >= corners * 3;

    // Weld positions, then corners.
    let mut positions: Vec<[f64; 3]> = Vec::new();
    let mut pos_ids: HashMap<[u32; 3], u32> = HashMap::new();
    let pos_of: Vec<u32> = mesh
        .vertices
        .iter()
        .map(|v| {
            let key = [v.position.x.to_bits(), v.position.y.to_bits(), v.position.z.to_bits()];
            *pos_ids.entry(key).or_insert_with(|| {
                positions.push([v.position.x as f64, v.position.y as f64, v.position.z as f64]);
                positions.len() as u32 - 1
            })
        })
        .collect();
    let mut wedges: Vec<Wedge> = Vec::new();
    let mut wedge_ids: HashMap<(u32, [u32; 9], u32), u32> = HashMap::new();
    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(tri_count);
    let mut tri_part: Vec<u32> = Vec::with_capacity(tri_count);
    for (part, range) in parts.iter().enumerate() {
        for t in mesh.indices[range.start as usize..range.end as usize].as_chunks::<3>().0 {
            if pos_of[t[0] as usize] == pos_of[t[1] as usize]
                || pos_of[t[1] as usize] == pos_of[t[2] as usize]
                || pos_of[t[0] as usize] == pos_of[t[2] as usize]
            {
                continue;
            }
            let w = [t[0], t[1], t[2]].map(|i| {
                let v = &mesh.vertices[i as usize];
                let n = if flat { [0.0; 3] } else { [v.normal.x, v.normal.y, v.normal.z] };
                let attrs = [
                    v.uv[0], v.uv[1], v.color.r, v.color.g, v.color.b, v.color.a, n[0], n[1], n[2],
                ]
                .map(f32::to_bits);
                let pos = pos_of[i as usize];
                *wedge_ids.entry((pos, attrs, part as u32)).or_insert_with(|| {
                    wedges.push(Wedge { pos, vertex: i });
                    wedges.len() as u32 - 1
                })
            });
            tris.push(w);
            tri_part.push(part as u32);
        }
    }
    let n_pos = positions.len();
    let mut alive = vec![true; tris.len()];
    let mut alive_count = tris.len();
    let mut adjacent: Vec<Vec<u32>> = vec![Vec::new(); n_pos];
    for (t, w) in tris.iter().enumerate() {
        for &c in w {
            adjacent[wedges[c as usize].pos as usize].push(t as u32);
        }
    }
    let tri_pos = |w: &[u32; 3], wedges: &[Wedge]| w.map(|c| wedges[c as usize].pos);

    // Face quadrics, weighted by area.
    let mut quadrics = vec![Quadric::default(); n_pos];
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for p in &positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let diagonal = length(sub(hi, lo)).max(1e-9);
    for w in &tris {
        let [a, b, c] = tri_pos(w, &wedges).map(|p| positions[p as usize]);
        let n = cross(sub(b, a), sub(c, a));
        let len = length(n);
        if len <= 1e-18 {
            continue;
        }
        let n = n.map(|v| v / len);
        let q = Quadric::plane(n, -dot(n, a), len * 0.5);
        for p in tri_pos(w, &wedges) {
            quadrics[p as usize].add(&q);
        }
    }

    // Feature edges: open borders and seams (the faces either side use
    // different corners).
    let mut edges: HashMap<(u32, u32), Vec<(u32, u32)>> = HashMap::new();
    for w in &tris {
        for k in 0..3 {
            let (wa, wb) = (w[k], w[(k + 1) % 3]);
            let (pa, pb) = (wedges[wa as usize].pos, wedges[wb as usize].pos);
            let (key, val) = if pa < pb { ((pa, pb), (wa, wb)) } else { ((pb, pa), (wb, wa)) };
            edges.entry(key).or_default().push(val);
        }
    }
    let mut features: Vec<Vec<u32>> = vec![Vec::new(); n_pos];
    let mut kinds = vec![Kind::Free; n_pos];
    for (&(a, b), sides) in &edges {
        let feature = sides.len() != 2 || sides[0] != sides[1];
        if !feature {
            continue;
        }
        features[a as usize].push(b);
        features[b as usize].push(a);
        // A border keeps its shape: a plane along the edge, upright to the
        // face, pulls corners that leave the line back.
        let (pa, pb) = (positions[a as usize], positions[b as usize]);
        let edge = sub(pb, pa);
        let len = length(edge);
        if len <= 1e-12 {
            continue;
        }
        let (wa, wb) = sides[0];
        let third = tris
            .iter()
            .find(|w| w.contains(&wa) && w.contains(&wb))
            .and_then(|w| w.iter().find(|&&c| c != wa && c != wb))
            .map(|&c| positions[wedges[c as usize].pos as usize]);
        let Some(third) = third else { continue };
        let face = cross(edge, sub(third, pa));
        let side = cross(edge, face);
        let side_len = length(side);
        if side_len <= 1e-18 {
            continue;
        }
        let n = side.map(|v| v / side_len);
        let q = Quadric::plane(n, -dot(n, pa), len * len * 4.0);
        quadrics[a as usize].add(&q);
        quadrics[b as usize].add(&q);
    }
    for p in 0..n_pos {
        features[p].sort_unstable();
        features[p].dedup();
        kinds[p] = match features[p].len() {
            0 => Kind::Free,
            2 => Kind::Slide,
            _ => Kind::Locked,
        };
    }
    // A corner with more than one welded copy but no feature edge is
    // something odd (a pinch): keep it.
    let mut copies = vec![0u32; n_pos];
    for w in &wedges {
        copies[w.pos as usize] += 1;
    }
    for p in 0..n_pos {
        if kinds[p] == Kind::Free && copies[p] > 1 {
            kinds[p] = Kind::Locked;
        }
    }

    let limit = (diagonal * 0.08).powi(2);
    let mut touched = vec![false; n_pos];
    let mut candidates: Vec<(f64, u32, u32)> = Vec::new();
    while alive_count > target {
        candidates.clear();
        for (t, w) in tris.iter().enumerate() {
            if !alive[t] {
                continue;
            }
            let p = tri_pos(w, &wedges);
            for k in 0..3 {
                let (a, b) = (p[k], p[(k + 1) % 3]);
                if a > b {
                    continue;
                }
                let mut best: Option<(f64, u32, u32)> = None;
                for (u, v) in [(a, b), (b, a)] {
                    let ok = match kinds[u as usize] {
                        Kind::Free => true,
                        Kind::Slide => features[u as usize].contains(&v),
                        Kind::Locked => false,
                    };
                    if ok {
                        let cost = quadrics[u as usize].error(positions[v as usize]);
                        if best.is_none_or(|(c, ..)| cost < c) {
                            best = Some((cost, u, v));
                        }
                    }
                }
                candidates.extend(best);
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        touched.iter_mut().for_each(|t| *t = false);
        let mut collapsed = 0;
        for &(cost, u, v) in &candidates {
            if alive_count <= target || cost > limit {
                break;
            }
            if touched[u as usize] || touched[v as usize] {
                continue;
            }
            if let Some(remap) = check(u, v, &tris, &alive, &wedges, &adjacent, &positions) {
                // Collapse u onto v.
                let around = std::mem::take(&mut adjacent[u as usize]);
                for t in around {
                    let ti = t as usize;
                    if !alive[ti] {
                        continue;
                    }
                    let p = tri_pos(&tris[ti], &wedges);
                    if p.contains(&v) {
                        alive[ti] = false;
                        alive_count -= 1;
                        continue;
                    }
                    for c in &mut tris[ti] {
                        if let Some(&(_, to)) = remap.iter().find(|(from, _)| from == c) {
                            *c = to;
                        }
                    }
                    adjacent[v as usize].push(t);
                }
                let qu = quadrics[u as usize];
                quadrics[v as usize].add(&qu);
                if kinds[u as usize] == Kind::Slide {
                    // The feature line now runs straight from v to u's other
                    // neighbour on it.
                    let other = features[u as usize].iter().copied().find(|&f| f != v);
                    if let Some(w) = other {
                        for f in &mut features[w as usize] {
                            if *f == u {
                                *f = v;
                            }
                        }
                        for f in &mut features[v as usize] {
                            if *f == u {
                                *f = w;
                            }
                        }
                        features[v as usize].sort_unstable();
                        features[v as usize].dedup();
                        features[w as usize].sort_unstable();
                        features[w as usize].dedup();
                        if features[v as usize].len() != 2 && kinds[v as usize] == Kind::Slide {
                            kinds[v as usize] = Kind::Locked;
                        }
                    }
                }
                kinds[u as usize] = Kind::Locked;
                adjacent[v as usize].retain(|&t| alive[t as usize]);
                touched[u as usize] = true;
                touched[v as usize] = true;
                collapsed += 1;
            }
        }
        if collapsed == 0 {
            break;
        }
    }

    // Write it out, part by part.
    let mut out = MeshData::default();
    let mut index_of: HashMap<(u32, [u32; 3]), u32> = HashMap::new();
    let mut submeshes = Vec::with_capacity(parts.len());
    for part in 0..parts.len() as u32 {
        let start = out.indices.len() as u32;
        for (t, w) in tris.iter().enumerate() {
            if !alive[t] || tri_part[t] != part {
                continue;
            }
            let [a, b, c] = tri_pos(w, &wedges).map(|p| positions[p as usize]);
            let n = cross(sub(b, a), sub(c, a));
            let len = length(n);
            if len <= 1e-18 {
                continue;
            }
            let face = n.map(|v| (v / len) as f32);
            for &c in w {
                let wedge = wedges[c as usize];
                let normal_key = if flat { face.map(f32::to_bits) } else { [0; 3] };
                let next = out.vertices.len() as u32;
                let i = *index_of.entry((c, normal_key)).or_insert_with(|| {
                    let src = &mesh.vertices[wedge.vertex as usize];
                    let p = positions[wedge.pos as usize];
                    out.vertices.push(Vertex3D {
                        position: Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32),
                        normal: if flat {
                            Vec3::new(face[0], face[1], face[2])
                        } else {
                            src.normal
                        },
                        ..*src
                    });
                    if !mesh.skin.is_empty() {
                        out.skin.push(mesh.skin[wedge.vertex as usize]);
                    }
                    next
                });
                out.indices.push(i);
            }
        }
        submeshes.push(start..out.indices.len() as u32);
    }
    if !mesh.submeshes.is_empty() {
        out.submeshes = submeshes;
    }
    out
}

/// Whether moving position `u` onto `v` is safe; if so, which corner of
/// `v` each of `u`'s corners becomes.
fn check(
    u: u32,
    v: u32,
    tris: &[[u32; 3]],
    alive: &[bool],
    wedges: &[Wedge],
    adjacent: &[Vec<u32>],
    positions: &[[f64; 3]],
) -> Option<Vec<(u32, u32)>> {
    let pos = |c: u32| wedges[c as usize].pos;
    let live = |p: u32| adjacent[p as usize].iter().copied().filter(|&t| alive[t as usize]);
    // u's corners, each matched to v's in a face they share.
    let mut remap: Vec<(u32, u32)> = Vec::new();
    let mut shared_faces = 0;
    for t in live(u) {
        let w = &tris[t as usize];
        let &cu = w.iter().find(|&&c| pos(c) == u)?;
        if let Some(&cv) = w.iter().find(|&&c| pos(c) == v) {
            shared_faces += 1;
            match remap.iter().find(|(from, _)| *from == cu) {
                Some(&(_, to)) if to != cv => return None,
                Some(_) => {}
                None => remap.push((cu, cv)),
            }
        }
    }
    if shared_faces == 0 {
        return None;
    }
    for t in live(u) {
        let w = &tris[t as usize];
        let cu = *w.iter().find(|&&c| pos(c) == u)?;
        if !remap.iter().any(|(from, _)| *from == cu) {
            return None;
        }
    }
    // Link condition: u and v share no neighbours beyond the faces
    // between them, or the surface would pinch.
    let neighbours = |p: u32| {
        let mut n: Vec<u32> = live(p)
            .flat_map(|t| tris[t as usize].map(pos))
            .filter(|&q| q != p)
            .collect();
        n.sort_unstable();
        n.dedup();
        n
    };
    let (nu, nv) = (neighbours(u), neighbours(v));
    let common = nu.iter().filter(|q| **q != v && nv.binary_search(q).is_ok()).count();
    if common > shared_faces {
        return None;
    }
    // No face may fold over or squash flat.
    let to = positions[v as usize];
    for t in live(u) {
        let p = tris[t as usize].map(pos);
        if p.contains(&v) {
            continue;
        }
        let corners = p.map(|q| positions[q as usize]);
        let moved = p.map(|q| if q == u { to } else { positions[q as usize] });
        let before = cross(sub(corners[1], corners[0]), sub(corners[2], corners[0]));
        let after = cross(sub(moved[1], moved[0]), sub(moved[2], moved[0]));
        let (lb, la) = (length(before), length(after));
        if la <= 1e-12 * lb.max(1e-12) || dot(before, after) < 0.25 * lb * la {
            return None;
        }
    }
    Some(remap)
}

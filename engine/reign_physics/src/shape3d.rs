//! 3D collision shapes and the tests between them, in [`P`] precision.
//!
//! Two kinds of shape cover the 3D colliders:
//!
//! - [`Shape3D::Round`]: every point within a radius of a line segment. A
//!   sphere is one with both ends at its centre, a capsule one along its
//!   length.
//! - [`Shape3D::Box`]: an oriented box, its centre, axes and half sizes.
//!
//! [`touch`] says how far two shapes overlap and which way to push them
//! apart; [`raycast`] where a ray first enters one. Everything is integer
//! maths, so the answers are the same on every machine.
//!
//! A terrain is a [`Heightfield`]: a grid of heights, solid below, with its
//! own [`Heightfield::touch`] and [`Heightfield::raycast`].

use crate::precise::{Basis, ONE, P, P_BITS, P3, div, mul};

/// A collision shape in world space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shape3D {
    /// Every point within `radius` of the segment from `a` to `b`: a sphere
    /// when `a == b`, a capsule otherwise.
    Round { a: P3, b: P3, radius: P },
    /// A box turned by `axes`, `half` its size along each.
    Box { centre: P3, axes: Basis, half: P3 },
}

/// An axis-aligned box round a shape, for the broad phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Aabb3 {
    pub min: P3,
    pub max: P3,
}

impl Aabb3 {
    pub fn overlaps(&self, o: &Aabb3) -> bool {
        self.min.x <= o.max.x
            && o.min.x <= self.max.x
            && self.min.y <= o.max.y
            && o.min.y <= self.max.y
            && self.min.z <= o.max.z
            && o.min.z <= self.max.z
    }

    /// Grown by `by` on every side.
    pub fn grown(self, by: P) -> Aabb3 {
        let g = P3::new(by, by, by);
        Aabb3 { min: self.min - g, max: self.max + g }
    }

    /// Also covering itself moved by `delta`.
    pub fn swept(self, delta: P3) -> Aabb3 {
        Aabb3 { min: self.min.min(self.min + delta), max: self.max.max(self.max + delta) }
    }
}

/// How two shapes meet: push the second along `normal` (a unit vector from
/// the first towards the second) by `depth` to part them. A negative depth
/// is the gap between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Touch {
    pub normal: P3,
    pub depth: P,
}

impl Touch {
    fn flipped(self) -> Touch {
        Touch { normal: -self.normal, depth: self.depth }
    }
}

/// Edge-to-edge axes must beat a face's overlap by this much to be chosen,
/// so boxes resting face to face don't flicker between normals.
const EDGE_BIAS: P = ONE / 256;
/// Cross products shorter than this are parallel edges, no axis at all.
const TINY: P = ONE / 1024;

impl Shape3D {
    /// A sphere.
    pub fn sphere(centre: P3, radius: P) -> Shape3D {
        Shape3D::Round { a: centre, b: centre, radius }
    }

    pub fn aabb(&self) -> Aabb3 {
        match *self {
            Shape3D::Round { a, b, radius } => Aabb3 { min: a.min(b), max: a.max(b) }.grown(radius),
            Shape3D::Box { centre, axes, half } => {
                let reach =
                    |i: usize| (0..3).map(|j| mul(axes.0[j].get(i).abs(), half.get(j))).sum::<P>();
                let e = P3::new(reach(0), reach(1), reach(2));
                Aabb3 { min: centre - e, max: centre + e }
            }
        }
    }

    /// The shape moved by `delta`.
    pub fn moved(self, delta: P3) -> Shape3D {
        match self {
            Shape3D::Round { a, b, radius } => {
                Shape3D::Round { a: a + delta, b: b + delta, radius }
            }
            Shape3D::Box { centre, axes, half } => {
                Shape3D::Box { centre: centre + delta, axes, half }
            }
        }
    }

    /// The shape as seen from a frame at `origin` turned by `basis`: what
    /// [`Shape3D::placed`] with the same frame turns back into this one.
    pub fn local_to(self, origin: P3, basis: Basis) -> Shape3D {
        let at = |p: P3| basis.unapply(p - origin);
        match self {
            Shape3D::Round { a, b, radius } => Shape3D::Round { a: at(a), b: at(b), radius },
            Shape3D::Box { centre, axes, half } => Shape3D::Box {
                centre: at(centre),
                axes: Basis(axes.0.map(|v| basis.unapply(v))),
                half,
            },
        }
    }

    /// A shape given in a frame's own space put in the world, the frame at
    /// `origin` turned by `basis`.
    pub fn placed(self, origin: P3, basis: Basis) -> Shape3D {
        let at = |p: P3| origin + basis.apply(p);
        match self {
            Shape3D::Round { a, b, radius } => Shape3D::Round { a: at(a), b: at(b), radius },
            Shape3D::Box { centre, axes, half } => {
                Shape3D::Box { centre: at(centre), axes: axes.then(basis), half }
            }
        }
    }

    /// The middle of the shape.
    pub fn centre(&self) -> P3 {
        match *self {
            Shape3D::Round { a, b, .. } => {
                P3::new((a.x + b.x) / 2, (a.y + b.y) / 2, (a.z + b.z) / 2)
            }
            Shape3D::Box { centre, .. } => centre,
        }
    }

    /// How far inside the shape `p` is (negative outside), with the way out
    /// of it nearest `p` (a unit vector).
    pub fn depth_at(&self, p: P3) -> (P, P3) {
        match *self {
            Shape3D::Round { a, b, radius } => {
                let q = closest_on_segment(a, b, p);
                let d = p - q;
                let len = d.length();
                let out = if len == 0 { P3::Y } else { d.normalize() };
                (radius - len, out)
            }
            Shape3D::Box { centre, axes, half } => {
                let t = point_box(p, 0, centre, axes, half);
                // `point_box` pushes the box away from the point; the way
                // out of the box is the opposite.
                (t.depth, -t.normal)
            }
        }
    }
}

/// The point on the segment from `a` to `b` nearest `p`.
pub fn closest_on_segment(a: P3, b: P3, p: P3) -> P3 {
    let ab = b - a;
    let len2 = ab.dot(ab);
    if len2 == 0 {
        return a;
    }
    let t = div((p - a).dot(ab), len2).clamp(0, ONE);
    a + ab * t
}

/// The nearest points on two segments, `p1`-`q1` and `p2`-`q2`
/// (after Ericson, Real-Time Collision Detection, 5.1.9).
fn closest_between_segments(p1: P3, q1: P3, p2: P3, q2: P3) -> (P3, P3) {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);
    if a == 0 && e == 0 {
        return (p1, p2);
    }
    let (s, t);
    if a == 0 {
        s = 0;
        t = div(f, e).clamp(0, ONE);
    } else {
        let c = d1.dot(r);
        if e == 0 {
            t = 0;
            s = div(-c, a).clamp(0, ONE);
        } else {
            let b = d1.dot(d2);
            let denom = mul(a, e) - mul(b, b);
            let s0 = if denom > 0 { div(mul(b, f) - mul(c, e), denom).clamp(0, ONE) } else { 0 };
            let t0 = div(mul(b, s0) + f, e);
            if t0 < 0 {
                t = 0;
                s = div(-c, a).clamp(0, ONE);
            } else if t0 > ONE {
                t = ONE;
                s = div(b - c, a).clamp(0, ONE);
            } else {
                t = t0;
                s = s0;
            }
        }
    }
    (p1 + d1 * s, p2 + d2 * t)
}

/// A ball of `radius` at `p` against a box: which way to push the box away
/// from the ball, and how far they overlap.
fn point_box(p: P3, radius: P, centre: P3, axes: Basis, half: P3) -> Touch {
    let local = axes.unapply(p - centre);
    let clamped = P3::new(
        local.x.clamp(-half.x, half.x),
        local.y.clamp(-half.y, half.y),
        local.z.clamp(-half.z, half.z),
    );
    if clamped != local {
        let d = local - clamped;
        let dist = d.length();
        // From the ball towards the box.
        let normal = axes.apply(-d).normalize();
        return Touch { normal, depth: radius - dist };
    }
    // Inside: out through the nearest face.
    let mut best = (P::MAX, 0usize);
    for i in 0..3 {
        let pen = half.get(i) - local.get(i).abs();
        if pen < best.0 {
            best = (pen, i);
        }
    }
    let (pen, i) = best;
    let side = if local.get(i) < 0 { ONE } else { -ONE };
    Touch { normal: axes.0[i] * side, depth: pen + radius }
}

/// How `a` and `b` meet, or `None` if their bounding boxes are farther
/// apart than `margin`. Within the margin the touch's depth can be
/// negative: the gap still between them.
pub fn touch(a: &Shape3D, b: &Shape3D, margin: P) -> Option<Touch> {
    if !a.aabb().grown(margin).overlaps(&b.aabb()) {
        return None;
    }
    Some(match (*a, *b) {
        (
            Shape3D::Round { a: a1, b: b1, radius: r1 },
            Shape3D::Round { a: a2, b: b2, radius: r2 },
        ) => {
            let (p, q) = closest_between_segments(a1, b1, a2, b2);
            let d = q - p;
            let dist = d.length();
            let normal = if dist > 0 {
                d.normalize()
            } else {
                // Intersecting centre lines separate perpendicular to both.
                // A centre-to-centre normal may run along a capsule and fail
                // to part it even after moving by the reported depth.
                let u = b1 - a1;
                let v = b2 - a2;
                let cross = u.cross(v);
                if cross.length() > TINY {
                    cross.normalize()
                } else {
                    let along = if u.length() > 0 { u } else { v };
                    perpendicular(along)
                }
            };
            Touch { normal, depth: r1 + r2 - dist }
        }
        (Shape3D::Round { a: s, b: e, radius }, Shape3D::Box { centre, axes, half }) => {
            round_box(s, e, radius, centre, axes, half)
        }
        (Shape3D::Box { .. }, Shape3D::Round { .. }) => touch(b, a, margin)?.flipped(),
        (
            Shape3D::Box { centre: ca, axes: aa, half: ha },
            Shape3D::Box { centre: cb, axes: ab, half: hb },
        ) => box_box(ca, aa, ha, cb, ab, hb),
    })
}

/// One point where two shapes meet: where (midway through the overlap),
/// which way to push the second away from the first (a unit vector) and
/// how deep they overlap there (negative is a gap).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContactPoint {
    pub point: P3,
    pub normal: P3,
    pub depth: P,
}

/// Where `a` and `b` meet, as up to four points: what a body that turns
/// needs, so a box resting on a face is held at its corners and one on an
/// edge tips over. Boxes clip the face of one against the face of the other
/// that meets it (or, edge to edge, the nearest points of the two edges);
/// a ball or capsule meets at the nearest point of the balls round its ends
/// and middle. Empty if they're farther apart than `margin`.
pub fn manifold(a: &Shape3D, b: &Shape3D, margin: P) -> Vec<ContactPoint> {
    let Some(t) = touch(a, b, margin) else { return Vec::new() };
    if t.depth < -margin {
        return Vec::new();
    }
    let flip = |points: Vec<ContactPoint>| {
        points.into_iter().map(|c| ContactPoint { normal: -c.normal, ..c }).collect()
    };
    let points = match (*a, *b) {
        (Shape3D::Round { a: s, b: e, radius }, other) => {
            round_points(s, e, radius, &other, t, margin)
        }
        (_, Shape3D::Round { a: s, b: e, radius }) => {
            flip(round_points(s, e, radius, a, Touch { normal: -t.normal, depth: t.depth }, margin))
        }
        (
            Shape3D::Box { centre: ca, axes: aa, half: ha },
            Shape3D::Box { centre: cb, axes: ab, half: hb },
        ) => box_points((ca, aa, ha), (cb, ab, hb), t, margin),
    };
    reduce(points)
}

/// The balls round a round shape's ends and middle against `other`, each
/// meeting it at most once; the whole shape's touch `t` if none of them do
/// (a capsule lying across an edge).
fn round_points(
    s: P3,
    e: P3,
    radius: P,
    other: &Shape3D,
    t: Touch,
    margin: P,
) -> Vec<ContactPoint> {
    let mid = P3::new((s.x + e.x) / 2, (s.y + e.y) / 2, (s.z + e.z) / 2);
    let samples: Vec<P3> = if s == e { vec![s] } else { vec![s, mid, e] };
    let mut out = Vec::new();
    for c in samples {
        if let Some(t) = touch(&Shape3D::sphere(c, radius), other, margin)
            && t.depth >= -margin
        {
            out.push(ContactPoint { point: c + t.normal * (radius - t.depth / 2), ..from(t) });
        }
    }
    if out.is_empty() {
        let c = closest_on_segment(s, e, other.centre());
        out.push(ContactPoint { point: c + t.normal * (radius - t.depth / 2), ..from(t) });
    }
    out
}

fn from(t: Touch) -> ContactPoint {
    ContactPoint { point: P3::ZERO, normal: t.normal, depth: t.depth }
}

type BoxParts = (P3, Basis, P3);

/// The axis of a box most along `n`, how much (0 to one) and which way.
fn facing(axes: Basis, n: P3) -> (usize, P, P) {
    let mut best = (0, -1, ONE);
    for (i, axis) in axes.0.iter().enumerate() {
        let d = axis.dot(n);
        if d.abs() > best.1 {
            best = (i, d.abs(), if d < 0 { -ONE } else { ONE });
        }
    }
    best
}

/// Faces this close to the normal (cosine) count as face contacts.
const FACE: P = ONE * 9 / 10;

fn box_points(a: BoxParts, b: BoxParts, t: Touch, margin: P) -> Vec<ContactPoint> {
    let n = t.normal;
    let (ia, fa, sa) = facing(a.1, n);
    let (ib, fb, sb) = facing(b.1, -n);
    if fa < FACE && fb < FACE {
        // Edge to edge: the nearest points of the edges each box reaches
        // furthest with towards the other.
        let edge = |(c, axes, half): BoxParts, dir: P3| {
            let k = (0..3).min_by_key(|&i| axes.0[i].dot(dir).abs()).unwrap_or(0);
            let mut mid = c;
            for i in (0..3).filter(|&i| i != k) {
                let s = if axes.0[i].dot(dir) < 0 { -ONE } else { ONE };
                mid += axes.0[i] * mul(half.get(i), s);
            }
            let along = axes.0[k] * half.get(k);
            (mid - along, mid + along)
        };
        let (p1, q1) = edge(a, n);
        let (p2, q2) = edge(b, -n);
        let (x, y) = closest_between_segments(p1, q1, p2, q2);
        let point = P3::new((x.x + y.x) / 2, (x.y + y.y) / 2, (x.z + y.z) / 2);
        return vec![ContactPoint { point, normal: n, depth: t.depth }];
    }
    // The face more square to the normal is the reference; the other
    // box's face against it is clipped to it.
    let (reference, incident, axis, side, flipped) =
        if fa + ONE / 64 >= fb { (a, b, ia, sa, false) } else { (b, a, ib, sb, true) };
    // The reference face's outward normal, towards the incident box.
    let towards = reference.1.0[axis] * side;
    let (j, _, sj) = facing(incident.1, -towards);
    let (ci, axes_i, hi) = incident;
    let face_centre = ci + axes_i.0[j] * mul(hi.get(j), sj);
    let (u, v) = ((j + 1) % 3, (j + 2) % 3);
    let (du, dv) = (axes_i.0[u] * hi.get(u), axes_i.0[v] * hi.get(v));
    let (cr, axes_r, hr) = reference;
    let local = |p: P3| axes_r.unapply(p - cr);
    let mut poly: Vec<P3> = vec![
        local(face_centre + du + dv),
        local(face_centre + du - dv),
        local(face_centre - du - dv),
        local(face_centre - du + dv),
    ];
    for k in (0..3).filter(|&k| k != axis) {
        for sign in [ONE, -ONE] {
            poly = clip(&poly, k, sign, hr.get(k));
        }
    }
    let normal = if flipped { -towards } else { towards };
    let mut out = Vec::new();
    for p in poly {
        let depth = hr.get(axis) - mul(p.get(axis), side);
        if depth < -margin {
            continue;
        }
        // Halfway between the incident point and the reference face.
        let mut q = p;
        let lift = mul(depth / 2, side);
        q = match axis {
            0 => P3::new(q.x + lift, q.y, q.z),
            1 => P3::new(q.x, q.y + lift, q.z),
            _ => P3::new(q.x, q.y, q.z + lift),
        };
        out.push(ContactPoint { point: cr + axes_r.apply(q), normal, depth });
    }
    if out.is_empty() {
        // Nothing left after clipping (a sliver): the deepest corner.
        let (c, axes, half) = b;
        let mut corner = c;
        for (i, &axis) in axes.0.iter().enumerate() {
            let s = if axis.dot(n) > 0 { -ONE } else { ONE };
            corner += axis * mul(half.get(i), s);
        }
        out.push(ContactPoint { point: corner + n * (t.depth / 2), normal: n, depth: t.depth });
    }
    out
}

/// The polygon `poly` (in a box's own space) cut to the side of the plane
/// `sign * p[axis] <= limit`.
fn clip(poly: &[P3], axis: usize, sign: P, limit: P) -> Vec<P3> {
    let inside = |p: P3| mul(p.get(axis), sign) <= limit;
    let mut out = Vec::new();
    for (i, &p) in poly.iter().enumerate() {
        let q = poly[(i + 1) % poly.len()];
        if inside(p) {
            out.push(p);
        }
        if inside(p) != inside(q) {
            let (dp, dq) = (mul(p.get(axis), sign) - limit, mul(q.get(axis), sign) - limit);
            let t = div(dp, dp - dq);
            out.push(p + (q - p) * t);
        }
    }
    out
}

/// At most four of `points`: the deepest, then each next the one that
/// spreads them most (so a face keeps its corners). Ties go to the first.
pub fn reduce(points: Vec<ContactPoint>) -> Vec<ContactPoint> {
    if points.len() <= 4 {
        return points;
    }
    let pick = |score: &dyn Fn(&ContactPoint) -> i128, taken: &[usize]| {
        let mut best: Option<(i128, usize)> = None;
        for (i, p) in points.iter().enumerate() {
            if taken.contains(&i) {
                continue;
            }
            let s = score(p);
            if best.is_none_or(|(b, _)| s > b) {
                best = Some((s, i));
            }
        }
        best.map(|(_, i)| i)
    };
    let far = |a: P3, b: P3| {
        let d = a - b;
        d.x as i128 * d.x as i128 + d.y as i128 * d.y as i128 + d.z as i128 * d.z as i128
    };
    let mut taken = Vec::new();
    taken.extend(pick(&|p| p.depth as i128, &taken));
    let first = points[taken[0]].point;
    taken.extend(pick(&|p| far(p.point, first), &taken));
    let second = points[taken[1]].point;
    taken.extend(pick(
        &|p| {
            let c = (p.point - first).cross(second - first);
            far(c, P3::ZERO)
        },
        &taken,
    ));
    let third = points[taken[2]].point;
    taken.extend(pick(
        &|p| far(p.point, first).min(far(p.point, second)).min(far(p.point, third)),
        &taken,
    ));
    taken.sort();
    taken.into_iter().map(|i| points[i]).collect()
}

/// A deterministic perpendicular, including the degenerate sphere case.
pub fn perpendicular(v: P3) -> P3 {
    if v == P3::ZERO {
        return P3::Y;
    }
    let axis = (0..3).min_by_key(|&i| v.get(i).abs()).unwrap();
    v.cross([P3::X, P3::Y, P3::Z][axis]).normalize()
}

fn clamp_box(p: P3, half: P3) -> P3 {
    P3::new(p.x.clamp(-half.x, half.x), p.y.clamp(-half.y, half.y), p.z.clamp(-half.z, half.z))
}

fn round_box(s: P3, e: P3, radius: P, centre: P3, axes: Basis, half: P3) -> Touch {
    let start = axes.unapply(s - centre);
    let end = axes.unapply(e - centre);
    let delta = end - start;
    let length = delta.length();
    if length == 0 {
        return point_box(s, radius, centre, axes, half);
    }
    let dir = delta.normalize();
    // Squared distance to a convex box has a monotone derivative along a
    // line. Bisect it at full positional precision, rather than stopping
    // alternating projections before a long, shallow segment converges.
    let (mut lo, mut hi) = (0, length);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        let p = start + dir * mid;
        if dir.dot(p - clamp_box(p, half)) < 0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let p = [start, end, start + dir * lo, start + dir * hi]
        .into_iter()
        .min_by_key(|p| (*p - clamp_box(*p, half)).length())
        .unwrap();
    let distance = (p - clamp_box(p, half)).length();
    if distance > 1 {
        return Touch {
            normal: axes.apply(clamp_box(p, half) - p).normalize(),
            depth: radius - distance,
        };
    }
    // The centre line crosses the box. Move the entire capsule out, not
    // just one sample of its line. Box faces and line/edge cross products
    // are the separating axes of a segment and a box.
    let mut best = Touch { normal: P3::Y, depth: P::MAX };
    for normal in
        [P3::X, P3::Y, P3::Z].into_iter().chain([P3::X, P3::Y, P3::Z].map(|a| dir.cross(a)))
    {
        if normal.length() <= TINY {
            continue;
        }
        let normal = normal.normalize();
        let reach = half.dot(normal.abs());
        let a = start.dot(normal);
        let b = end.dot(normal);
        let positive = a.max(b) + radius + reach;
        let negative = reach - a.min(b) + radius;
        let candidate = if positive <= negative {
            Touch { normal, depth: positive }
        } else {
            Touch { normal: -normal, depth: negative }
        };
        if candidate.depth < best.depth {
            best = candidate;
        }
    }
    Touch { normal: axes.apply(best.normal).normalize(), depth: best.depth }
}

/// Separating axes between two oriented boxes: the axis they overlap least
/// along.
fn box_box(ca: P3, aa: Basis, ha: P3, cb: P3, ab: Basis, hb: P3) -> Touch {
    let d = cb - ca;
    let reach = |axes: Basis, half: P3, l: P3| {
        (0..3).map(|i| mul(axes.0[i].dot(l).abs(), half.get(i))).sum::<P>()
    };
    let mut best: Option<Touch> = None;
    let mut consider =
        |l: P3, bias: P| {
            let dist = d.dot(l);
            let overlap = reach(aa, ha, l) + reach(ab, hb, l) - dist.abs();
            if best.is_none_or(|b| {
                if overlap < 0 { overlap < b.depth } else { overlap + bias < b.depth }
            }) {
                let normal = if dist < 0 { -l } else { l };
                best = Some(Touch { normal, depth: overlap });
            }
        };
    for l in aa.0.into_iter().chain(ab.0) {
        consider(l, 0);
    }
    for x in aa.0 {
        for y in ab.0 {
            let c = x.cross(y);
            if c.length() > TINY {
                consider(c.normalize(), EDGE_BIAS);
            }
        }
    }
    best.expect("face axes are always considered")
}

/// Where a ray from `origin` along `dir` (a unit vector) first enters
/// `shape`, within `max`: how far along, and the surface's outward normal
/// there. A ray that starts inside the shape doesn't hit it.
pub fn raycast(shape: &Shape3D, origin: P3, dir: P3, max: P) -> Option<(P, P3)> {
    match *shape {
        Shape3D::Box { centre, axes, half } => {
            let o = axes.unapply(origin - centre);
            let d = axes.unapply(dir);
            let inside = (0..3).all(|i| o.get(i).abs() <= half.get(i));
            if inside {
                return None;
            }
            let (mut near, mut far, mut axis) = (P::MIN, P::MAX, None);
            for i in 0..3 {
                let (oi, di, hi) = (o.get(i), d.get(i), half.get(i));
                if di == 0 {
                    if oi.abs() > hi {
                        return None;
                    }
                    continue;
                }
                let (mut t1, mut t2) = (div(-hi - oi, di), div(hi - oi, di));
                if t1 > t2 {
                    std::mem::swap(&mut t1, &mut t2);
                }
                if t1 > near {
                    near = t1;
                    axis = Some(i);
                }
                far = far.min(t2);
                if near > far {
                    return None;
                }
            }
            let i = axis?;
            if near < 0 || near > max {
                return None;
            }
            let side = if d.get(i) > 0 { -ONE } else { ONE };
            Some((near, axes.0[i] * side))
        }
        Shape3D::Round { a, b, radius } => {
            if max < 0 || dir == P3::ZERO {
                return None;
            }
            // Find the closest approach to the capsule's centre line, then
            // bisect the entry. Distance to a convex segment is unimodal.
            // Unlike sphere tracing with an epsilon this cannot turn a
            // grazing near-miss into a hit or stop short of a tangency.
            let at = |t: P| origin + dir * t;
            let offset = |p: P3| p - closest_on_segment(a, b, p);
            let squared = |v: P3| {
                let [x, y, z] = [v.x, v.y, v.z].map(|v| v as i128);
                x * x + y * y + z * z
            };
            let inside = |t| squared(offset(at(t))) <= radius as i128 * radius as i128;
            if inside(0) {
                return None;
            }
            let (mut lo, mut hi) = (0, max);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if dir.dot(offset(at(mid))) < 0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let closest = [lo, hi].into_iter().min_by_key(|&t| squared(offset(at(t))))?;
            if !inside(closest) {
                return None;
            }
            let (mut lo, mut hi) = (0, closest);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if inside(mid) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            Some((hi, offset(at(hi)).normalize()))
        }
    }
}

/// A terrain's surface: heights on a square grid of points, solid below.
/// Each cell is cut into two triangles along its diagonal from point
/// `(i, j)` to `(i + 1, j + 1)`, which is how a terrain mesh must be drawn
/// to look like what collides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Heightfield {
    /// Point `(0, 0)` at height zero: the corner with the smallest x and z.
    pub origin: P3,
    /// One cell's width (along x) and depth (along z), both positive.
    pub cell: (P, P),
    /// Cells along each side; there are `cells + 1` points along each.
    pub cells: usize,
    /// Each point's height above `origin.y`, a row of x at a time: point
    /// `(i, j)` (i along x, j along z) is at `j * (cells + 1) + i`.
    pub heights: Vec<P>,
    /// The lowest and highest of `heights`. Kept, as every ray and moving
    /// body asks for the bounds each tick.
    range: (P, P),
}

impl Heightfield {
    /// `heights` is `(cells + 1) * (cells + 1)` long.
    pub fn new(origin: P3, cell: (P, P), cells: usize, heights: Vec<P>) -> Heightfield {
        let lo = heights.iter().copied().min().unwrap_or(0);
        let hi = heights.iter().copied().max().unwrap_or(0);
        Heightfield { origin, cell, cells, heights, range: (lo, hi) }
    }
}

/// One of a heightfield's triangles: its corners, wound so the normal
/// faces up.
type Triangle = [P3; 3];

impl Heightfield {
    fn height(&self, i: usize, j: usize) -> P {
        self.heights.get(j * (self.cells + 1) + i).copied().unwrap_or(0)
    }

    /// Point `(i, j)` in the world.
    fn point(&self, i: usize, j: usize) -> P3 {
        P3::new(
            self.origin.x + self.cell.0 * i as P,
            self.origin.y + self.height(i, j),
            self.origin.z + self.cell.1 * j as P,
        )
    }

    fn usable(&self) -> bool {
        self.cells > 0
            && self.cell.0 > 0
            && self.cell.1 > 0
            && self.heights.len() >= (self.cells + 1) * (self.cells + 1)
    }

    pub fn aabb(&self) -> Aabb3 {
        let (lo, hi) = self.range;
        let n = self.cells as P;
        Aabb3 {
            min: P3::new(self.origin.x, self.origin.y + lo, self.origin.z),
            max: P3::new(
                self.origin.x + self.cell.0 * n,
                self.origin.y + hi,
                self.origin.z + self.cell.1 * n,
            ),
        }
    }

    /// The cell `(x, z)` is over and how far across it (0 to [`ONE`]) on
    /// each axis, or `None` outside the grid.
    fn locate(&self, x: P, z: P) -> Option<(usize, usize, P, P)> {
        if !self.usable() {
            return None;
        }
        let n = self.cells as P;
        let along = |v: P, o: P, cell: P| -> Option<(usize, P)> {
            let f = div(v - o, cell);
            if f < 0 || f > n * ONE {
                return None;
            }
            let i = (f >> P_BITS).min(n - 1);
            Some((i as usize, f - i * ONE))
        };
        let (i, fx) = along(x, self.origin.x, self.cell.0)?;
        let (j, fz) = along(z, self.origin.z, self.cell.1)?;
        Some((i, j, fx, fz))
    }

    /// The two triangles of cell `(i, j)`: the one on the `+x` side of its
    /// diagonal first.
    fn triangles(&self, i: usize, j: usize) -> [Triangle; 2] {
        let (p00, p10) = (self.point(i, j), self.point(i + 1, j));
        let (p01, p11) = (self.point(i, j + 1), self.point(i + 1, j + 1));
        [[p00, p11, p10], [p00, p01, p11]]
    }

    /// The surface's height (in the world) and upward normal (length one)
    /// over `(x, z)`, or `None` off the grid.
    pub fn surface(&self, x: P, z: P) -> Option<(P, P3)> {
        let (i, j, fx, fz) = self.locate(x, z)?;
        let (h00, h10) = (self.height(i, j), self.height(i + 1, j));
        let (h01, h11) = (self.height(i, j + 1), self.height(i + 1, j + 1));
        // How much it rises across one cell along x and along z.
        let (h, dx, dz) = if fx >= fz {
            (h00 + mul(fx, h10 - h00) + mul(fz, h11 - h10), h10 - h00, h11 - h10)
        } else {
            (h00 + mul(fz, h01 - h00) + mul(fx, h11 - h01), h11 - h01, h01 - h00)
        };
        let (cx, cz) = self.cell;
        let normal = P3::new(-mul(dx, cz), mul(cx, cz), -mul(dz, cx)).normalize();
        Some((self.origin.y + h, normal))
    }

    /// How a ball of `radius` round `c` meets the surface, or `None` if
    /// it's farther than `margin` above it. A centre below the surface is
    /// pushed out along the normal of the triangle under it; one above,
    /// away from the nearest point of the triangles near it.
    fn ball(&self, c: P3, radius: P, margin: P) -> Option<Touch> {
        if let Some((h, n)) = self.surface(c.x, c.z)
            && c.y <= h
        {
            return Some(Touch { normal: n, depth: radius + mul(h - c.y, n.y) });
        }
        let reach = radius + margin;
        let last = self.cells as P - 1;
        let span = |v: P, o: P, cell: P| {
            let lo = div(v - reach - o, cell) >> P_BITS;
            let hi = div(v + reach - o, cell) >> P_BITS;
            (lo.max(0), hi.min(last))
        };
        let (i0, i1) = span(c.x, self.origin.x, self.cell.0);
        let (j0, j1) = span(c.z, self.origin.z, self.cell.1);
        let mut best: Option<(P, P3)> = None;
        for j in j0..=j1 {
            for i in i0..=i1 {
                for t in self.triangles(i as usize, j as usize) {
                    let q = closest_on_triangle(c, t);
                    let d = c - q;
                    let dist = d.length();
                    if dist > reach || best.is_some_and(|(b, _)| dist >= b) {
                        continue;
                    }
                    let normal = if dist == 0 {
                        (t[1] - t[0]).cross(t[2] - t[0]).normalize()
                    } else {
                        d.normalize()
                    };
                    best = Some((dist, normal));
                }
            }
        }
        best.map(|(dist, normal)| Touch { normal, depth: radius - dist })
    }

    /// How `shape` meets the surface: push it along `normal` (away from
    /// the ground) by `depth`; a negative depth is the gap left. `None` if
    /// it's farther away than `margin`.
    ///
    /// A ball or capsule is exact for a ball, and for a capsule tests balls
    /// along its centre line. A box tests 26 points of its own (its
    /// corners, the middles of its edges and of its faces), so a sharp peak
    /// poking into the middle of a big box between them isn't felt.
    pub fn touch(&self, shape: &Shape3D, margin: P) -> Option<Touch> {
        if !self.usable() || !self.aabb().grown(margin).overlaps(&shape.aabb()) {
            return None;
        }
        let deeper = |best: Option<Touch>, t: Option<Touch>| match (best, t) {
            (Some(b), Some(t)) if t.depth > b.depth => Some(t),
            (None, t) => t,
            (b, _) => b,
        };
        let mut best = None;
        match *shape {
            Shape3D::Round { a, b, radius } => {
                let along = b - a;
                // Balls no more than a radius apart along the centre line.
                let gaps = (along.length() / radius.max(ONE / 16)).clamp(0, 15) + 1;
                for k in 0..=gaps {
                    let at =
                        a + P3::new(along.x * k / gaps, along.y * k / gaps, along.z * k / gaps);
                    best = deeper(best, self.ball(at, radius, margin));
                }
            }
            Shape3D::Box { centre, axes, half } => {
                for sx in -1..=1 {
                    for sy in -1..=1 {
                        for sz in -1..=1 {
                            if (sx, sy, sz) == (0, 0, 0) {
                                continue;
                            }
                            let local = P3::new(half.x * sx, half.y * sy, half.z * sz);
                            best = deeper(best, self.ball(centre + axes.apply(local), 0, margin));
                        }
                    }
                }
            }
        }
        best.filter(|t| t.depth >= -margin)
    }

    /// Where `shape` meets the surface, as up to four points (normals push
    /// the shape away from the ground), for a body that turns: a box's
    /// corners and the middles of its edges and faces, or the balls along
    /// a round shape's centre line, that are within `margin` of it.
    pub fn contacts(&self, shape: &Shape3D, margin: P) -> Vec<ContactPoint> {
        if !self.usable() || !self.aabb().grown(margin).overlaps(&shape.aabb()) {
            return Vec::new();
        }
        let mut out = Vec::new();
        match *shape {
            Shape3D::Round { a, b, radius } => {
                let along = b - a;
                let gaps = if along == P3::ZERO {
                    0
                } else {
                    (along.length() / radius.max(ONE / 16)).clamp(0, 15) + 1
                };
                for k in 0..=gaps {
                    let at = if gaps == 0 {
                        a
                    } else {
                        a + P3::new(along.x * k / gaps, along.y * k / gaps, along.z * k / gaps)
                    };
                    if let Some(t) = self.ball(at, radius, margin)
                        && t.depth >= -margin
                    {
                        let point = at - t.normal * (radius - t.depth / 2);
                        out.push(ContactPoint { point, normal: t.normal, depth: t.depth });
                    }
                }
            }
            Shape3D::Box { centre, axes, half } => {
                for sx in -1..=1 {
                    for sy in -1..=1 {
                        for sz in -1..=1 {
                            if (sx, sy, sz) == (0, 0, 0) {
                                continue;
                            }
                            let local = P3::new(half.x * sx, half.y * sy, half.z * sz);
                            let p = centre + axes.apply(local);
                            if let Some(t) = self.ball(p, 0, margin)
                                && t.depth >= -margin
                            {
                                let point = p + t.normal * (t.depth / 2);
                                out.push(ContactPoint { point, normal: t.normal, depth: t.depth });
                            }
                        }
                    }
                }
            }
        }
        reduce(out)
    }

    /// Where a ray from `origin` along `dir` (a unit vector) first goes
    /// down through the surface within `max`: how far along, and the
    /// surface's normal there. A ray that starts below the surface doesn't
    /// hit it, and the sides under the edges aren't walls.
    ///
    /// The ray is followed half a cell at a time, so a peak thinner than
    /// that between two steps can be missed.
    pub fn raycast(&self, origin: P3, dir: P3, max: P) -> Option<(P, P3)> {
        if !self.usable() || max < 0 || dir == P3::ZERO {
            return None;
        }
        // Where the ray is inside the grid's box.
        let bb = self.aabb().grown(ONE / 64);
        let (mut near, mut far) = (0, max);
        for axis in 0..3 {
            let (o, d) = (origin.get(axis), dir.get(axis));
            let (lo, hi) = (bb.min.get(axis), bb.max.get(axis));
            if d == 0 {
                if o < lo || o > hi {
                    return None;
                }
                continue;
            }
            let (mut t1, mut t2) = (div(lo - o, d), div(hi - o, d));
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            near = near.max(t1);
            far = far.min(t2);
        }
        if near > far {
            return None;
        }
        let below = |t: P| {
            let p = origin + dir * t;
            self.surface(p.x, p.z).is_some_and(|(h, _)| p.y <= h)
        };
        if below(0) {
            return None;
        }
        let across = P3::new(dir.x, 0, dir.z).length();
        let step = if across < ONE / 1024 {
            // Straight up or down: the ground under it doesn't change.
            (far - near).max(1)
        } else {
            div(self.cell.0.min(self.cell.1) / 2, across).max(1)
        };
        let mut t = near;
        while t < far {
            let next = (t + step).min(far);
            if !below(t) && below(next) {
                let (mut lo, mut hi) = (t, next);
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    if below(mid) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                let p = origin + dir * hi;
                let (_, normal) = self.surface(p.x, p.z)?;
                return Some((hi, normal));
            }
            t = next;
        }
        None
    }
}

/// The point of triangle `t` nearest `p` (Ericson's regions).
pub fn closest_on_triangle(p: P3, t: Triangle) -> P3 {
    let [a, b, c] = t;
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap) as i128, ac.dot(ap) as i128);
    if d1 <= 0 && d2 <= 0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp) as i128, ac.dot(bp) as i128);
    if d3 >= 0 && d4 <= d3 {
        return b;
    }
    let ratio = |n: i128, d: i128| if d == 0 { 0 } else { ((n << P_BITS) / d) as P };
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0 && d1 >= 0 && d3 <= 0 {
        return a + ab * ratio(d1, d1 - d3);
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp) as i128, ac.dot(cp) as i128);
    if d6 >= 0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0 && d2 >= 0 && d6 <= 0 {
        return a + ac * ratio(d2, d2 - d6);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0 && d4 - d3 >= 0 && d5 - d6 >= 0 {
        return b + (c - b) * ratio(d4 - d3, (d4 - d3) + (d5 - d6));
    }
    let denom = va + vb + vc;
    a + ab * ratio(vb, denom) + ac * ratio(vc, denom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reign_core::FxVec3;

    fn ball(x: i64, y: i64, z: i64, r: P) -> Shape3D {
        Shape3D::sphere(P3::units(x, y, z), r)
    }

    fn cube(x: i64, y: i64, z: i64, half: i64) -> Shape3D {
        Shape3D::Box {
            centre: P3::units(x, y, z),
            axes: Basis::IDENTITY,
            half: P3::units(half, half, half),
        }
    }

    #[test]
    fn a_heightfields_bounds_are_its_lowest_and_highest_points() {
        let mut heights = vec![ONE; 9];
        (heights[2], heights[7]) = (-3 * ONE, 5 * ONE);
        let f = Heightfield::new(P3::units(10, 1, 0), (ONE, 2 * ONE), 2, heights);
        assert_eq!(f.aabb(), Aabb3 { min: P3::units(10, -2, 0), max: P3::units(12, 6, 4) });
    }

    #[test]
    fn spheres_overlap_along_their_centres() {
        let t = touch(&ball(0, 0, 0, ONE), &ball(1, 0, 0, ONE), 0).unwrap();
        assert_eq!(t, Touch { normal: P3::X, depth: ONE });
        let gap = touch(&ball(0, 0, 0, ONE), &ball(3, 0, 0, ONE), ONE * 2).unwrap();
        assert_eq!(gap.depth, -ONE);
        assert!(touch(&ball(0, 0, 0, ONE), &ball(5, 0, 0, ONE), 0).is_none());
    }

    #[test]
    fn a_sphere_on_a_box_is_pushed_up() {
        let floor = cube(0, -2, 0, 2);
        let resting = Shape3D::sphere(P3::new(ONE, ONE / 2, ONE), ONE * 3 / 4);
        let t = touch(&floor, &resting, 0).unwrap();
        assert_eq!(t.normal, P3::Y);
        assert_eq!(t.depth, ONE / 4);
        // Sunk into it: still out the top.
        let t = touch(&ball(0, -1, 0, ONE / 2), &floor, 0).unwrap();
        assert_eq!(t.normal, -P3::Y);
        assert_eq!(t.depth, ONE + ONE / 2);
    }

    #[test]
    fn boxes_part_along_the_shallowest_axis() {
        let a = cube(0, 0, 0, 1);
        let b = Shape3D::Box {
            centre: P3::new(ONE / 2, 2 * ONE - ONE / 8, 0),
            axes: Basis::IDENTITY,
            half: P3::units(1, 1, 1),
        };
        let t = touch(&a, &b, 0).unwrap();
        assert_eq!(t, Touch { normal: P3::Y, depth: ONE / 8 });
        // A box turned 45 degrees about y, corner first into the other.
        let turned = Shape3D::Box {
            centre: P3::units(2, 0, 0),
            axes: Basis::from_degrees(FxVec3::from_units(0, 45, 0)),
            half: P3::units(1, 1, 1),
        };
        let t = touch(&a, &turned, 0).unwrap();
        assert_eq!(t.normal, P3::X);
        // Its corner reaches sqrt(2) towards the cube.
        let expected = ONE * 1414 / 1000 - ONE;
        assert!((t.depth - expected).abs() < ONE / 500, "{}", t.depth);
    }

    #[test]
    fn capsules_meet_spheres_and_boxes() {
        let capsule =
            Shape3D::Round { a: P3::units(0, 1, 0), b: P3::units(0, 3, 0), radius: ONE / 2 };
        let floor = cube(0, -1, 0, 1);
        let t = touch(&capsule, &floor, ONE).unwrap();
        assert_eq!(t.normal, -P3::Y);
        assert_eq!(t.depth, -ONE / 2);
        let side = touch(&capsule, &ball(1, 2, 0, ONE), 0).unwrap();
        assert_eq!(side, Touch { normal: P3::X, depth: ONE / 2 });
        // Lying across the box's top, sunk in.
        let lying =
            Shape3D::Round { a: P3::units(-3, 0, 0), b: P3::units(3, 0, 0), radius: ONE / 2 };
        let t = touch(&floor, &lying, 0).unwrap();
        assert_eq!(t, Touch { normal: P3::Y, depth: ONE / 2 });
    }

    #[test]
    fn manifolds_hold_a_face_at_its_corners_and_an_edge_along_it() {
        let floor = cube(0, -2, 0, 2);
        // A unit cube sunk 1/16 into the floor's top: its four corners.
        let resting = Shape3D::Box {
            centre: P3::new(ONE, ONE / 2 - ONE / 16, 0),
            axes: Basis::IDENTITY,
            half: P3::new(ONE / 2, ONE / 2, ONE / 2),
        };
        let points = manifold(&floor, &resting, 0);
        assert_eq!(points.len(), 4, "{points:?}");
        for c in &points {
            assert_eq!(c.normal, P3::Y);
            assert_eq!(c.depth, ONE / 16);
            assert_eq!(c.point.y, -ONE / 32, "midway through the overlap");
            assert_eq!((c.point.x - ONE).abs(), ONE / 2);
        }
        // Turned 45 degrees about z, it stands on one edge: two points.
        let edge = Shape3D::Box {
            centre: P3::new(0, ONE * 707 / 1000 - ONE / 32, 0),
            axes: Basis::from_degrees(FxVec3::from_units(0, 0, 45)),
            half: P3::new(ONE / 2, ONE / 2, ONE / 2),
        };
        let points = manifold(&floor, &edge, 0);
        assert_eq!(points.len(), 2, "{points:?}");
        assert!(points.iter().all(|c| c.point.x.abs() < ONE / 100 && c.normal == P3::Y));
        // A ball meets at one point, below its centre.
        let points = manifold(&ball(0, 0, 0, ONE / 2), &floor, 0).into_iter().collect::<Vec<_>>();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].normal, -P3::Y);
        assert_eq!(points[0].point, P3::new(0, -ONE / 4, 0), "midway through the overlap");
        // A capsule lying on it, at its ends and middle.
        let lying =
            Shape3D::Round { a: P3::units(-1, 0, 0), b: P3::units(1, 0, 0), radius: ONE / 2 };
        assert_eq!(manifold(&lying, &floor, ONE).len(), 3);
    }

    #[test]
    fn rays_hit_each_shape() {
        let down = -P3::Y;
        let (t, n) = raycast(&cube(0, 0, 0, 1), P3::units(0, 5, 0), down, 10 * ONE).unwrap();
        assert_eq!((t, n), (4 * ONE, P3::Y));
        let (t, n) = raycast(&ball(0, 0, 0, ONE), P3::units(0, 5, 0), down, 10 * ONE).unwrap();
        assert!((t - 4 * ONE).abs() < ONE / 256, "{t}");
        assert_eq!(n, P3::Y);
        assert!(raycast(&ball(0, 0, 0, ONE), P3::units(0, 5, 0), down, 3 * ONE).is_none());
        assert!(raycast(&ball(3, 0, 0, ONE), P3::units(0, 5, 0), down, 10 * ONE).is_none());
        // From inside: no hit.
        assert!(raycast(&cube(0, 0, 0, 1), P3::ZERO, down, 10 * ONE).is_none());
        let capsule = Shape3D::Round { a: P3::units(0, 0, -2), b: P3::units(0, 0, 2), radius: ONE };
        let (t, n) = raycast(&capsule, P3::units(5, 0, 1), -P3::X, 10 * ONE).unwrap();
        assert!((t - 4 * ONE).abs() < ONE / 256, "{t}");
        assert_eq!(n, P3::X);
    }

    #[test]
    fn capsule_crossing_a_box_separates_the_whole_segment() {
        let box_shape = cube(0, 0, 0, 1);
        let capsule =
            Shape3D::Round { a: P3::units(-3, -3, 0), b: P3::units(3, 3, 0), radius: ONE / 2 };
        let t = touch(&capsule, &box_shape, 0).unwrap();
        let moved = box_shape.moved(t.normal * (t.depth + ONE / 256));
        assert!(touch(&capsule, &moved, 0).is_none_or(|t| t.depth <= 0));
        assert_eq!(t.depth, ONE + ONE / 2);
        assert_eq!(t.normal.z.abs(), ONE);
    }

    #[test]
    fn coincident_capsules_separate_across_their_axes() {
        let capsule =
            Shape3D::Round { a: P3::units(0, -4, 0), b: P3::units(0, 4, 0), radius: ONE / 2 };
        let t = touch(&capsule, &capsule, 0).unwrap();
        assert_eq!(t.normal.y, 0);
        let moved = capsule.moved(t.normal * (t.depth + ONE / 256));
        assert!(touch(&capsule, &moved, 0).is_none_or(|t| t.depth <= 0));
    }

    #[test]
    fn round_rays_distinguish_tangency_from_a_near_miss() {
        for shape in [
            ball(0, 0, 0, ONE),
            Shape3D::Round { a: P3::units(0, 0, -2), b: P3::units(0, 0, 2), radius: ONE },
        ] {
            let origin = P3::new(-5 * ONE, ONE + ONE / 1024, 0);
            assert!(raycast(&shape, origin, P3::X, 10 * ONE).is_none());
            let (distance, normal) = raycast(&shape, P3::units(-5, 1, 0), P3::X, 10 * ONE).unwrap();
            assert_eq!(distance, 5 * ONE);
            assert_eq!(normal, P3::Y);
            assert!(raycast(&shape, P3::units(-5, 1, 0), P3::X, 5 * ONE - 1).is_none());
            assert!(raycast(&shape, P3::units(-5, 1, 0), P3::ZERO, 10 * ONE).is_none());
        }
    }

    #[test]
    fn shallow_capsule_contacts_do_not_depend_on_projection_iteration_count() {
        let wide_box =
            Shape3D::Box { centre: P3::ZERO, axes: Basis::IDENTITY, half: P3::units(100, 1, 1) };
        let capsule = Shape3D::Round {
            a: P3::units(-1000, 2, 0),
            b: P3::units(1000, 4, 0),
            radius: ONE * 195 / 100,
        };
        let t = touch(&capsule, &wide_box, 0).unwrap();
        assert!(t.depth > ONE * 4 / 100 && t.depth < ONE * 6 / 100, "{t:?}");
        assert!(t.normal.y < -ONE * 99 / 100, "{t:?}");
    }
}

#[cfg(test)]
mod heightfield_tests {
    use super::*;

    /// A 4 x 4 grid of 1-unit cells rising one unit per cell along x.
    fn ramp() -> Heightfield {
        let heights = (0..25).map(|k| (k % 5) as P * ONE).collect();
        Heightfield::new(P3::ZERO, (ONE, ONE), 4, heights)
    }

    #[test]
    fn surface_height_and_normal() {
        let f = ramp();
        let (h, n) = f.surface(ONE * 5 / 2, ONE).unwrap();
        assert_eq!(h, ONE * 5 / 2);
        // A 45 degree slope rising along x faces up and back along -x.
        assert!((n.x + ONE * 707 / 1000).abs() < ONE / 100 && n.z == 0, "{n:?}");
        assert!(f.surface(-1, ONE).is_none() && f.surface(ONE * 5, ONE).is_none());
    }

    #[test]
    fn rays_down_hit_the_surface() {
        let f = ramp();
        let (t, n) = f.raycast(P3::units(1, 10, 2), -P3::Y, 20 * ONE).unwrap();
        assert!((t - 9 * ONE).abs() <= 2, "{t}");
        assert!(n.y > 0);
        // Sideways, along x at height 2: hits the slope where it reaches 2.
        let (t, _) = f.raycast(P3::new(0, 2 * ONE, ONE), P3::X, 10 * ONE).unwrap();
        assert!((t - 2 * ONE).abs() <= 2, "{t}");
        // From below, nothing.
        assert!(f.raycast(P3::units(3, 1, 2), P3::Y, 10 * ONE).is_none());
    }

    #[test]
    fn balls_and_boxes_touch() {
        let f = ramp();
        // A ball half a unit across resting on flat ground at height 0
        // would be at 0.5; on the slope it's pushed out along the normal.
        let t = f.touch(&Shape3D::sphere(P3::new(ONE * 2, ONE * 2, ONE * 2), ONE / 2), 0).unwrap();
        assert!(t.depth > 0 && t.normal.y > 0 && t.normal.x < 0, "{t:?}");
        let far = Shape3D::sphere(P3::units(2, 9, 2), ONE / 2);
        assert!(f.touch(&far, 0).is_none());
        let cube = Shape3D::Box {
            centre: P3::new(ONE / 2, ONE / 4, 2 * ONE),
            axes: Basis::IDENTITY,
            half: P3::new(ONE / 4, ONE / 2, ONE / 4),
        };
        let t = f.touch(&cube, 0).unwrap();
        assert!(t.depth > 0 && t.normal.y > 0, "{t:?}");
    }
}

//! A tree of bounding boxes: which of many shapes might meet a box or a ray,
//! without looking at each.
//!
//! It only ever says "maybe": the exact tests in [`crate::shape3d`] decide,
//! so using it changes how long an answer takes and never the answer.

use crate::precise::{ONE, P, P3, div};
use crate::shape3d::Aabb3;

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Aabb3,
    parent: u32,
    /// Its two halves; for a leaf, [`NONE`] and the item.
    children: [u32; 2],
}

/// Boxes by number, in a tree. An item that moves only grows or shrinks the
/// boxes over it, so moving one is quick; after many moves the tree is made
/// again.
#[derive(Clone, Debug, Default)]
pub struct Tree3D {
    nodes: Vec<Node>,
    /// Each item's leaf ([`NONE`] for one that isn't in the tree).
    leaves: Vec<u32>,
    moves: usize,
}

fn union(a: &Aabb3, b: &Aabb3) -> Aabb3 {
    Aabb3 { min: a.min.min(b.min), max: a.max.max(b.max) }
}

impl Tree3D {
    /// A tree of `items`: numbers (each once) and their boxes.
    pub fn new(items: &[(u32, Aabb3)]) -> Self {
        let mut tree = Tree3D::default();
        let size = items.iter().map(|i| i.0 as usize + 1).max().unwrap_or(0);
        tree.leaves = vec![NONE; size];
        if !items.is_empty() {
            tree.nodes.reserve(items.len() * 2);
            tree.split(&mut items.to_vec(), NONE);
        }
        tree
    }

    fn split(&mut self, items: &mut [(u32, Aabb3)], parent: u32) -> u32 {
        let at = self.nodes.len() as u32;
        let bounds = items[1..].iter().fold(items[0].1, |b, i| union(&b, &i.1));
        self.nodes.push(Node { bounds, parent, children: [NONE, items[0].0] });
        if items.len() == 1 {
            self.leaves[items[0].0 as usize] = at;
            return at;
        }
        // In half along whichever way their middles are most spread.
        let middle = |b: &Aabb3, axis| b.min.get(axis) / 2 + b.max.get(axis) / 2;
        let spread = |axis| {
            let all = || items.iter().map(|i| middle(&i.1, axis));
            all().max().unwrap_or(0) - all().min().unwrap_or(0)
        };
        let axis = (0..3).max_by_key(|&a| spread(a)).unwrap_or(0);
        let half = items.len() / 2;
        items.select_nth_unstable_by_key(half, |i| (middle(&i.1, axis), i.0));
        let (low, high) = items.split_at_mut(half);
        let children = [self.split(low, at), self.split(high, at)];
        self.nodes[at as usize].children = children;
        at
    }

    /// Gives `item`, which is in the tree, a new box.
    pub fn update(&mut self, item: u32, bounds: Aabb3) {
        let mut at = self.leaves[item as usize];
        if self.nodes[at as usize].bounds == bounds {
            return;
        }
        self.nodes[at as usize].bounds = bounds;
        self.moves += 1;
        if self.moves > self.leaves.len() * 8 + 64 {
            let items: Vec<(u32, Aabb3)> = self
                .nodes
                .iter()
                .filter(|n| n.children[0] == NONE)
                .map(|n| (n.children[1], n.bounds))
                .collect();
            *self = Tree3D::new(&items);
            return;
        }
        loop {
            at = self.nodes[at as usize].parent;
            if at == NONE {
                return;
            }
            let [a, b] = self.nodes[at as usize].children;
            let both = union(&self.nodes[a as usize].bounds, &self.nodes[b as usize].bounds);
            if self.nodes[at as usize].bounds == both {
                return;
            }
            self.nodes[at as usize].bounds = both;
        }
    }

    /// Adds every item whose box overlaps `bounds` to `out`, in no
    /// particular order.
    pub fn overlapping(&self, bounds: &Aabb3, out: &mut Vec<u32>) {
        let mut stack = Vec::with_capacity(32);
        if !self.nodes.is_empty() {
            stack.push(0);
        }
        while let Some(at) = stack.pop() {
            let node = &self.nodes[at as usize];
            if !node.bounds.overlaps(bounds) {
                continue;
            }
            match node.children {
                [NONE, item] => out.push(item),
                children => stack.extend(children),
            }
        }
    }

    /// Calls `hit` with every item the ray from `origin` along `dir` (a unit
    /// vector) might meet within `max`, roughly nearest first. `hit` returns
    /// how far is still worth looking: `max`, or the nearest hit so far.
    pub fn along(&self, origin: P3, dir: P3, max: P, mut hit: impl FnMut(u32) -> P) {
        let mut limit = max;
        let mut stack = Vec::with_capacity(32);
        let enters = |at: u32| enters(&self.nodes[at as usize].bounds, origin, dir, max);
        if !self.nodes.is_empty() {
            stack.extend(enters(0).map(|t| (t, 0)));
        }
        while let Some((t, at)) = stack.pop() {
            if t > limit {
                continue;
            }
            match self.nodes[at as usize].children {
                [NONE, item] => limit = limit.min(hit(item)),
                [a, b] => {
                    let (a, b) = (enters(a).map(|t| (t, a)), enters(b).map(|t| (t, b)));
                    // The nearer on top.
                    let (first, second) = if a > b { (a, b) } else { (b, a) };
                    stack.extend(first);
                    stack.extend(second);
                }
            }
        }
    }
}

/// Where a ray enters `bounds` (0 from inside), if it does within `max`.
/// The box is taken a little larger, by more than the rounding in the exact
/// tests comes to at its distance.
fn enters(bounds: &Aabb3, origin: P3, dir: P3, max: P) -> Option<P> {
    let away: P = (0..3)
        .map(|i| {
            let o = origin.get(i);
            (bounds.min.get(i) - o).abs().max((bounds.max.get(i) - o).abs())
        })
        .sum();
    let slack = ONE / 16 + away / 4096;
    let (mut near, mut far) = (0, max);
    for i in 0..3 {
        let (o, d) = (origin.get(i), dir.get(i));
        let (lo, hi) = (bounds.min.get(i) - slack, bounds.max.get(i) + slack);
        if d == 0 {
            if o < lo || o > hi {
                return None;
            }
            continue;
        }
        let (a, b) = (div(lo - o, d), div(hi - o, d));
        near = near.max(a.min(b));
        far = far.min(a.max(b));
        if near > far {
            return None;
        }
    }
    Some(near)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::precise::Basis;
    use crate::shape3d::{Shape3D, raycast};

    /// A small deterministic random number generator.
    struct Rng(u64);

    impl Rng {
        fn upto(&mut self, n: i64) -> i64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as i64) % n
        }

        /// Up to `n` units either way.
        fn point(&mut self, n: i64) -> P3 {
            let mut v = || self.upto(2 * n * ONE) - n * ONE;
            P3::new(v(), v(), v())
        }

        fn shape(&mut self, spread: i64) -> Shape3D {
            let at = self.point(spread);
            match self.upto(3) {
                0 => Shape3D::sphere(at, self.upto(3 * ONE)),
                1 => Shape3D::Round { a: at, b: at + self.point(3), radius: self.upto(2 * ONE) },
                _ => {
                    let turn = reign_core::FxVec3::from_units(
                        self.upto(360) as i32,
                        self.upto(360) as i32,
                        self.upto(360) as i32,
                    );
                    let half = self.point(4).abs();
                    Shape3D::Box { centre: at, axes: Basis::from_degrees(turn), half }
                }
            }
        }
    }

    /// Finds what looking at every shape does, for boxes and rays, near and
    /// very far, before and after shapes move.
    #[test]
    fn finds_exactly_what_a_plain_search_does() {
        let mut rng = Rng(7);
        let mut hits = 0;
        for spread in [5, 60, 2000] {
            let mut shapes: Vec<Shape3D> = (0..150).map(|_| rng.shape(spread)).collect();
            let items: Vec<(u32, Aabb3)> =
                shapes.iter().enumerate().map(|(i, s)| (i as u32, s.aabb())).collect();
            let mut tree = Tree3D::new(&items);
            for round in 0..400 {
                let area = rng.shape(spread).aabb().grown(rng.upto(spread * ONE / 4));
                let mut found = Vec::new();
                tree.overlapping(&area, &mut found);
                found.sort();
                let plain: Vec<u32> =
                    (0..150).filter(|&i| shapes[i as usize].aabb().overlaps(&area)).collect();
                assert_eq!(found, plain, "round {round}");

                let from = rng.point(spread * 2);
                // Half of them at a shape, so there's something to hit.
                let to = match shapes[rng.upto(150) as usize] {
                    Shape3D::Round { a, .. } => a,
                    Shape3D::Box { centre, .. } => centre,
                };
                let aim = if round % 2 == 0 { to - from } else { rng.point(spread) };
                let dir = aim.normalize();
                let max = rng.upto(spread * 6 * ONE) + 1;
                let cast =
                    |i: u32| raycast(&shapes[i as usize], from, dir, max).map(|(t, n)| (t, i, n));
                let mut best: Option<(P, u32, P3)> = None;
                tree.along(from, dir, max, |i| {
                    if let Some(h) = cast(i)
                        && best.is_none_or(|b| (h.0, h.1) < (b.0, b.1))
                    {
                        best = Some(h);
                    }
                    best.map_or(max, |b| b.0)
                });
                assert_eq!(best, (0..150).filter_map(cast).min_by_key(|h| (h.0, h.1)));
                hits += usize::from(best.is_some());

                let moved = rng.upto(150) as usize;
                shapes[moved] = rng.shape(spread);
                for _ in 0..4 {
                    tree.update(moved as u32, shapes[moved].aabb());
                }
            }
        }
        assert!(hits > 300, "{hits} rays hit something");
    }

    #[test]
    fn an_empty_tree_finds_nothing() {
        let tree = Tree3D::new(&[]);
        let mut found = Vec::new();
        tree.overlapping(&Shape3D::sphere(P3::ZERO, ONE).aabb(), &mut found);
        tree.along(P3::ZERO, P3::X, ONE, |_| panic!("nothing to hit"));
        assert!(found.is_empty());
    }
}

//! Walkable triangles with the agent margin of the course's own navmesh.
//!
//! Recast (which built the game's tiles) erodes the walkable area by the agent radius: nothing walkable lies closer
//! than `radius` to a wall, a drop or an obstacle. `navgen::build_tile` takes triangles as they are, so a tile built
//! straight from the ground collision has about a fifth more open ground than the original. This module trims the
//! ground triangles first:
//!
//! - walls are the outline of the walkable ground (drops and the mesh border), the steep collision triangles that stand
//!   on it (cliffs, walls), and the slice of every rock between a step below the ground and the agent height above it;
//! - ground edges that may cross the margin line are split (conforming midpoint splits, so neighbours still share
//!   edges), two passes;
//! - a ground triangle whose middle lies within `radius` of a wall, or under a rock (the rock surface in that band, or
//!   the ground inside a rock body), is dropped. Walkable rock tops are kept, eroded from their own edge.

use crate::terrain::Shape;
use glam::{Vec2, Vec3};
use std::collections::HashMap;

/// Agent settings from the tile header plus the cell size.
#[derive(Clone, Copy, Debug)]
pub struct Agent {
    pub height: f32,
    pub radius: f32,
    pub climb: f32,
    pub cell: f32,
    pub max_slope: f32,
}

impl Agent {
    /// The agent of a course tile (its header) with the generator's slope limit.
    pub fn of(p: &crate::navgen::TileParams) -> Agent {
        Agent { height: p.walkable.0, radius: p.walkable.1, climb: p.walkable.2, cell: 1.0 / p.quant.max(1e-3), max_slope: p.max_slope }
    }
}

/// What the trim did, for reports.
#[derive(Clone, Debug, Default)]
pub struct Trim {
    pub walls: usize,
    pub rocks: usize,
    pub split_passes: usize,
    pub tris_in: usize,
    pub tris_out: usize,
    pub dropped_margin: usize,
    pub dropped_rock: usize,
}

fn flat(v: Vec3) -> Vec2 {
    Vec2::new(v.x, v.z)
}

fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-12)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Segments in the ground plane, bucketed by a square grid.
struct Segs {
    cell: f32,
    map: HashMap<(i32, i32), Vec<u32>>,
    segs: Vec<(Vec2, Vec2)>,
}

impl Segs {
    fn new(segs: Vec<(Vec2, Vec2)>, cell: f32) -> Segs {
        let mut map: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, (a, b)) in segs.iter().enumerate() {
            let (lo, hi) = (a.min(*b), a.max(*b));
            for gz in (lo.y / cell).floor() as i32..=(hi.y / cell).floor() as i32 {
                for gx in (lo.x / cell).floor() as i32..=(hi.x / cell).floor() as i32 {
                    map.entry((gx, gz)).or_default().push(i as u32);
                }
            }
        }
        Segs { cell, map, segs }
    }
    /// Distance to the nearest segment, if one is closer than `r`.
    fn near(&self, p: Vec2, r: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        let (x0, x1) = (((p.x - r) / self.cell).floor() as i32, ((p.x + r) / self.cell).floor() as i32);
        let (z0, z1) = (((p.y - r) / self.cell).floor() as i32, ((p.y + r) / self.cell).floor() as i32);
        for gz in z0..=z1 {
            for gx in x0..=x1 {
                for &i in self.map.get(&(gx, gz)).map(Vec::as_slice).unwrap_or(&[]) {
                    let (a, b) = self.segs[i as usize];
                    let d = seg_dist(p, a, b);
                    if d < r && best.is_none_or(|x| d < x) {
                        best = Some(d);
                    }
                }
            }
        }
        best
    }
}

/// Triangles bucketed by a square grid in the ground plane, for "what lies above or below this point" queries.
struct Feet {
    cell: f32,
    map: HashMap<(i32, i32), Vec<u32>>,
    tris: Vec<[Vec3; 3]>,
}

impl Feet {
    fn new(tris: Vec<[Vec3; 3]>, cell: f32) -> Feet {
        let mut map: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, t) in tris.iter().enumerate() {
            let (lo, hi) = (flat(t[0]).min(flat(t[1])).min(flat(t[2])), flat(t[0]).max(flat(t[1])).max(flat(t[2])));
            for gz in (lo.y / cell).floor() as i32..=(hi.y / cell).floor() as i32 {
                for gx in (lo.x / cell).floor() as i32..=(hi.x / cell).floor() as i32 {
                    map.entry((gx, gz)).or_default().push(i as u32);
                }
            }
        }
        Feet { cell, map, tris }
    }
    /// Heights of the triangles over or under `p`.
    fn ys(&self, p: Vec2) -> Vec<f32> {
        let k = ((p.x / self.cell).floor() as i32, (p.y / self.cell).floor() as i32);
        let Some(v) = self.map.get(&k) else { return vec![] };
        v.iter().filter_map(|&i| {
            let t = self.tris[i as usize];
            crate::terrain::tri_height(t[0], t[1], t[2], p.x, p.y)
        }).collect()
    }
    /// True when a rock blocks standing at `p`: its surface passes through the band `lo..hi` (from a step below the
    /// ground to the agent's height above it), or the point is inside the rock (surface both below and above the band).
    fn blocks(&self, p: Vec2, lo: f32, hi: f32) -> bool {
        let ys = self.ys(p);
        ys.iter().any(|y| (lo..=hi).contains(y)) || (ys.iter().any(|y| *y < lo) && ys.iter().any(|y| *y > hi))
    }
}

/// The part of triangle `t` between heights `lo` and `hi` (Sutherland-Hodgman against the two planes).
fn clip_band(t: &[Vec3; 3], lo: f32, hi: f32) -> Vec<Vec3> {
    let mut poly: Vec<Vec3> = t.to_vec();
    for (h, keep_above) in [(lo, true), (hi, false)] {
        let inside = |v: Vec3| if keep_above { v.y >= h } else { v.y <= h };
        let mut out = vec![];
        for k in 0..poly.len() {
            let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
            if inside(a) {
                out.push(a);
            }
            if inside(a) != inside(b) {
                out.push(a + (b - a) * ((h - a.y) / (b.y - a.y)));
            }
        }
        poly = out;
        if poly.is_empty() {
            break;
        }
    }
    poly
}

fn key(v: Vec3) -> (i64, i64, i64) {
    ((v.x * 1000.0).round() as i64, (v.y * 1000.0).round() as i64, (v.z * 1000.0).round() as i64)
}

fn walkable(t: &[Vec3; 3], cos_max: f32) -> bool {
    let n = (t[1] - t[0]).cross(t[2] - t[0]);
    let l = n.length();
    l > 1e-6 && n.y.abs() / l >= cos_max
}

/// Edges used by exactly one triangle, in the ground plane.
fn outline(tris: &[[Vec3; 3]]) -> Vec<(Vec2, Vec2)> {
    let mut count: HashMap<((i64, i64, i64), (i64, i64, i64)), (usize, Vec3, Vec3)> = HashMap::new();
    for t in tris {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            let (ka, kb) = (key(a), key(b));
            let e = count.entry(if ka < kb { (ka, kb) } else { (kb, ka) }).or_insert((0, a, b));
            e.0 += 1;
        }
    }
    count.into_values().filter(|e| e.0 == 1).map(|e| (flat(e.1), flat(e.2))).collect()
}

/// One conforming refinement pass: every edge `split` accepts is cut at its middle, and each triangle is re-cut by
/// how many of its edges were cut (1 -> 2, 2 -> 3, 3 -> 4 triangles), so neighbours keep sharing edges.
fn refine(tris: &[[Vec3; 3]], split: &dyn Fn(Vec3, Vec3) -> bool) -> (Vec<[Vec3; 3]>, usize) {
    let mut cut: HashMap<((i64, i64, i64), (i64, i64, i64)), Option<Vec3>> = HashMap::new();
    let ek = |a: Vec3, b: Vec3| {
        let (ka, kb) = (key(a), key(b));
        if ka < kb { (ka, kb) } else { (kb, ka) }
    };
    for t in tris {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            cut.entry(ek(a, b)).or_insert_with(|| split(a, b).then(|| (a + b) * 0.5));
        }
    }
    let mut out = Vec::with_capacity(tris.len());
    let mut n = 0;
    for t in tris {
        let m: [Option<Vec3>; 3] = [0, 1, 2].map(|k| cut[&ek(t[k], t[(k + 1) % 3])]);
        match m.iter().filter(|x| x.is_some()).count() {
            0 => out.push(*t),
            3 => {
                let (a, b, c) = (m[0].unwrap(), m[1].unwrap(), m[2].unwrap());
                out.extend([[t[0], a, c], [a, t[1], b], [c, b, t[2]], [a, b, c]]);
                n += 1;
            }
            _ => {
                // rotate so edge 0 (t0-t1) is cut; with two cuts, edge 1 or 2 is the other one
                let r = (0..3).find(|&k| m[k].is_some() && (m[(k + 2) % 3].is_none() || m[(k + 1) % 3].is_some())).unwrap_or(0);
                let p = [t[r], t[(r + 1) % 3], t[(r + 2) % 3]];
                let q = [m[r], m[(r + 1) % 3], m[(r + 2) % 3]];
                match (q[1], q[2]) {
                    (None, None) => out.extend([[p[0], q[0].unwrap(), p[2]], [q[0].unwrap(), p[1], p[2]]]),
                    (Some(b), None) => out.extend([[p[0], q[0].unwrap(), p[2]], [q[0].unwrap(), p[1], b], [q[0].unwrap(), b, p[2]]]),
                    (None, Some(c)) => out.extend([[p[0], q[0].unwrap(), c], [q[0].unwrap(), p[1], p[2]], [c, q[0].unwrap(), p[2]]]),
                    (Some(_), Some(_)) => out.push(*t),
                }
                n += 1;
            }
        }
    }
    (out, n)
}

/// The walkable ground of a collision file (model space) trimmed by the agent margin, ready for `build_tile`.
/// Rock shapes still standing (solid, not collapsed) are walls; collapsed ones are ignored.
pub fn trim(shapes: &[Shape], a: &Agent) -> (Vec<[Vec3; 3]>, Trim) {
    let cos_max = a.max_slope.to_radians().cos();
    let world = |s: &Shape| -> Vec<[Vec3; 3]> {
        let xf = s.xf();
        s.tris
            .iter()
            .filter_map(|t| {
                let p = t.map(|i| s.verts.get(i as usize).map(|v| xf.transform_point3(*v)));
                Some([p[0]?, p[1]?, p[2]?])
            })
            .collect()
    };
    let solid = |s: &Shape| s.verts.len() >= 3 && s.verts.iter().any(|v| v.distance(s.verts[0]) > 1e-4);
    let ground_all: Vec<[Vec3; 3]> = shapes.iter().filter(|s| s.identity()).flat_map(|s| world(s)).collect();
    let mut ground: Vec<[Vec3; 3]> = ground_all.iter().copied().filter(|t| walkable(t, cos_max)).collect();
    let heights = crate::remake::Heights::new(ground.clone());
    let mut st = Trim { tris_in: ground.len(), ..Default::default() };
    // walls: the ground's outline, steep ground pieces standing on walkable ground, rock outlines near the ground
    let mut walls = outline(&ground);
    let stands = |v: Vec3| heights.at(v.x, v.z).is_some_and(|g| v.y < g + a.height && v.y > g - a.climb);
    // (degenerate slivers have no slope and are no wall)
    let flat_area = |t: &[Vec3; 3]| (t[1] - t[0]).cross(t[2] - t[0]).length() > 1e-4;
    for t in ground_all.iter().filter(|t| flat_area(t) && !walkable(t, cos_max)) {
        if t.iter().any(|v| stands(*v)) && t.iter().any(|v| heights.at(v.x, v.z).is_some_and(|g| v.y > g + a.climb)) {
            for k in 0..3 {
                walls.push((flat(t[k]), flat(t[(k + 1) % 3])));
            }
        }
    }
    // walkable rock tops (well above the ground under them) stay walkable, eroded from their own edge
    let mut tops: Vec<[Vec3; 3]> = vec![];
    for s in shapes.iter().filter(|s| !s.identity() && solid(s)) {
        for t in world(s).into_iter().filter(|t| walkable(t, cos_max)) {
            let c = (t[0] + t[1] + t[2]) / 3.0;
            if heights.at(c.x, c.z).is_none_or(|g| c.y > g + a.climb) {
                tops.push(t);
            }
        }
    }
    walls.extend(outline(&tops));
    st.tris_in += tops.len();
    ground.extend(tops);
    // rocks: where a rock's surface passes through the band from a step below the ground to the agent's height above
    // it, that slice of each triangle is a wall (its edges in the ground plane), and ground under the rock (its surface
    // in the band, or the ground inside the rock body) is dropped. Rocks buried in the ground or floating over it count
    // only by the part in that band, so a rock group's gaps and the ground under a high overhang stay open.
    let mut feet: Vec<[Vec3; 3]> = vec![];
    for s in shapes.iter().filter(|s| !s.identity() && solid(s)) {
        st.rocks += 1;
        for t in world(s) {
            let c = (t[0] + t[1] + t[2]) / 3.0;
            if let Some(g) = heights.at(c.x, c.z) {
                let band = clip_band(&t, g - a.climb, g + a.height);
                if band.len() >= 2 {
                    for k in 0..band.len() {
                        let (p, q) = (flat(band[k]), flat(band[(k + 1) % band.len()]));
                        if p.distance(q) > 1e-4 {
                            walls.push((p, q));
                        }
                    }
                }
            }
            feet.push(t);
        }
    }
    st.walls = walls.len();
    let segs = Segs::new(walls, 2.0);
    // refine along the margin line: edges longer than two cells that may cross it
    let max_edge = 2.0 * a.cell;
    // two passes: within 3% of the original open ground on Florio leg 1 at about 5,400 polygons (four: 2.6% at 9,700)
    for _ in 0..2 {
        let (next, n) = refine(&ground, &|p, q| {
            let l = flat(p).distance(flat(q));
            // only edges that may cross the margin line (its middle within half its length of `radius` from a wall)
            l > max_edge && segs.near(flat((p + q) * 0.5), a.radius + l * 0.5).is_some_and(|d| d > a.radius - l * 0.5)
        });
        ground = next;
        if n == 0 {
            break;
        }
        st.split_passes += 1;
    }
    let feet = Feet::new(feet, 2.0);
    // a ground-level triangle under a rock
    let rock_hit = |t: &[Vec3; 3]| {
        let c = (t[0] + t[1] + t[2]) / 3.0;
        heights.at(c.x, c.z).is_some_and(|g| c.y <= g + a.climb && feet.blocks(flat(c), g - a.climb, g + a.height))
    };
    let mut out = Vec::with_capacity(ground.len());
    for t in ground {
        let c = flat((t[0] + t[1] + t[2]) / 3.0);
        if segs.near(c, a.radius).is_some() {
            st.dropped_margin += 1;
        } else if rock_hit(&t) {
            st.dropped_rock += 1;
        } else {
            out.push(t);
        }
    }
    st.tris_out = out.len();
    (out, st)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refine_keeps_neighbours_sharing_edges_and_area() {
        let t = vec![[Vec3::ZERO, Vec3::new(4.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 4.0)], [Vec3::new(4.0, 0.0, 0.0), Vec3::new(4.0, 0.0, 4.0), Vec3::new(0.0, 0.0, 4.0)]];
        let area = |ts: &[[Vec3; 3]]| ts.iter().map(|t| (t[1] - t[0]).cross(t[2] - t[0]).length() * 0.5).sum::<f32>();
        // cut only edges touching x = 0
        let (r, n) = refine(&t, &|p, q| p.x == 0.0 || q.x == 0.0);
        assert_eq!(n, 2);
        assert!((area(&r) - 16.0).abs() < 1e-4);
        // no T-junctions: the outline is still the square's 4 sides, split where cut
        let o = outline(&r);
        let len: f32 = o.iter().map(|(a, b)| a.distance(*b)).sum();
        assert!((len - 16.0).abs() < 1e-4, "outline {len}");
    }

    #[test]
    fn rock_blocks_only_where_it_meets_the_ground_band() {
        let tri = |y: f32, x0: f32| [Vec3::new(x0, y, 0.0), Vec3::new(x0 + 2.0, y, 0.0), Vec3::new(x0, y, 2.0)];
        // a low slab at x 0..2, a floating slab (3 over the ground) at x 5..7, a buried body (bottom -3, top 5) at x 10..12
        let f = Feet::new(vec![tri(0.4, 0.0), tri(3.0, 5.0), tri(-3.0, 10.0), tri(5.0, 10.0)], 2.0);
        let (lo, hi) = (-0.5, 2.0);
        assert!(f.blocks(Vec2::new(0.5, 0.5), lo, hi), "slab on the ground");
        assert!(!f.blocks(Vec2::new(5.5, 0.5), lo, hi), "ground under a high overhang stays open");
        assert!(f.blocks(Vec2::new(10.5, 0.5), lo, hi), "inside a buried rock");
        assert!(!f.blocks(Vec2::new(3.5, 0.5), lo, hi), "between rocks");
        // the band slice of a tall side triangle is its stretch from y -0.5 to 2
        let s = clip_band(&[Vec3::new(0.0, -3.0, 0.0), Vec3::new(4.0, -3.0, 0.0), Vec3::new(2.0, 5.0, 0.0)], lo, hi);
        assert_eq!(s.len(), 4);
        assert!(s.iter().all(|v| v.y >= lo - 1e-5 && v.y <= hi + 1e-5));
    }
}

//! Sea fill for a course remake. A course's sea stops at the old coastline: Blushing Beach's sea is one sheet whose
//! west edge follows the old island's shore, with no water under the island. A remake hides that island and keeps the
//! sea, so wherever the new island does not reach the old shore the land's place shows as a dark void (run
//! 0-20261209_080432 frame 12).
//!
//! `measure` rasterizes the kept water and the new ground onto a ground-plane grid that reaches half the scene's size
//! past both. When a cell within `NEAR` of the new ground holds neither, every such open cell is filled: `Fill::tris`
//! covers them (grown by one cell, so the sheet meets the sea) just under the water's median height. Cells the
//! new ground touches are cut exactly to the outline of its triangles, with the island's outer edges pulled in by
//! `OVERLAP` so the sheet ends just under the shore. The sheet never covers new ground, even below its height: an
//! inland hollow (Blushing Beach's sunken path, down to -2 against a sea at 0) would flood. Texture coordinates come from an affine fit of the water's own (u, v) against (x, z), so the fill continues
//! the sea's texture.

use glam::{Mat4, Vec2, Vec3};
use std::path::Path;

/// Open cells closer than this to the new ground (world units) mean the void is in view and the fill is needed.
pub const NEAR: f32 = 40.0;
/// The fill sits this far under the water's median height, so the sea wins where the two overlap.
const BELOW: f32 = 0.05;

/// One water mesh in world space.
pub struct Water {
    pub tris: Vec<[Vec3; 3]>,
    pub uvs: Vec<[Vec2; 3]>,
    /// the material label of the object with the largest ground-plane area
    pub material: String,
}

/// Reads a water model's mesh (world-baked objects under the instance `inst`).
pub fn load_water(modl_path: &Path, inst: Mat4) -> Result<Water, String> {
    use ssbh_data::mesh_data::VectorData;
    use ssbh_data::prelude::*;
    let dir = modl_path.parent().ok_or("no parent dir")?;
    let modl = ModlData::from_file(modl_path).map_err(|e| format!("{}: {e}", modl_path.display()))?;
    let mesh = MeshData::from_file(dir.join(&modl.mesh_file_name)).map_err(|e| format!("{}: {e}", modl.mesh_file_name))?;
    let mut w = Water { tris: vec![], uvs: vec![], material: String::new() };
    let mut best = -1.0f32;
    for o in &mesh.objects {
        let Some(pos) = o.positions.first() else { continue };
        let p: Vec<Vec3> = match &pos.data {
            VectorData::Vector3(v) => v.iter().map(|a| inst.transform_point3(Vec3::new(a.x, a.y, a.z))).collect(),
            VectorData::Vector4(v) => v.iter().map(|a| inst.transform_point3(Vec3::new(a.x, a.y, a.z))).collect(),
            VectorData::Vector2(_) => continue,
        };
        let uv: Vec<Vec2> = match o.texture_coordinates.first().map(|t| &t.data) {
            Some(VectorData::Vector2(v)) => v.iter().map(|a| Vec2::new(a.x, a.y)).collect(),
            _ => vec![Vec2::ZERO; p.len()],
        };
        let mut area = 0.0;
        for t in o.vertex_indices.chunks_exact(3) {
            let [a, b, c] = [t[0] as usize, t[1] as usize, t[2] as usize];
            if a.max(b).max(c) >= p.len() {
                continue;
            }
            let tri = [p[a], p[b], p[c]];
            area += flat_area(&tri);
            w.tris.push(tri);
            w.uvs.push([uv.get(a).copied().unwrap_or_default(), uv.get(b).copied().unwrap_or_default(), uv.get(c).copied().unwrap_or_default()]);
        }
        if area > best {
            if let Some(e) = modl.entries.iter().find(|e| e.mesh_object_name == o.name) {
                best = area;
                w.material = e.material_label.clone();
            }
        }
    }
    Ok(w)
}

/// Ground-plane area of a water mesh.
pub fn area(w: &Water) -> f32 {
    w.tris.iter().map(flat_area).sum()
}

fn flat_area(t: &[Vec3; 3]) -> f32 {
    let (a, b) = (t[1] - t[0], t[2] - t[0]);
    (a.x * b.z - a.z * b.x).abs() * 0.5
}

/// What `measure` found and the fill that closes the gap.
pub struct Fill {
    /// grid cell size in world units
    pub cell: f32,
    /// cells with water, with new ground, and in the gap
    pub water_cells: usize,
    pub ground_cells: usize,
    pub gap_cells: usize,
    /// cells cut to the shore, and new-ground triangles left under the sheet (all corners below it)
    pub shore_cells: usize,
    pub wet_ground: usize,
    /// ground-plane bounds of the gap
    pub lo: Vec2,
    pub hi: Vec2,
    /// the fill's height (median water vertex height)
    pub level: f32,
    pub tris: Vec<[Vec3; 3]>,
    pub uvs: Vec<[Vec2; 3]>,
}

/// Grid cells (column, row) whose centers lie inside the triangle's ground-plane projection.
fn raster(t: &[Vec3; 3], lo: Vec2, cell: f32, nx: usize, nz: usize, mut f: impl FnMut(usize)) {
    let q: [Vec2; 3] = t.map(|p| Vec2::new(p.x, p.z));
    let (a, b) = (q[0].min(q[1]).min(q[2]), q[0].max(q[1]).max(q[2]));
    let c0 = (((a.x - lo.x) / cell - 0.5).ceil().max(0.0)) as usize;
    let r0 = (((a.y - lo.y) / cell - 0.5).ceil().max(0.0)) as usize;
    let c1 = (((b.x - lo.x) / cell - 0.5).floor()).min(nx as f32 - 1.0);
    let r1 = (((b.y - lo.y) / cell - 0.5).floor()).min(nz as f32 - 1.0);
    if c1 < 0.0 || r1 < 0.0 {
        return;
    }
    let edge = |p: Vec2, a: Vec2, b: Vec2| (b - a).perp_dot(p - a);
    let d = edge(q[2], q[0], q[1]);
    if d.abs() < 1e-9 {
        return;
    }
    for r in r0..=r1 as usize {
        for c in c0..=c1 as usize {
            let p = lo + Vec2::new((c as f32 + 0.5) * cell, (r as f32 + 0.5) * cell);
            let (e0, e1, e2) = (edge(p, q[0], q[1]) * d, edge(p, q[1], q[2]) * d, edge(p, q[2], q[0]) * d);
            if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                f(r * nx + c);
            }
        }
    }
}

/// Least-squares affine map (x, z) -> (u, v) over the water's vertices.
fn uv_fit(w: &Water) -> impl Fn(f32, f32) -> Vec2 {
    let mut ata = glam::DMat3::ZERO;
    let (mut atu, mut atv) = (glam::DVec3::ZERO, glam::DVec3::ZERO);
    for (t, uv) in w.tris.iter().zip(&w.uvs) {
        for k in 0..3 {
            let r = glam::DVec3::new(t[k].x as f64, t[k].z as f64, 1.0);
            ata += glam::DMat3::from_cols(r * r.x, r * r.y, r * r.z);
            atu += r * uv[k].x as f64;
            atv += r * uv[k].y as f64;
        }
    }
    let ok = ata.determinant().abs() > 1e-9;
    let inv = if ok { ata.inverse() } else { glam::DMat3::ZERO };
    let (cu, cv) = (inv * atu, inv * atv);
    move |x: f32, z: f32| {
        let r = glam::DVec3::new(x as f64, z as f64, 1.0);
        Vec2::new(r.dot(cu) as f32, r.dot(cv) as f32)
    }
}

/// Measures the gap between the kept water and the new ground. `None` when there is no water.
pub fn measure(waters: &[Water], ground: &[[Vec3; 3]]) -> Option<Fill> {
    // the largest water surface gives the level, the facing and the texture mapping
    let water = waters.iter().filter(|w| !w.tris.is_empty()).max_by(|a, b| area(a).total_cmp(&area(b)))?;
    let all = || waters.iter().flat_map(|w| w.tris.iter());
    let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
    for p in all().chain(ground).flatten() {
        lo = lo.min(Vec2::new(p.x, p.z));
        hi = hi.max(Vec2::new(p.x, p.z));
    }
    // the grid reaches half the scene's size past the water and the new ground on every side, so the fill runs out
    // to the horizon where the old land stood
    let pad = (hi - lo).max_element() * 0.5;
    let (lo, hi) = (lo - Vec2::splat(pad), hi + Vec2::splat(pad));
    let ext = hi - lo;
    let cell = (ext.max_element() / 512.0).clamp(1.0, 16.0);
    let (nx, nz) = ((ext.x / cell) as usize + 1, (ext.y / cell) as usize + 1);
    let mut wet = vec![false; nx * nz];
    let mut ys: Vec<f32> = water.tris.iter().flatten().map(|p| p.y).collect();
    ys.sort_by(f32::total_cmp);
    let level = ys[ys.len() / 2] - BELOW;
    let mut land = vec![false; nx * nz];
    for t in all() {
        raster(t, lo, cell, nx, nz, |i| wet[i] = true);
    }
    for t in ground {
        raster(t, lo, cell, nx, nz, |i| land[i] = true);
    }
    // cells within NEAR of the new ground (repeated 8-neighbour growth)
    let mut near = land.clone();
    for _ in 0..(NEAR / cell).ceil() as usize {
        let prev = near.clone();
        for i in (0..nx * nz).filter(|&i| prev[i]) {
            let (r, c) = (i / nx, i % nx);
            for rr in r.saturating_sub(1)..(r + 2).min(nz) {
                for cc in c.saturating_sub(1)..(c + 2).min(nx) {
                    near[rr * nx + cc] = true;
                }
            }
        }
    }
    let open: Vec<bool> = (0..nx * nz).map(|i| !wet[i] && !land[i]).collect();
    // no open cell next to the new ground: the kept water reaches it all round, nothing to fill
    let seen = (0..nx * nz).any(|i| open[i] && near[i]);
    let gap: Vec<bool> = if seen { open } else { vec![false; nx * nz] };
    if let Ok(path) = std::env::var("SEAFILL_MAP") {
        // diagnostic: the grid as a grayscale PGM (water 255, new ground 160, gap 80, outside 0), row 0 at the low z
        let mut img = format!("P5 {nx} {nz} 255\n").into_bytes();
        img.extend((0..nx * nz).map(|i| if land[i] { 160 } else if wet[i] { 255 } else if gap[i] { 80 } else { 0 }));
        let _ = std::fs::write(path, img);
        eprintln!("seafill grid: {nx} x {nz} cells of {cell}, origin ({:.1}, {:.1})", lo.x, lo.y);
        let pct = |v: &[f32], q: f32| v[((v.len() - 1) as f32 * q) as usize];
        let mut gy: Vec<f32> = ground.iter().flatten().map(|p| p.y).collect();
        gy.sort_by(f32::total_cmp);
        eprintln!("seafill heights: water {:.2} {:.2} {:.2} {:.2} {:.2}; ground {:.2} {:.2} {:.2} {:.2} {:.2} (min, 10%, 50%, 90%, max)", pct(&ys, 0.0), pct(&ys, 0.1), pct(&ys, 0.5), pct(&ys, 0.9), pct(&ys, 1.0), pct(&gy, 0.0), pct(&gy, 0.1), pct(&gy, 0.5), pct(&gy, 0.9), pct(&gy, 1.0));
        let (mut a, mut b) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        for p in ground.iter().filter(|t| t.iter().all(|p| p.y <= level)).flatten() {
            a = a.min(Vec2::new(p.x, p.z));
            b = b.max(Vec2::new(p.x, p.z));
        }
        eprintln!("seafill: ground under the sheet spans ({:.1}, {:.1})..({:.1}, {:.1})", a.x, a.y, b.x, b.y);
    }
    // the fill: gap cells grown by one cell (so it meets the sea and reaches the shore)
    let mut fill = vec![false; nx * nz];
    let (mut glo, mut ghi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
    let mut gap_cells = 0;
    for i in (0..nx * nz).filter(|&i| gap[i]) {
        gap_cells += 1;
        let (r, c) = ((i / nx) as isize, (i % nx) as isize);
        let p = lo + Vec2::new(c as f32 * cell, r as f32 * cell);
        glo = glo.min(p);
        ghi = ghi.max(p + Vec2::splat(cell));
        for dr in -1..=1 {
            for dc in -1..=1 {
                let (rr, cc) = (r + dr, c + dc);
                if rr >= 0 && cc >= 0 && (rr as usize) < nz && (cc as usize) < nx {
                    fill[rr as usize * nx + cc as usize] = true;
                }
            }
        }
    }
    // the sheet is cut away under every new-ground triangle, so it follows the real shore; the island's outer edges
    // (used by one triangle) are pulled in by OVERLAP, so the sheet runs a little under the shore and no crack opens.
    // Ground below the sheet's height is not flooded either: inland hollows (the beach's sunken path) would fill.
    let key = |p: Vec3| ((p.x * 1000.0).round() as i64, (p.z * 1000.0).round() as i64);
    let mut uses: std::collections::HashMap<((i64, i64), (i64, i64)), u32> = Default::default();
    for t in ground {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            *uses.entry(if a < b { (a, b) } else { (b, a) }).or_default() += 1;
        }
    }
    let mut dry: Vec<Cutter> = vec![];
    let mut wet_ground = 0;
    let mut cuts: std::collections::HashMap<usize, Vec<usize>> = Default::default();
    for t in ground {
        wet_ground += t.iter().all(|p| p.y <= level) as usize;
        let mut q = t.map(|p| Vec2::new(p.x, p.z));
        let mut tt = *t;
        if (q[1] - q[0]).perp_dot(q[2] - q[0]) < 0.0 {
            q.swap(1, 2);
            tt.swap(1, 2);
        }
        if (q[1] - q[0]).perp_dot(q[2] - q[0]) < 1e-9 {
            continue;
        }
        let shift = std::array::from_fn(|k| {
            let (a, b) = (key(tt[k]), key(tt[(k + 1) % 3]));
            if uses.get(&if a < b { (a, b) } else { (b, a) }) == Some(&1) { OVERLAP } else { 0.0 }
        });
        let (a, b) = (q[0].min(q[1]).min(q[2]), q[0].max(q[1]).max(q[2]));
        let id = dry.len();
        dry.push(Cutter { q, shift, lo: a, hi: b });
        let c0 = ((a.x - lo.x) / cell).floor().max(0.0) as usize;
        let r0 = ((a.y - lo.y) / cell).floor().max(0.0) as usize;
        let c1 = (((b.x - lo.x) / cell).floor() as usize).min(nx - 1);
        let r1 = (((b.y - lo.y) / cell).floor() as usize).min(nz - 1);
        for r in r0..=r1 {
            for c in c0..=c1 {
                cuts.entry(r * nx + c).or_default().push(id);
            }
        }
    }
    // winding: the same facing as most of the water's triangles
    let up = water.tris.iter().filter(|t| (t[1] - t[0]).cross(t[2] - t[0]).y > 0.0).count() * 2 >= water.tris.len();
    let uv = uv_fit(water);
    let (mut tris, mut uvs) = (vec![], vec![]);
    let mut push = |poly: &[Vec2]| {
        for k in 1..poly.len().saturating_sub(1) {
            let mut t = [poly[0], poly[k], poly[k + 1]].map(|p| Vec3::new(p.x, level, p.y));
            if ((t[1] - t[0]).cross(t[2] - t[0]).y > 0.0) != up {
                t.swap(1, 2);
            }
            uvs.push(t.map(|p| uv(p.x, p.z)));
            tris.push(t);
        }
    };
    let mut shore_cells = 0;
    for r in 0..nz {
        let mut c = 0;
        while c < nx {
            let i = r * nx + c;
            if !fill[i] {
                c += 1;
                continue;
            }
            let (z0, z1) = (lo.y + r as f32 * cell, lo.y + (r + 1) as f32 * cell);
            if let Some(list) = cuts.get(&i) {
                // a shore cell: the square minus every dry triangle over it
                shore_cells += 1;
                let x0 = lo.x + c as f32 * cell;
                let mut pieces = vec![vec![Vec2::new(x0, z0), Vec2::new(x0 + cell, z0), Vec2::new(x0 + cell, z1), Vec2::new(x0, z1)]];
                for &d in list {
                    pieces = pieces.into_iter().flat_map(|p| dry[d].subtract(p)).collect();
                    if pieces.is_empty() {
                        break;
                    }
                }
                for p in &pieces {
                    push(p);
                }
                c += 1;
                continue;
            }
            let s = c;
            while c < nx && fill[r * nx + c] && !cuts.contains_key(&(r * nx + c)) {
                c += 1;
            }
            let (x0, x1) = (lo.x + s as f32 * cell, lo.x + c as f32 * cell);
            push(&[Vec2::new(x0, z0), Vec2::new(x1, z0), Vec2::new(x1, z1), Vec2::new(x0, z1)]);
        }
    }
    Some(Fill {
        cell,
        water_cells: wet.iter().filter(|&&b| b).count(),
        ground_cells: land.iter().filter(|&&b| b).count(),
        gap_cells,
        shore_cells,
        wet_ground,
        lo: glo,
        hi: ghi,
        level,
        tris,
        uvs,
    })
}

/// How far the sheet runs under the island's outer edge (world units).
pub const OVERLAP: f32 = 0.5;

/// A new-ground triangle on the ground plane, counter-clockwise, with each edge's inward shift.
struct Cutter {
    q: [Vec2; 3],
    shift: [f32; 3],
    lo: Vec2,
    hi: Vec2,
}

/// The part of a convex polygon on one side of the line through `a` along `d`, moved `s` to the left (`left`: keep
/// the left side).
fn clip(poly: &[Vec2], a: Vec2, d: Vec2, s: f32, left: bool) -> Vec<Vec2> {
    let len = d.length();
    let f = |p: Vec2| {
        let v = d.perp_dot(p - a) / len - s;
        if left { v } else { -v }
    };
    let mut out = vec![];
    for k in 0..poly.len() {
        let (p, q) = (poly[k], poly[(k + 1) % poly.len()]);
        let (fp, fq) = (f(p), f(q));
        if fp >= 0.0 {
            out.push(p);
        }
        if (fp >= 0.0) != (fq >= 0.0) {
            out.push(p + (q - p) * (fp / (fp - fq)));
        }
    }
    out
}

fn poly_area(p: &[Vec2]) -> f32 {
    (0..p.len()).map(|k| p[k].perp_dot(p[(k + 1) % p.len()])).sum::<f32>().abs() * 0.5
}

impl Cutter {
    /// The convex polygon minus this triangle (shifted edges included), as convex pieces.
    fn subtract(&self, p: Vec<Vec2>) -> Vec<Vec<Vec2>> {
        let (plo, phi) = p.iter().fold((Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)), |(a, b), q| (a.min(*q), b.max(*q)));
        if phi.x <= self.lo.x || plo.x >= self.hi.x || phi.y <= self.lo.y || plo.y >= self.hi.y {
            return vec![p];
        }
        let mut out = vec![];
        let mut rest = p;
        for k in 0..3 {
            let (a, d) = (self.q[k], self.q[(k + 1) % 3] - self.q[k]);
            let outside = clip(&rest, a, d, self.shift[k], false);
            if outside.len() >= 3 && poly_area(&outside) > 1e-5 {
                out.push(outside);
            }
            rest = clip(&rest, a, d, self.shift[k], true);
            if rest.len() < 3 || poly_area(&rest) <= 1e-5 {
                return out;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(x0: f32, z0: f32, x1: f32, z1: f32, y: f32) -> [[Vec3; 3]; 2] {
        let q = [Vec3::new(x0, y, z0), Vec3::new(x0, y, z1), Vec3::new(x1, y, z1), Vec3::new(x1, y, z0)];
        [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]
    }

    #[test]
    fn open_ground_next_to_the_new_island_is_filled() {
        // a sea ring from -100..100 with a hole -50..50; the new island covers -20..20
        let mut tris = vec![];
        for (x0, z0, x1, z1) in [(-100.0, -100.0, 100.0, -50.0), (-100.0, 50.0, 100.0, 100.0), (-100.0, -50.0, -50.0, 50.0), (50.0, -50.0, 100.0, 50.0)] {
            tris.extend(quad(x0, z0, x1, z1, 0.0));
        }
        let uvs = tris.iter().map(|t| t.map(|p| Vec2::new(p.x * 0.01, p.z * 0.01))).collect();
        let w = Water { tris, uvs, material: "MI_Sea".into() };
        let ground: Vec<[Vec3; 3]> = quad(-20.0, -20.0, 20.0, 20.0, 1.0).to_vec();
        let f = measure(std::slice::from_ref(&w), &ground).unwrap();
        assert!(f.gap_cells > 0 && f.lo.x <= -40.0 && f.hi.x >= 40.0, "{} {:?} {:?}", f.gap_cells, f.lo, f.hi);
        // a cell inside the hole is covered
        let covers = |x: f32, z: f32| f.tris.iter().any(|t| t.iter().map(|p| p.x).fold(f32::MAX, f32::min) <= x && t.iter().map(|p| p.x).fold(f32::MIN, f32::max) >= x && t.iter().map(|p| p.z).fold(f32::MAX, f32::min) <= z && t.iter().map(|p| p.z).fold(f32::MIN, f32::max) >= z);
        assert!(covers(35.0, 0.0) && covers(0.0, -35.0));
        assert!(!f.tris.is_empty() && f.tris.iter().flatten().all(|p| (p.y + BELOW).abs() < 1e-6));
        // the fill continues the sea's texture mapping and faces up like the sea
        let (t, uv) = (f.tris[0], f.uvs[0]);
        assert!((uv[0] - Vec2::new(t[0].x * 0.01, t[0].z * 0.01)).length() < 1e-3);
        assert!((t[1] - t[0]).cross(t[2] - t[0]).y > 0.0);
        // an island that fills the hole leaves no gap
        let big: Vec<[Vec3; 3]> = quad(-55.0, -55.0, 55.0, 55.0, 1.0).to_vec();
        assert_eq!(measure(std::slice::from_ref(&w), &big).unwrap().gap_cells, 0);
        // a sea on one side only (Blushing Beach): the land side beside the island is filled
        let side = Water { tris: quad(0.0, -100.0, 100.0, 100.0, 0.0).to_vec(), uvs: vec![[Vec2::ZERO; 3]; 2], material: "MI_Sea".into() };
        let f = measure(std::slice::from_ref(&side), &ground).unwrap();
        assert!(f.gap_cells > 0 && f.lo.x < -20.0, "{:?}", f.lo);
    }
}

#[cfg(test)]
mod shore_tests {
    use super::*;

    fn inside(t: &[Vec3; 3], x: f32, z: f32) -> bool {
        let q = t.map(|p| Vec2::new(p.x, p.z));
        let p = Vec2::new(x, z);
        let s = |a: Vec2, b: Vec2| (b - a).perp_dot(p - a);
        let (a, b, c) = (s(q[0], q[1]), s(q[1], q[2]), s(q[2], q[0]));
        (a >= 0.0 && b >= 0.0 && c >= 0.0) || (a <= 0.0 && b <= 0.0 && c <= 0.0)
    }

    #[test]
    fn the_sheet_follows_the_shore_with_a_small_overlap() {
        // sea on the east only; a diamond island (not grid-aligned) at height 1 straddles its west edge
        let q = [Vec3::new(0.0, 0.0, -100.0), Vec3::new(0.0, 0.0, 100.0), Vec3::new(100.0, 0.0, 100.0), Vec3::new(100.0, 0.0, -100.0)];
        let sea = Water { tris: vec![[q[0], q[1], q[2]], [q[0], q[2], q[3]]], uvs: vec![[Vec2::ZERO; 3]; 2], material: "MI_Sea".into() };
        let d = |y: f32| {
            let (n, e, s, w, c) = (Vec3::new(0.0, y, 25.0), Vec3::new(25.0, y, 0.0), Vec3::new(0.0, y, -25.0), Vec3::new(-25.0, y, 0.0), Vec3::new(0.0, y, 0.0));
            vec![[c, n, e], [c, e, s], [c, s, w], [c, w, n]]
        };
        let f = measure(std::slice::from_ref(&sea), &d(1.0)).unwrap();
        let covered = |x: f32, z: f32| f.tris.iter().any(|t| inside(t, x, z));
        // nothing over the island beyond the overlap, sea right up to it, and under its edge
        for (x, z) in [(0.0, 0.0), (-10.0, 0.0), (0.0, 20.0), (-20.0, 4.0)] {
            assert!(!covered(x, z), "sheet over the island at ({x}, {z})");
        }
        for (x, z) in [(-26.0, 0.0), (-12.6, -12.6), (-12.3, -12.3), (-40.0, 30.0)] {
            assert!(covered(x, z), "no sheet at ({x}, {z})");
        }
        // ground below the sheet's height is not flooded either (it is counted)
        let g = measure(std::slice::from_ref(&sea), &d(-1.0)).unwrap();
        assert_eq!(g.wet_ground, 4);
        assert!(!g.tris.iter().any(|t| inside(t, -10.0, 0.0)) && g.tris.iter().any(|t| inside(t, -26.0, 0.0)));
    }
}

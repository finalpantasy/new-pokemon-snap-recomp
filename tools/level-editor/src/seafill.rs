//! Sea fill for a course remake. A course's sea stops at the old coastline: Blushing Beach's sea is one sheet whose
//! west edge follows the old island's shore, with no water under the island. A remake hides that island and keeps the
//! sea, so wherever the new island does not reach the old shore the land's place shows as a dark void (run
//! 0-20261209_080432 frame 12).
//!
//! `measure` rasterizes the kept water and the new ground onto a ground-plane grid that reaches half the scene's size
//! past both. When a cell within `NEAR` of the new ground holds neither, every such open cell is filled: `Fill::tris`
//! covers them (grown by one cell, so the sheet meets the sea and runs under the shore) just under the water's median
//! height, with texture coordinates from an affine fit of the water's own (u, v) against (x, z), so the fill continues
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
        let mut img = format!("P5 {nx} {nz} 255
").into_bytes();
        img.extend((0..nx * nz).map(|i| if land[i] { 160 } else if wet[i] { 255 } else if gap[i] { 80 } else { 0 }));
        let _ = std::fs::write(path, img);
        eprintln!("seafill grid: {nx} x {nz} cells of {cell}, origin ({:.1}, {:.1})", lo.x, lo.y);
    }
    // the fill: gap cells grown by one cell (so it meets the ring and runs under the shore), as row runs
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
    let mut ys: Vec<f32> = water.tris.iter().flatten().map(|p| p.y).collect();
    ys.sort_by(f32::total_cmp);
    let level = ys[ys.len() / 2] - BELOW;
    // winding: the same facing as most of the water's triangles
    let up = water.tris.iter().filter(|t| (t[1] - t[0]).cross(t[2] - t[0]).y > 0.0).count() * 2 >= water.tris.len();
    let uv = uv_fit(water);
    let (mut tris, mut uvs) = (vec![], vec![]);
    for r in 0..nz {
        let mut c = 0;
        while c < nx {
            if !fill[r * nx + c] {
                c += 1;
                continue;
            }
            let s = c;
            while c < nx && fill[r * nx + c] {
                c += 1;
            }
            let (x0, x1) = (lo.x + s as f32 * cell, lo.x + c as f32 * cell);
            let (z0, z1) = (lo.y + r as f32 * cell, lo.y + (r + 1) as f32 * cell);
            let q = [Vec3::new(x0, level, z0), Vec3::new(x0, level, z1), Vec3::new(x1, level, z1), Vec3::new(x1, level, z0)];
            // (x0,z0) (x0,z1) (x1,z1) faces +y
            for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
                let t = if up { t } else { [t[0], t[2], t[1]] };
                uvs.push(t.map(|p| uv(p.x, p.z)));
                tris.push(t);
            }
        }
    }
    Some(Fill {
        cell,
        water_cells: wet.iter().filter(|&&b| b).count(),
        ground_cells: land.iter().filter(|&&b| b).count(),
        gap_cells,
        lo: glo,
        hi: ghi,
        level,
        tris,
        uvs,
    })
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

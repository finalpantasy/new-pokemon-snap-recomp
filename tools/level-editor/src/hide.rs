//! Hiding a course's own scenery inside an area (the random course's rail corridor).
//!
//! The course's scenery is baked in world space: one model group (TreeA, Rock2, ...) holds many trees or rocks, one mesh
//! object each, under a single instance at the origin. Hiding one tree therefore means changing the mesh, not the
//! level. Each mesh object whose bounds lie inside the area has all its vertices moved onto its center, so it draws
//! nothing; every other byte of the file stays as it was (layout, materials, bounds, LOD files). The rock shapes of the
//! ground collision inside the area are collapsed the same way, so Pokémon do not bump into rocks nobody can see.

use crate::terrain::{parse_collision, put_f32, vec3_at};
use glam::{Mat4, Vec3};
use std::path::Path;

/// Inside test on an object's world bounds (lowest and highest corner).
pub type Inside<'a> = &'a dyn Fn(Vec3, Vec3) -> bool;

/// One mesh file with every object inside the area collapsed to a point. Returns the new bytes and the number of
/// objects hidden, or None when nothing is inside.
pub fn collapse_mesh(path: &Path, inst: Mat4, inside: Inside) -> Result<Option<(Vec<u8>, usize)>, String> {
    use ssbh_lib::formats::mesh::*;
    let mesh = Mesh::from_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let Mesh::V10(mut m) = mesh else { return Err(format!("{}: not a version 1.10 mesh", path.display())) };
    let inv = inst.inverse();
    let mut hidden = 0;
    for oi in 0..m.objects.elements.len() {
        let o = m.objects.elements[oi].clone();
        let Some(pos) = o.attributes.elements.iter().find(|a| a.usage == AttributeUsageV9::Position && a.data_type == AttributeDataTypeV10::Float3).cloned() else { continue };
        let stride = [o.stride0, o.stride1, o.stride2, o.stride3];
        let base = [o.vertex_buffer0_offset, o.vertex_buffer1_offset, o.vertex_buffer2_offset, o.vertex_buffer3_offset];
        let b = pos.buffer_index as usize;
        let at = |v: usize| base[b] as usize + stride[b] as usize * v + pos.buffer_offset as usize;
        let Some(buf) = m.vertex_buffers.elements.get(b) else { continue };
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in 0..o.vertex_count as usize {
            if let Some(p) = vec3_at(&buf.elements, at(v)) {
                let w = inst.transform_point3(p);
                lo = lo.min(w);
                hi = hi.max(w);
            }
        }
        if lo.x > hi.x || !inside(lo, hi) {
            continue;
        }
        let c = inv.transform_point3((lo + hi) * 0.5);
        let buf = &mut m.vertex_buffers.elements[b].elements;
        for v in 0..o.vertex_count as usize {
            let q = at(v);
            for k in 0..3 {
                put_f32(buf, q + 4 * k, c[k]);
            }
        }
        hidden += 1;
    }
    if hidden == 0 {
        return Ok(None);
    }
    let mut out = std::io::Cursor::new(vec![]);
    Mesh::V10(m).write(&mut out).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some((out.into_inner(), hidden)))
}

/// The mesh files of a model: its LOD0 mesh and the LOD files beside it (`<mesh>_LOD1.numshb`, ...).
pub fn mesh_files(dir: &Path, mesh_file: &str) -> Vec<std::path::PathBuf> {
    let stem = mesh_file.trim_end_matches(".numshb");
    let mut out = vec![dir.join(mesh_file)];
    for k in 1..4 {
        let p = dir.join(format!("{stem}_LOD{k}.numshb"));
        if p.exists() {
            out.push(p);
        }
    }
    out
}

/// The ground collision with every rock shape (one with a transform) inside the area collapsed to a point. Returns the
/// new bytes and the number of shapes collapsed. Plain ground pieces are never touched.
pub fn collapse_collision(b: &[u8], inst: Mat4, inside: Inside) -> Result<(Vec<u8>, usize), String> {
    let shapes = parse_collision(b)?;
    let mut out = b.to_vec();
    let mut n = 0;
    for s in shapes.iter().filter(|s| !s.identity() && !s.verts.is_empty()) {
        let xf = inst * s.xf();
        let w: Vec<Vec3> = s.verts.iter().map(|v| xf.transform_point3(*v)).collect();
        let lo = w.iter().fold(Vec3::splat(f32::MAX), |a, v| a.min(*v));
        let hi = w.iter().fold(Vec3::splat(f32::MIN), |a, v| a.max(*v));
        if !inside(lo, hi) {
            continue;
        }
        let c = s.verts.iter().fold(Vec3::ZERO, |a, v| a + *v) / s.verts.len() as f32;
        for k in 0..s.verts.len() {
            for j in 0..3 {
                put_f32(&mut out, s.verts_off + 12 * k + 4 * j, c[j]);
            }
        }
        n += 1;
    }
    Ok((out, n))
}

/// An area around a rail: everything whose ground-plane center lies within `width` of the rail, and that is not wider
/// than `max_size` (a cliff or backdrop spanning the course stays).
#[derive(Clone, Debug)]
pub struct Corridor {
    pub rail: Vec<glam::Vec2>,
    pub width: f32,
    pub max_size: f32,
}

impl Corridor {
    /// A round area for deleting the course's own scenery at one spot: every object whose ground-plane center lies
    /// within `radius` of (x, z) and that is not wider than twice the radius (at least 16 units, a big tree).
    pub fn circle(x: f32, z: f32, radius: f32) -> Self {
        let p = glam::Vec2::new(x, z);
        Corridor { rail: vec![p, p], width: radius, max_size: (2.0 * radius).max(16.0) }
    }
    pub fn dist(&self, p: glam::Vec2) -> f32 {
        self.rail
            .windows(2)
            .map(|w| {
                let (a, b) = (w[0], w[1]);
                let ab = b - a;
                let t = ((p - a).dot(ab) / ab.length_squared().max(1e-9)).clamp(0.0, 1.0);
                p.distance(a + ab * t)
            })
            .fold(f32::MAX, f32::min)
    }
    pub fn has_point(&self, p: Vec3) -> bool {
        self.dist(glam::Vec2::new(p.x, p.z)) < self.width
    }
    pub fn holds(&self, lo: Vec3, hi: Vec3) -> bool {
        let size = (hi.x - lo.x).max(hi.z - lo.z);
        size <= self.max_size && self.has_point((lo + hi) * 0.5)
    }
}

/// The ground navmesh after rock shapes were collapsed in its collision (`old_col` -> `new_col`, model space). The
/// course's own tile has no polygons where a rock stood, so a deleted rock would leave a hole Pokémon walk around. The
/// tile is rebuilt from the new collision, trimmed by the tile's own agent radius (`navfit::trim`: ground pieces and
/// walkable rock tops, kept clear of walls, drops and the rocks still there), then the ground-level polygons under
/// every remaining rock are switched off again (`close_under_if`; spawn points in `keep` stay open). Returns the new
/// navmesh bytes and a report: open ground in all against the original, and for each deleted rock the open ground
/// around it and under its center before and after. With `old_col == new_col` (nothing deleted) it checks the
/// generator against the course's own tile.
pub fn renav_after_hide(nav: &[u8], old_col: &[u8], new_col: &[u8], keep: &[Vec3]) -> Result<(Vec<u8>, String), String> {
    use crate::{navgen, terrain};
    let old = parse_collision(old_col)?;
    let new = parse_collision(new_col)?;
    let solid = |s: &terrain::Shape| s.verts.len() >= 3 && s.verts.iter().any(|v| v.distance(s.verts[0]) > 1e-4);
    let world = |s: &terrain::Shape| -> Vec<[Vec3; 3]> {
        let xf = s.xf();
        s.tris.iter().filter_map(|t| {
            let p = t.map(|i| s.verts.get(i as usize).map(|v| xf.transform_point3(*v)));
            Some([p[0]?, p[1]?, p[2]?])
        }).collect()
    };
    let ground: Vec<[Vec3; 3]> = new.iter().filter(|s| s.identity()).flat_map(|s| world(s)).collect();
    let rocks: Vec<[Vec3; 3]> = new.iter().filter(|s| !s.identity() && solid(s)).flat_map(|s| world(s)).collect();
    // the rocks removed now: solid before, collapsed after; their centers, lowest points and ground-plane reach
    let gone: Vec<(Vec3, f32, f32)> = old
        .iter()
        .zip(&new)
        .filter(|(a, b)| !a.identity() && solid(a) && !solid(b))
        .map(|(a, _)| {
            let w = world(a);
            let n = (w.len() * 3).max(1) as f32;
            let c = w.iter().flatten().fold(Vec3::ZERO, |s, v| s + *v) / n;
            let reach = w.iter().flatten().map(|v| (v.x - c.x).hypot(v.z - c.z)).fold(0.0, f32::max);
            (c, w.iter().flatten().map(|v| v.y).fold(f32::MAX, f32::min), reach)
        })
        .collect();
    let tile = navgen::tile_of(nav)?;
    let tp = navgen::TileParams::from_tile(nav, &tile);
    let heights = crate::remake::Heights::new(ground.clone());
    // ground and walkable rock tops, trimmed by the agent margin of the course's own tile (walls, drops, rocks kept)
    let (fit, _) = crate::navfit::trim(&new, &crate::navfit::Agent::of(&tp));
    let t = navgen::build_tile(&fit, &tp)?;
    let mut w = navgen::rewrap(nav, &t)?;
    let nt = navgen::tile_of(&w)?;
    // a polygon at ground level (its lowest corner within a unit of the ground under its middle) may close; rock tops stay
    let at_ground = |pv: &[Vec3]| {
        let n = pv.len().max(1) as f32;
        let m = pv.iter().fold(Vec3::ZERO, |s, v| s + *v) / n;
        let lo = pv.iter().map(|v| v.y).fold(f32::MAX, f32::min);
        heights.at(m.x, m.z).is_none_or(|g| lo < g + tp.y_offset + 1.0)
    };
    let (closed, all) = nt.close_under_if(&mut w, &rocks, keep, &at_ground);
    let v = navgen::validate(&w, &nt, tp.winding)?;
    let rows: Vec<String> = gone
        .iter()
        .map(|&(c, base, reach)| {
            // the ground under the rock's middle (the rock may stand on a ledge above it)
            let g = heights.at(c.x, c.z).unwrap_or(base);
            let spot = |y: Option<f32>| y.filter(|y| (y - g - tp.y_offset).abs() < 1.0).map_or("no open ground".to_string(), |y| format!("open ground at y {y:.2}"));
            let r = reach + 1.0;
            format!(
                "rock at ({:.1}, {:.1}), lowest point y {base:.2} over ground y {g:.2}: open ground within {r:.1} of it {:.0} -> {:.0} square units; at its middle before {}, after {}",
                c.x,
                c.z,
                tile.open_area_near(nav, c.x, c.z, r),
                nt.open_area_near(&w, c.x, c.z, r),
                spot(tile.open_height_at(nav, c.x, c.z, g)),
                spot(nt.open_height_at(&w, c.x, c.z, g))
            )
        })
        .collect();
    let kept = new.iter().filter(|s| !s.identity() && solid(s)).count();
    Ok((
        w.clone(),
        format!(
            "navmesh rebuilt: {} -> {v}; {closed} of {all} polygons closed under the {kept} rock shapes kept; open ground {:.0} -> {:.0} square units ({:+.1}%){}",
            tile.poly_count,
            tile.open_area(nav),
            nt.open_area(&w),
            (nt.open_area(&w) / tile.open_area(nav).max(1e-3) - 1.0) * 100.0,
            rows.iter().map(|r| format!("; {r}")).collect::<String>()
        ),
    ))
}

/// Several areas hidden together (a random course's corridor plus any deleted spots).
#[derive(Clone, Debug, Default)]
pub struct Areas(pub Vec<Corridor>);

impl Areas {
    pub fn holds(&self, lo: Vec3, hi: Vec3) -> bool {
        self.0.iter().any(|c| c.holds(lo, hi))
    }
    pub fn has_point(&self, p: Vec3) -> bool {
        self.0.iter().any(|c| c.has_point(p))
    }
    /// True when `p` lies within an area's width plus `extra` (the reach of a shadow cast from inside).
    pub fn near(&self, p: glam::Vec2, extra: f32) -> bool {
        self.0.iter().any(|c| c.dist(p) < c.width + extra)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;

    #[test]
    fn corridor_holds_small_things_near_the_rail() {
        let c = Corridor { rail: vec![Vec2::new(0.0, 0.0), Vec2::new(100.0, 0.0)], width: 10.0, max_size: 30.0 };
        assert!(c.holds(Vec3::new(48.0, 0.0, 3.0), Vec3::new(52.0, 9.0, 7.0)));
        assert!(!c.holds(Vec3::new(48.0, 0.0, 13.0), Vec3::new(52.0, 9.0, 17.0)));
        assert!(!c.holds(Vec3::new(0.0, 0.0, -5.0), Vec3::new(60.0, 9.0, 5.0)));
        assert!((c.dist(Vec2::new(-3.0, 4.0)) - 5.0).abs() < 1e-5);
    }

    #[test]
    fn delete_circles_take_one_tree_and_leave_the_rest() {
        let a = Areas(vec![Corridor::circle(10.0, 10.0, 3.0), Corridor::circle(-20.0, 0.0, 2.0)]);
        // a tree 6 wide centered 2 units from the first spot, and one at the second spot
        assert!(a.holds(Vec3::new(9.0, 0.0, 9.0), Vec3::new(15.0, 9.0, 13.0)));
        assert!(a.holds(Vec3::new(-21.0, 0.0, -1.0), Vec3::new(-19.0, 5.0, 1.0)));
        // a tree 5 units away, and a cliff 40 wide centered on the spot
        assert!(!a.holds(Vec3::new(14.0, 0.0, 9.0), Vec3::new(16.0, 9.0, 11.0)));
        assert!(!a.holds(Vec3::new(-10.0, 0.0, 9.0), Vec3::new(30.0, 9.0, 11.0)));
        assert!(a.near(Vec2::new(10.0, 22.0), 10.0) && !a.near(Vec2::new(10.0, 24.0), 10.0));
    }
}

/// Number of mesh objects in a .numshb (0 when it does not read).
pub fn mesh_object_count(path: &Path) -> usize {
    use ssbh_lib::formats::mesh::*;
    match Mesh::from_file(path) {
        Ok(Mesh::V10(m)) => m.objects.elements.len(),
        _ => 0,
    }
}

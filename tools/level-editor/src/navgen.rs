//! A new navmesh tile from scratch, for a course whose ground is replaced by imported geometry.
//!
//! The game's `<ground>.navmshb` holds one Detour tile (magic `DNAV`, version 7, 64-bit poly refs) inside a small
//! FlatBuffers wrapper that also carries the `dtNavMeshParams` the game passes to `dtNavMesh::init` (origin, tile width
//! and height, max tiles, max polys). This module builds the tile Recast would have written for a triangle mesh that
//! is already the walkable surface:
//!
//! - walkable triangles (slope at most `max_slope`) are welded and lifted by the course's detail offset (the original
//!   tiles sit about 0.35 units above the drawn ground);
//! - neighbouring triangles are merged greedily into convex polygons of up to six vertices (Recast's `mergePolys`
//!   rule: the merge with the longest shared edge first, convex in the ground plane, no repeated vertex);
//! - each polygon keeps its source triangles as its detail mesh, so heights are exact and no detail vertices are
//!   needed; detail edge flags mark the polygon outline;
//! - the BV tree is built like Detour's `createBVTree` (longest axis, median split, escape indices);
//! - links are left zeroed: `dtNavMesh::addTile` builds them when the game loads the tile.
//!
//! `rewrap` puts a new tile into a copy of the original file and updates the wrapper's sizes and params.

use crate::terrain::{field, find_tiles, indirect, u16_at, u32_at, NavTile, DNAV};
use glam::Vec3;
use std::collections::HashMap;

const NVP: usize = 6;
/// Internal neighbours are stored as `index + 1` in a u16 whose top bit marks tile-border edges.
pub const MAX_POLYS: usize = 0x7ffe;

/// What a new tile copies from the course's own tile.
#[derive(Clone, Debug)]
pub struct TileParams {
    pub x: i32,
    pub y: i32,
    pub layer: i32,
    pub user_id: u32,
    /// walkable height, radius, climb (header only; the game's agents read them)
    pub walkable: (f32, f32, f32),
    /// 1 / cell size
    pub quant: f32,
    /// polygon flags and area byte of the course's ground polygons (most common)
    pub flags: u16,
    pub area: u8,
    /// sign of the polygons' signed area in the ground plane (x, z); Recast writes one winding
    pub winding: f32,
    /// height added to every vertex (Recast's detail offset in the original tile)
    pub y_offset: f32,
    /// steepest walkable slope in degrees
    pub max_slope: f32,
}

impl Default for TileParams {
    fn default() -> Self {
        TileParams { x: 0, y: 0, layer: 0, user_id: 0, walkable: (2.0, 0.6, 0.5), quant: 1.0 / 0.3, flags: 1, area: 0, winding: -1.0, y_offset: 0.35, max_slope: 45.0 }
    }
}

fn signed_area(p: &[Vec3]) -> f32 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (u, v) = (p[i], p[(i + 1) % p.len()]);
        a += u.x * v.z - v.x * u.z;
    }
    a * 0.5
}

impl TileParams {
    /// Settings of the course's own tile `t` in file `b`.
    pub fn from_tile(b: &[u8], t: &NavTile) -> TileParams {
        let i = |k: usize| u32_at(b, t.at + 8 + 4 * k).unwrap_or(0);
        let mut kinds: HashMap<(u16, u8), usize> = HashMap::new();
        let mut wind = 0.0f32;
        for p in 0..t.poly_count {
            if !t.is_ground_poly(b, p) {
                continue;
            }
            let at = t.polys_at + 32 * p;
            *kinds.entry((u16_at(b, at + 28).unwrap_or(0), b[at + 31])).or_default() += 1;
            let (vs, ..) = t.poly(b, p);
            let pts: Vec<Vec3> = vs.iter().map(|&v| t.vert(b, v)).collect();
            wind += signed_area(&pts).signum();
        }
        let ((flags, area), _) = kinds.into_iter().filter(|((f, _), _)| *f != 0).max_by_key(|(k, n)| (*n, std::cmp::Reverse(*k))).unwrap_or(((1, 0), 0));
        TileParams {
            x: i(0) as i32,
            y: i(1) as i32,
            layer: i(2) as i32,
            user_id: i(3),
            walkable: t.walkable,
            quant: t.quant,
            flags,
            area,
            winding: if wind >= 0.0 { 1.0 } else { -1.0 },
            ..TileParams::default()
        }
    }
}

/// A built tile and what is in it.
pub struct Tile {
    pub bytes: Vec<u8>,
    pub polys: usize,
    pub verts: usize,
    pub tris: usize,
    pub bmin: Vec3,
    pub bmax: Vec3,
}

struct Poly {
    verts: Vec<u32>,
    /// source triangles (vertex ids), all made of the polygon's own vertices
    tris: Vec<[u32; 3]>,
}

fn xz_cross(o: Vec3, a: Vec3, b: Vec3) -> f32 {
    (a.x - o.x) * (b.z - o.z) - (a.z - o.z) * (b.x - o.x)
}

/// Convex in the ground plane with the given winding (collinear points allowed).
fn convex(p: &[Vec3], winding: f32) -> bool {
    let n = p.len();
    (0..n).all(|i| xz_cross(p[i], p[(i + 1) % n], p[(i + 2) % n]) * winding >= -1e-6)
}

/// The merge of polygons a and b along their shared edge, if valid: (vertex list, shared edge length squared).
fn try_merge(a: &Poly, b: &Poly, v: &[Vec3], winding: f32) -> Option<(Vec<u32>, f32)> {
    let (na, nb) = (a.verts.len(), b.verts.len());
    if na + nb - 2 > NVP {
        return None;
    }
    // shared edge: a[i] -> a[i+1] equals b[j+1] -> b[j]
    for i in 0..na {
        let (a0, a1) = (a.verts[i], a.verts[(i + 1) % na]);
        for j in 0..nb {
            let (b0, b1) = (b.verts[j], b.verts[(j + 1) % nb]);
            if a0 == b1 && a1 == b0 {
                let mut m = Vec::with_capacity(na + nb - 2);
                for k in 0..na - 1 {
                    m.push(a.verts[(i + 1 + k) % na]);
                }
                for k in 0..nb - 1 {
                    m.push(b.verts[(j + 1 + k) % nb]);
                }
                let mut seen = m.clone();
                seen.sort_unstable();
                seen.dedup();
                if seen.len() != m.len() {
                    return None;
                }
                let pts: Vec<Vec3> = m.iter().map(|&k| v[k as usize]).collect();
                if !convex(&pts, winding) || signed_area(&pts) * winding <= 1e-8 {
                    return None;
                }
                let e = v[a0 as usize] - v[a1 as usize];
                return Some((m, e.x * e.x + e.z * e.z));
            }
        }
    }
    None
}

fn edge_key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

/// Builds a Detour tile from triangles (tile space). Steep and degenerate triangles are dropped.
pub fn build_tile(tris: &[[Vec3; 3]], p: &TileParams) -> Result<Tile, String> {
    let cos_max = p.max_slope.to_radians().cos();
    let mut verts: Vec<Vec3> = vec![];
    let mut weld: HashMap<(i64, i64, i64), u32> = HashMap::new();
    let mut id = |q: Vec3, verts: &mut Vec<Vec3>| -> u32 {
        let k = ((q.x * 1000.0).round() as i64, (q.y * 1000.0).round() as i64, (q.z * 1000.0).round() as i64);
        *weld.entry(k).or_insert_with(|| {
            verts.push(q + Vec3::Y * p.y_offset);
            (verts.len() - 1) as u32
        })
    };
    let mut polys: Vec<Poly> = vec![];
    let mut seen_tri = std::collections::HashSet::new();
    for t in tris {
        if t.iter().any(|q| !q.is_finite()) {
            continue;
        }
        let n = (t[1] - t[0]).cross(t[2] - t[0]);
        let len = n.length();
        if len < 1e-6 || n.y.abs() / len < cos_max {
            continue;
        }
        let mut ids = [id(t[0], &mut verts), id(t[1], &mut verts), id(t[2], &mut verts)];
        if ids[0] == ids[1] || ids[1] == ids[2] || ids[0] == ids[2] {
            continue;
        }
        let pts = ids.map(|k| verts[k as usize]);
        let a = signed_area(&pts);
        if a.abs() < 1e-7 {
            continue;
        }
        if a * p.winding < 0.0 {
            ids.swap(1, 2);
        }
        let mut key = ids;
        key.sort_unstable();
        if !seen_tri.insert(key) {
            continue;
        }
        polys.push(Poly { verts: ids.to_vec(), tris: vec![ids] });
    }
    if polys.is_empty() {
        return Err("navmesh: no walkable triangles".into());
    }
    if verts.len() > 0xffff {
        return Err(format!("navmesh: {} vertices; a tile holds at most 65535 (use a coarser ground)", verts.len()));
    }
    // greedy merging, longest shared edge first, until nothing merges
    loop {
        let mut by_edge: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
        for (i, pl) in polys.iter().enumerate() {
            let n = pl.verts.len();
            for k in 0..n {
                by_edge.entry(edge_key(pl.verts[k], pl.verts[(k + 1) % n])).or_default().push(i);
            }
        }
        let mut cands: Vec<(f32, usize, usize)> = vec![];
        for list in by_edge.values() {
            if let [a, b] = list[..] {
                if let Some((_, l)) = try_merge(&polys[a], &polys[b], &verts, p.winding) {
                    cands.push((l, a.min(b), a.max(b)));
                }
            }
        }
        if cands.is_empty() {
            break;
        }
        cands.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
        let mut used = vec![false; polys.len()];
        let mut gone = vec![false; polys.len()];
        let mut merged = 0;
        for (_, a, b) in cands {
            if used[a] || used[b] {
                continue;
            }
            if let Some((m, _)) = try_merge(&polys[a], &polys[b], &verts, p.winding) {
                let bt = std::mem::take(&mut polys[b].tris);
                polys[a].verts = m;
                polys[a].tris.extend(bt);
                used[a] = true;
                used[b] = true;
                gone[b] = true;
                merged += 1;
            }
        }
        if merged == 0 {
            break;
        }
        let mut k = 0;
        polys.retain(|_| {
            k += 1;
            !gone[k - 1]
        });
    }
    if polys.len() > MAX_POLYS {
        return Err(format!("navmesh: {} polygons; a tile holds at most {MAX_POLYS} (use a coarser ground)", polys.len()));
    }
    // neighbours: an edge shared by exactly two polygons
    let mut by_edge: HashMap<(u32, u32), Vec<(usize, usize)>> = HashMap::new();
    for (i, pl) in polys.iter().enumerate() {
        let n = pl.verts.len();
        for k in 0..n {
            by_edge.entry(edge_key(pl.verts[k], pl.verts[(k + 1) % n])).or_default().push((i, k));
        }
    }
    let mut neis = vec![[0u16; NVP]; polys.len()];
    for list in by_edge.values() {
        if let [(a, ka), (b, kb)] = list[..] {
            neis[a][ka] = (b + 1) as u16;
            neis[b][kb] = (a + 1) as u16;
        }
    }
    let (mut bmin, mut bmax) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for v in &verts {
        bmin = bmin.min(*v);
        bmax = bmax.max(*v);
    }
    let np = polys.len();
    let nv = verts.len();
    let edges: usize = polys.iter().map(|pl| pl.verts.len()).sum();
    let ntris: usize = polys.iter().map(|pl| pl.tris.len()).sum();
    let nbv = 2 * np;
    let mut out: Vec<u8> = Vec::with_capacity(100 + 12 * nv + 32 * np + 16 * edges + 12 * np + 4 * ntris + 16 * nbv);
    let u32s = |o: &mut Vec<u8>, v: u32| o.extend_from_slice(&v.to_le_bytes());
    let f32s = |o: &mut Vec<u8>, v: f32| o.extend_from_slice(&v.to_le_bytes());
    // header
    u32s(&mut out, DNAV);
    u32s(&mut out, 7);
    for v in [p.x as u32, p.y as u32, p.layer as u32, p.user_id] {
        u32s(&mut out, v);
    }
    for v in [np, nv, edges, np, 0, ntris, nbv, 0, np] {
        u32s(&mut out, v as u32);
    }
    for v in [p.walkable.0, p.walkable.1, p.walkable.2, bmin.x, bmin.y, bmin.z, bmax.x, bmax.y, bmax.z, p.quant] {
        f32s(&mut out, v);
    }
    debug_assert_eq!(out.len(), 100);
    for v in &verts {
        for c in v.to_array() {
            f32s(&mut out, c);
        }
    }
    for (i, pl) in polys.iter().enumerate() {
        u32s(&mut out, 0);
        for k in 0..NVP {
            out.extend_from_slice(&(pl.verts.get(k).copied().unwrap_or(0) as u16).to_le_bytes());
        }
        for k in 0..NVP {
            out.extend_from_slice(&neis[i][k].to_le_bytes());
        }
        out.extend_from_slice(&p.flags.to_le_bytes());
        out.push(pl.verts.len() as u8);
        out.push(p.area);
    }
    out.resize(out.len() + 16 * edges, 0);
    // detail meshes: no extra vertices, the source triangles over the polygon's own vertices
    let mut tri_base = 0u32;
    let mut dtris: Vec<u8> = Vec::with_capacity(4 * ntris);
    for pl in &polys {
        let n = pl.verts.len();
        if pl.tris.len() > 255 {
            return Err("navmesh: a polygon with more than 255 detail triangles".into());
        }
        u32s(&mut out, 0);
        u32s(&mut out, tri_base);
        out.extend_from_slice(&[0, pl.tris.len() as u8, 0, 0]);
        for t in &pl.tris {
            let l = t.map(|g| pl.verts.iter().position(|&x| x == g).unwrap_or(0) as u8);
            let on_edge = |a: u8, b: u8| (b as usize == (a as usize + 1) % n) || (a as usize == (b as usize + 1) % n);
            let mut flags = 0u8;
            for e in 0..3 {
                if on_edge(l[e], l[(e + 1) % 3]) {
                    flags |= 1 << (e * 2);
                }
            }
            dtris.extend_from_slice(&[l[0], l[1], l[2], flags]);
        }
        tri_base += pl.tris.len() as u32;
    }
    out.extend_from_slice(&dtris);
    // BV tree
    let q = |v: f32, lo: f32, up: bool| -> u16 {
        let x = (v - lo) * p.quant;
        (if up { x.ceil() } else { x.floor() }).clamp(0.0, 65535.0) as u16
    };
    struct Item {
        lo: [u16; 3],
        hi: [u16; 3],
        i: i32,
    }
    let mut items: Vec<Item> = polys
        .iter()
        .enumerate()
        .map(|(i, pl)| {
            let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for &k in &pl.verts {
                lo = lo.min(verts[k as usize]);
                hi = hi.max(verts[k as usize]);
            }
            Item { lo: [q(lo.x, bmin.x, false), q(lo.y, bmin.y, false), q(lo.z, bmin.z, false)], hi: [q(hi.x, bmin.x, true), q(hi.y, bmin.y, true), q(hi.z, bmin.z, true)], i: i as i32 }
        })
        .collect();
    let mut nodes: Vec<([u16; 3], [u16; 3], i32)> = Vec::with_capacity(nbv);
    fn subdivide(items: &mut [Item], nodes: &mut Vec<([u16; 3], [u16; 3], i32)>) {
        let at = nodes.len();
        if items.len() == 1 {
            nodes.push((items[0].lo, items[0].hi, items[0].i));
            return;
        }
        let (mut lo, mut hi) = ([u16::MAX; 3], [0u16; 3]);
        for it in items.iter() {
            for k in 0..3 {
                lo[k] = lo[k].min(it.lo[k]);
                hi[k] = hi[k].max(it.hi[k]);
            }
        }
        nodes.push((lo, hi, 0));
        let ext = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let axis = if ext[1] > ext[0] && ext[1] > ext[2] { 1 } else if ext[2] > ext[0] { 2 } else { 0 };
        items.sort_by_key(|it| it.lo[axis]);
        let split = items.len() / 2;
        let (l, r) = items.split_at_mut(split);
        subdivide(l, nodes);
        subdivide(r, nodes);
        nodes[at].2 = -((nodes.len() - at) as i32);
    }
    subdivide(&mut items, &mut nodes);
    for k in 0..nbv {
        let (lo, hi, i) = nodes.get(k).copied().unwrap_or(([0; 3], [0; 3], 0));
        for v in lo.iter().chain(hi.iter()) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&i.to_le_bytes());
    }
    Ok(Tile { bytes: out, polys: np, verts: nv, tris: ntris, bmin, bmax })
}

/// Wrapper fields of a navmshb file: (tile, offset field pointing at the params table, data size field, params table).
struct Wrap {
    tile: NavTile,
    data_len_at: usize,
    size_at: usize,
    params_ref: usize,
    params: usize,
}

fn wrap_of(b: &[u8]) -> Result<Wrap, String> {
    let bad = || "navmesh file: unexpected wrapper layout".to_string();
    let root = u32_at(b, 0).ok_or_else(bad)? as usize;
    let list = indirect(b, field(b, root, 0).ok_or_else(bad)?).ok_or_else(bad)?;
    if u32_at(b, list) != Some(1) {
        return Err("navmesh file: not exactly one mesh".into());
    }
    let t = indirect(b, list + 4).ok_or_else(bad)?;
    let params_ref = field(b, t, 2).ok_or_else(bad)?;
    let params = indirect(b, params_ref).ok_or_else(bad)?;
    let tl = indirect(b, field(b, t, 3).ok_or_else(bad)?).ok_or_else(bad)?;
    if u32_at(b, tl) != Some(1) {
        return Err("navmesh file: not exactly one tile".into());
    }
    let u = indirect(b, tl + 4).ok_or_else(bad)?;
    let size_at = field(b, u, 1).ok_or_else(bad)?;
    let data = indirect(b, field(b, u, 2).ok_or_else(bad)?).ok_or_else(bad)?;
    let len = u32_at(b, data).ok_or_else(bad)? as usize;
    let tile = find_tiles(b).into_iter().find(|x| x.at == data + 4).ok_or("navmesh file: no tile where the wrapper points")?;
    if tile.end - tile.at != len || u32_at(b, size_at) != Some(len as u32) || params < tile.end || params_ref > tile.at {
        return Err(bad());
    }
    Ok(Wrap { tile, data_len_at: data, size_at, params_ref, params })
}

/// The params the wrapper holds: (origin, tile width, tile height, max tiles, max polys).
pub fn params_of(b: &[u8]) -> Result<(Vec3, f32, f32, u32, u32), String> {
    let w = wrap_of(b)?;
    let bad = || "navmesh params: unexpected layout".to_string();
    let o = indirect(b, field(b, w.params, 0).ok_or_else(bad)?).ok_or_else(bad)?;
    if u32_at(b, o) != Some(3) {
        return Err(bad());
    }
    let f = |s: usize| field(b, w.params, s).and_then(|p| crate::terrain::f32_at(b, p)).ok_or_else(bad);
    let u = |s: usize| field(b, w.params, s).and_then(|p| u32_at(b, p)).ok_or_else(bad);
    Ok((crate::terrain::vec3_at(b, o + 4).ok_or_else(bad)?, f(1)?, f(2)?, u(3)?, u(4)?))
}

/// The course's own tile of a navmshb file.
pub fn tile_of(b: &[u8]) -> Result<NavTile, String> {
    wrap_of(b).map(|w| w.tile)
}

/// A copy of navmshb file `b` with its tile replaced by `t`: the tile vector and size field take the new length,
/// everything after the tile moves by the same (16-aligned) amount, and the params take the new tile's bounds and
/// polygon count. Checked by reading it back.
pub fn rewrap(b: &[u8], t: &Tile) -> Result<Vec<u8>, String> {
    let w = wrap_of(b)?;
    let new_len = t.bytes.len();
    // the tail starts after the tile's zero padding to 4 bytes (Florio pads to 16; Blushing Beach packs the next table
    // right after it); it moves by a multiple of 16 so every alignment inside it holds
    let r4 = ((w.tile.end + 3) & !3).min(b.len());
    let tail_from = if b[w.tile.end..r4].iter().all(|&x| x == 0) { r4 } else { w.tile.end };
    let base = w.tile.at + new_len;
    let pad = (tail_from % 16 + 16 - base % 16) % 16;
    let mut out = Vec::with_capacity(b.len() + new_len);
    out.extend_from_slice(&b[..w.tile.at]);
    out.extend_from_slice(&t.bytes);
    out.resize(out.len() + pad, 0);
    let new_tail = out.len();
    out.extend_from_slice(&b[tail_from..]);
    let delta = new_tail as i64 - tail_from as i64;
    let put = |o: &mut Vec<u8>, at: usize, v: u32| o[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut out, w.data_len_at, new_len as u32);
    put(&mut out, w.size_at, new_len as u32);
    let rel = (w.params as i64 + delta - w.params_ref as i64) as u32;
    put(&mut out, w.params_ref, rel);
    let params = (w.params as i64 + delta) as usize;
    let bad = || "navmesh params: unexpected layout".to_string();
    let o = indirect(&out, field(&out, params, 0).ok_or_else(bad)?).ok_or_else(bad)?;
    for k in 0..3 {
        crate::terrain::put_f32(&mut out, o + 4 + 4 * k, t.bmin[k]);
    }
    let fw = field(&out, params, 1).ok_or_else(bad)?;
    let fh = field(&out, params, 2).ok_or_else(bad)?;
    let fp = field(&out, params, 4).ok_or_else(bad)?;
    crate::terrain::put_f32(&mut out, fw, (t.bmax.x - t.bmin.x).max(1.0));
    crate::terrain::put_f32(&mut out, fh, (t.bmax.z - t.bmin.z).max(1.0));
    put(&mut out, fp, t.polys as u32);
    // read back
    let back = wrap_of(&out)?;
    if back.tile.poly_count != t.polys || back.tile.vert_count != t.verts || out[back.tile.at..back.tile.end] != t.bytes[..] {
        return Err("navmesh rewrap: read-back differs".into());
    }
    let (org, tw, th, _, mp) = params_of(&out)?;
    if org != t.bmin || mp as usize != t.polys || tw <= 0.0 || th <= 0.0 {
        return Err("navmesh rewrap: params read-back differs".into());
    }
    Ok(out)
}

/// Checks a tile the way Detour reads it: counts and layout, convex polygons with the tile's winding, symmetric
/// neighbours, detail triangles inside each polygon's vertex range, and BV leaves that hold their polygon.
pub fn validate(b: &[u8], t: &NavTile, winding: f32) -> Result<String, String> {
    validate_axes(b, t, winding, 3)
}

/// `validate` with `axes` 2 skips the BV height check: the game's own leaves hold Recast's voxel heights, which
/// the file does not carry, so for them only x and z are compared.
pub fn validate_axes(b: &[u8], t: &NavTile, winding: f32, axes: usize) -> Result<String, String> {
    let mut leaves = vec![false; t.poly_count];
    // Detour truncates quantized bounds, so the game's leaves may sit up to one step inside their polygon
    let tol = if axes == 3 { 1e-3 } else { 1.0 + 1e-3 };
    for p in 0..t.poly_count {
        let at = t.polys_at + 32 * p;
        let n = b[at + 30] as usize;
        if !(3..=NVP).contains(&n) {
            return Err(format!("polygon {p}: {n} vertices"));
        }
        let (vs, ..) = t.poly(b, p);
        if vs.iter().any(|&v| v >= t.vert_count) {
            return Err(format!("polygon {p}: vertex out of range"));
        }
        let pts: Vec<Vec3> = vs.iter().map(|&v| t.vert(b, v)).collect();
        if !convex(&pts, winding) {
            return Err(format!("polygon {p}: not convex"));
        }
        for k in 0..n {
            let nb = u16_at(b, at + 16 + 2 * k).unwrap_or(0) as usize;
            if nb == 0 {
                continue;
            }
            if nb > t.poly_count {
                return Err(format!("polygon {p}: neighbour out of range"));
            }
            let q = nb - 1;
            let qa = t.polys_at + 32 * q;
            let back = (0..b[qa + 30] as usize).any(|j| u16_at(b, qa + 16 + 2 * j) == Some(p as u16 + 1));
            if !back {
                return Err(format!("polygon {p}: neighbour {q} does not point back"));
            }
        }
        let d = t.dmesh_at + 12 * p;
        let (tb, tn) = (u32_at(b, d + 4).unwrap_or(0) as usize, b[d + 9] as usize);
        if tn == 0 || tb + tn > t.detail_tris {
            return Err(format!("polygon {p}: bad detail mesh"));
        }
        for k in 0..tn {
            let at = t.dtris_at + 4 * (tb + k);
            if b[at..at + 3].iter().any(|&x| x as usize >= n + b[d + 8] as usize) {
                return Err(format!("polygon {p}: detail triangle index out of range"));
            }
        }
    }
    for k in 0..t.bv_nodes {
        let at = t.bv_at + 16 * k;
        let i = crate::terrain::i32_at(b, at + 12).unwrap_or(0);
        let lo: Vec<u16> = (0..3).map(|j| u16_at(b, at + 2 * j).unwrap_or(0)).collect();
        let hi: Vec<u16> = (0..3).map(|j| u16_at(b, at + 6 + 2 * j).unwrap_or(0)).collect();
        if i >= 0 && (i as usize) < t.poly_count && lo.iter().zip(&hi).all(|(a, c)| a <= c) && (hi[0] > 0 || hi[2] > 0) {
            let (vs, ..) = t.poly(b, i as usize);
            for v in vs {
                let p = (t.vert(b, v) - t.bmin) * t.quant;
                for j in (0..3).filter(|&j| axes == 3 || j != 1) {
                    if p[j] < lo[j] as f32 - tol || p[j] > hi[j] as f32 + tol {
                        return Err(format!("BV leaf {k} does not hold polygon {i}"));
                    }
                }
            }
            leaves[i as usize] = true;
        }
    }
    if let Some(p) = leaves.iter().position(|l| !l) {
        return Err(format!("polygon {p} has no BV leaf"));
    }
    Ok(format!("{} polygons, {} vertices, {} detail triangles, {} BV nodes", t.poly_count, t.vert_count, t.detail_tris, t.bv_nodes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bumpy n x n grid of triangles, 1 unit cells, plus one steep wall strip.
    fn grid(n: usize) -> Vec<[Vec3; 3]> {
        let h = |x: usize, z: usize| ((x as f32) * 0.3).sin() * 0.5 + ((z as f32) * 0.2).cos() * 0.4;
        let p = |x: usize, z: usize| Vec3::new(x as f32, h(x, z), z as f32);
        let mut t = vec![];
        for z in 0..n {
            for x in 0..n {
                t.push([p(x, z), p(x + 1, z), p(x + 1, z + 1)]);
                t.push([p(x, z), p(x + 1, z + 1), p(x, z + 1)]);
            }
        }
        // a vertical wall: dropped as too steep
        t.push([Vec3::new(0.0, 0.0, -1.0), Vec3::new(5.0, 0.0, -1.0), Vec3::new(5.0, 5.0, -1.0)]);
        t
    }

    fn tile_bytes(n: usize) -> (Vec<u8>, Tile) {
        let tp = TileParams::default();
        let t = build_tile(&grid(n), &tp).unwrap();
        (t.bytes.clone(), t)
    }

    #[test]
    fn grid_tile_reads_back_and_validates() {
        let (b, t) = tile_bytes(12);
        let tiles = find_tiles(&b);
        assert_eq!(tiles.len(), 1);
        let nt = &tiles[0];
        assert_eq!(nt.end, b.len());
        assert_eq!(nt.poly_count, t.polys);
        assert!(t.polys < 12 * 12 * 2, "triangles merge into larger polygons: {}", t.polys);
        assert_eq!(t.tris, 12 * 12 * 2, "every walkable triangle is a detail triangle; the wall is dropped");
        validate(&b, nt, -1.0).unwrap();
        // heights: the detail surface is the source surface plus the offset
        for &(x, z) in &[(3.3f32, 4.7f32), (7.5, 1.2), (10.9, 10.1)] {
            let y = nt.height_at(&b, x, z, 0.0).expect("inside the mesh");
            let src = grid(12).iter().find_map(|tr| crate::terrain::tri_height(tr[0], tr[1], tr[2], x, z)).unwrap();
            assert!((y - (src + 0.35)).abs() < 1e-3, "height {y} vs {src}");
        }
        assert!(nt.height_at(&b, -3.0, -3.0, 0.0).is_none());
    }

    #[test]
    fn every_polygon_connects_to_the_rest() {
        let (b, _) = tile_bytes(8);
        let nt = &find_tiles(&b)[0];
        let mut seen = vec![false; nt.poly_count];
        let mut stack = vec![0usize];
        while let Some(p) = stack.pop() {
            if std::mem::replace(&mut seen[p], true) {
                continue;
            }
            let at = nt.polys_at + 32 * p;
            for k in 0..b[at + 30] as usize {
                let nb = u16_at(&b, at + 16 + 2 * k).unwrap() as usize;
                if nb > 0 {
                    stack.push(nb - 1);
                }
            }
        }
        assert!(seen.iter().all(|s| *s), "one connected walkable area");
    }

    #[test]
    fn winding_follows_the_params() {
        for w in [-1.0f32, 1.0] {
            let tp = TileParams { winding: w, ..TileParams::default() };
            let t = build_tile(&grid(4), &tp).unwrap();
            let nt = &find_tiles(&t.bytes)[0];
            validate(&t.bytes, nt, w).unwrap();
            let (vs, ..) = nt.poly(&t.bytes, 0);
            let pts: Vec<Vec3> = vs.iter().map(|&v| nt.vert(&t.bytes, v)).collect();
            assert!(signed_area(&pts) * w > 0.0);
        }
    }

    /// A wrapper laid out like the game's: root { [mesh { hash, 1, params, [tile { 0, size, [bytes] }] }] } with the
    /// params table after the tile bytes.
    fn wrapper(tile: &[u8]) -> Vec<u8> {
        let mut b: Vec<u8> = vec![];
        let u32s = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        let u16s = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_le_bytes());
        u32s(&mut b, 0x10); // root at 0x10
        b.resize(0x0a, 0);
        for v in [6u16, 8, 4] {
            u16s(&mut b, v); // root vtable at 0x0a
        }
        u32s(&mut b, 6); // 0x10: root soffset
        u32s(&mut b, 4); // 0x14: field 0 -> 0x18
        u32s(&mut b, 1); // 0x18: list of 1
        u32s(&mut b, 0x10); // 0x1c -> 0x2c
        for v in [12u16, 20, 4, 8, 12, 16] {
            u16s(&mut b, v); // mesh vtable at 0x20
        }
        u32s(&mut b, 12); // 0x2c: mesh table
        u32s(&mut b, 0xdead_beef); // 0x30 hash
        u32s(&mut b, 1); // 0x34
        let params_ref = b.len();
        u32s(&mut b, 0); // 0x38 -> params (patched)
        u32s(&mut b, 4); // 0x3c -> 0x40
        u32s(&mut b, 1); // 0x40: list of 1
        u32s(&mut b, 0x10); // 0x44 -> 0x54
        u16s(&mut b, 0);
        for v in [10u16, 24, 12, 4, 8] {
            u16s(&mut b, v); // tile vtable at 0x4a
        }
        u32s(&mut b, 10); // 0x54: tile table
        u32s(&mut b, tile.len() as u32); // 0x58 size
        u32s(&mut b, 0x10); // 0x5c -> 0x6c
        u32s(&mut b, 0); // 0x60 field 0
        u32s(&mut b, 0x0001_0000);
        u32s(&mut b, 0);
        u32s(&mut b, tile.len() as u32); // 0x6c vector length
        b.extend_from_slice(tile);
        while b.len() % 16 != 0 {
            b.push(0);
        }
        // params: vtable then table { origin -> [3 floats], w, h, max tiles, max polys }
        b.extend_from_slice(&[0, 0]);
        let pvt = b.len();
        for v in [14u16, 24, 4, 8, 12, 16, 20] {
            u16s(&mut b, v);
        }
        let pt = b.len();
        u32s(&mut b, (pt - pvt) as u32);
        u32s(&mut b, 20); // origin -> pt + 4 + 20
        for v in [100.0f32, 90.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        u32s(&mut b, 1);
        u32s(&mut b, 7);
        u32s(&mut b, 3);
        for v in [-1.0f32, -2.0, -3.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        let rel = (pt - params_ref) as u32;
        b[params_ref..params_ref + 4].copy_from_slice(&rel.to_le_bytes());
        b
    }

    #[test]
    fn rewrap_replaces_the_tile_and_params() {
        let (small, _) = tile_bytes(3);
        let orig = wrapper(&small);
        assert_eq!(tile_of(&orig).unwrap().poly_count, find_tiles(&small)[0].poly_count);
        let (_, big) = tile_bytes(10);
        let out = rewrap(&orig, &big).unwrap();
        let t = tile_of(&out).unwrap();
        assert_eq!(t.poly_count, big.polys);
        let (o, w, h, tiles, polys) = params_of(&out).unwrap();
        assert_eq!(o, big.bmin);
        assert!((w - (big.bmax.x - big.bmin.x)).abs() < 1e-5 && (h - (big.bmax.z - big.bmin.z)).abs() < 1e-5);
        assert_eq!((tiles, polys as usize), (1, big.polys));
        validate(&out, &t, -1.0).unwrap();
    }
}

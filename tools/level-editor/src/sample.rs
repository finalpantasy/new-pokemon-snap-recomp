//! A sample remake made from nothing but math: a small island (ground with grass, path and sand), low-poly trees and
//! rocks, a camera rail drawn as a line, and Pokémon spawn markers, written as a glTF scene plus a project file. It
//! shows the scene conventions a modder follows and is the test input for the remake pipeline. No game data.

use glam::{Quat, Vec3};
use serde_json::json;
use std::path::Path;

/// The rail's course over the island (x, z), start to end.
const RAIL: [(f32, f32); 7] = [(30.0, 40.0), (29.0, 24.0), (26.0, 8.0), (14.0, -4.0), (0.0, -2.0), (-16.0, -6.0), (-30.0, -14.0)];

fn hill(x: f32, z: f32) -> f32 {
    let (cx, cz, r) = (0.0, 12.0, 62.0);
    let d = ((x - cx).powi(2) + (z - cz).powi(2)).sqrt() / r;
    let dome = 5.0 * (1.0 - d * d);
    let bumps = 1.6 * (x * 0.11).sin() * (z * 0.09).cos() + 0.8 * (x * 0.23 + z * 0.17).sin();
    (dome + bumps * (1.0 - d).clamp(0.0, 1.0)).max(-2.0)
}

fn rail_dist(x: f32, z: f32) -> f32 {
    RAIL.windows(2)
        .map(|w| {
            let (a, b) = (glam::Vec2::new(w[0].0, w[0].1), glam::Vec2::new(w[1].0, w[1].1));
            let p = glam::Vec2::new(x, z);
            let ab = b - a;
            let t = ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0);
            p.distance(a + ab * t)
        })
        .fold(f32::MAX, f32::min)
}

/// Ground height: the hill, flattened toward a gentle grade along the rail.
pub fn height(x: f32, z: f32) -> f32 {
    let h = hill(x, z);
    let d = rail_dist(x, z);
    let w = (1.0 - ((d - 3.0) / 6.0).clamp(0.0, 1.0)).powi(2);
    let flat = 1.0 + 0.02 * x;
    h * (1.0 - w) + flat * w
}

struct Prim {
    material: usize,
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    idx: Vec<u32>,
}

impl Prim {
    fn new(material: usize) -> Prim {
        Prim { material, pos: vec![], nrm: vec![], uv: vec![], idx: vec![] }
    }
    /// A flat-shaded triangle (own vertices).
    fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, uvs: f32) {
        let n = (b - a).cross(c - a).normalize_or_zero();
        let base = self.pos.len() as u32;
        for p in [a, b, c] {
            self.pos.push(p.to_array());
            self.nrm.push(n.to_array());
            self.uv.push([p.x / uvs, p.z / uvs + p.y / uvs]);
        }
        self.idx.extend([base, base + 1, base + 2]);
    }
}

/// A low-poly cone or prism ring between two heights.
fn ring(p: &mut Prim, r0: f32, y0: f32, r1: f32, y1: f32, n: usize) {
    for k in 0..n {
        let (a0, a1) = (k as f32 / n as f32 * std::f32::consts::TAU, (k + 1) as f32 / n as f32 * std::f32::consts::TAU);
        let c = |r: f32, y: f32, a: f32| Vec3::new(r * a.cos(), y, r * a.sin());
        if r1 > 0.0 {
            p.tri(c(r0, y0, a0), c(r1, y1, a1), c(r0, y0, a1), 1.0);
            p.tri(c(r0, y0, a0), c(r1, y1, a0), c(r1, y1, a1), 1.0);
        } else {
            p.tri(c(r0, y0, a0), Vec3::new(0.0, y1, 0.0), c(r0, y0, a1), 1.0);
        }
        // cap underneath
        p.tri(c(r0, y0, a0), c(r0, y0, a1), Vec3::new(0.0, y0, 0.0), 1.0);
    }
}

#[derive(Default)]
struct Gltf {
    bin: Vec<u8>,
    views: Vec<serde_json::Value>,
    accs: Vec<serde_json::Value>,
}

impl Gltf {
    fn view(&mut self, bytes: &[u8], target: u32) -> usize {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
        self.views.push(json!({ "buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len(), "target": target }));
        self.bin.extend_from_slice(bytes);
        self.views.len() - 1
    }
    fn floats(&mut self, data: &[f32], comps: usize, kind: &str) -> usize {
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        let v = self.view(&bytes, 34962);
        let mut a = json!({ "bufferView": v, "componentType": 5126, "count": data.len() / comps, "type": kind });
        if comps == 3 {
            let mut lo = [f32::MAX; 3];
            let mut hi = [f32::MIN; 3];
            for c in data.chunks_exact(3) {
                for k in 0..3 {
                    lo[k] = lo[k].min(c[k]);
                    hi[k] = hi[k].max(c[k]);
                }
            }
            a["min"] = json!(lo);
            a["max"] = json!(hi);
        }
        self.accs.push(a);
        self.accs.len() - 1
    }
    fn indices(&mut self, i: &[u32]) -> usize {
        let bytes: Vec<u8> = i.iter().flat_map(|v| v.to_le_bytes()).collect();
        let v = self.view(&bytes, 34963);
        self.accs.push(json!({ "bufferView": v, "componentType": 5125, "count": i.len(), "type": "SCALAR" }));
        self.accs.len() - 1
    }
    fn prim(&mut self, p: &Prim) -> serde_json::Value {
        let pos: Vec<f32> = p.pos.iter().flatten().copied().collect();
        let nrm: Vec<f32> = p.nrm.iter().flatten().copied().collect();
        let uv: Vec<f32> = p.uv.iter().flatten().copied().collect();
        let a = self.floats(&pos, 3, "VEC3");
        let b = self.floats(&nrm, 3, "VEC3");
        let c = self.floats(&uv, 2, "VEC2");
        let i = self.indices(&p.idx);
        json!({ "attributes": { "POSITION": a, "NORMAL": b, "TEXCOORD_0": c }, "indices": i, "material": p.material, "mode": 4 })
    }
}

struct Rng(u64);
impl Rng {
    fn f(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32) / (1u64 << 24) as f32
    }
}

/// Writes `island.gltf`, `island.bin` and `project.json` into `dir`. `species` are the Pokémon to place (species
/// folder names of the course, e.g. CH_007).
pub fn write(dir: &Path, species: &[&str]) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mats = ["Grass", "Path", "Sand", "Bark", "Leaves", "Rock"];
    let colors = [[0.30, 0.62, 0.25, 1.0], [0.55, 0.42, 0.28, 1.0], [0.86, 0.80, 0.58, 1.0], [0.40, 0.27, 0.16, 1.0], [0.18, 0.45, 0.16, 1.0], [0.52, 0.52, 0.50, 1.0]];
    // ground: 2-unit grid; each triangle takes grass, path (near the rail) or sand (low)
    let mut ground: Vec<Prim> = (0..3).map(Prim::new).collect();
    let (x0, z0, step, n) = (-62.0f32, -48.0f32, 2.0f32, 62usize);
    let at = |i: usize, j: usize| {
        let (x, z) = (x0 + i as f32 * step, z0 + j as f32 * step);
        Vec3::new(x, height(x, z), z)
    };
    for j in 0..n {
        for i in 0..n {
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            for t in [[a, d, c], [a, c, b]] {
                let m = (t[0] + t[1] + t[2]) / 3.0;
                let k = if rail_dist(m.x, m.z) < 2.2 { 1 } else if m.y < 0.4 { 2 } else { 0 };
                ground[k].tri(t[0], t[1], t[2], 4.0);
            }
        }
    }
    // props: one tree mesh and one rock mesh, placed by nodes
    let mut tree = vec![Prim::new(3), Prim::new(4)];
    ring(&mut tree[0], 0.35, 0.0, 0.25, 2.6, 6);
    ring(&mut tree[1], 2.0, 1.8, 0.0, 6.0, 8);
    let mut rock = vec![Prim::new(5)];
    ring(&mut rock[0], 1.4, -0.3, 0.8, 0.9, 7);
    ring(&mut rock[0], 0.8, 0.9, 0.0, 1.4, 7);
    let mut rng = Rng(17);
    let mut props: Vec<(&str, Vec3, f32, f32)> = vec![];
    let mut tries = 0;
    while props.len() < 40 && tries < 5000 {
        tries += 1;
        let (x, z) = (rng.f() * 110.0 - 55.0, rng.f() * 100.0 - 40.0);
        let d = rail_dist(x, z);
        let y = height(x, z);
        if !(5.0..22.0).contains(&d) || y < 0.8 || props.iter().any(|p| p.1.distance(Vec3::new(x, y, z)) < 5.0) {
            continue;
        }
        let kind = if props.len() % 3 == 2 { "Rock" } else { "Tree" };
        props.push((kind, Vec3::new(x, y, z), rng.f() * 360.0, 0.8 + 0.5 * rng.f()));
    }
    // binary buffer and accessors
    let mut g = Gltf::default();
    let mut meshes = vec![];
    for (name, set) in [("Ground", &ground), ("Tree", &tree), ("Rock", &rock)] {
        let prims: Vec<serde_json::Value> = set.iter().filter(|p| !p.idx.is_empty()).map(|p| g.prim(p)).collect();
        meshes.push(json!({ "name": name, "primitives": prims }));
    }
    // rail: a line strip 1 unit above the ground, densified so it follows the ground's rise and fall
    let ctrl: Vec<Vec3> = RAIL.iter().map(|&(x, z)| Vec3::new(x, 0.0, z)).collect();
    let mut rail: Vec<f32> = vec![];
    for q in crate::remake::smooth(&ctrl, 8) {
        rail.extend([q.x, height(q.x, q.z) + 1.0, q.z]);
    }
    let ra = g.floats(&rail, 3, "VEC3");
    meshes.push(json!({ "name": "Rail", "primitives": [{ "attributes": { "POSITION": ra }, "mode": 3 }] }));
    // nodes
    let mut nodes = vec![json!({ "name": "Ground", "mesh": 0 }), json!({ "name": "Rail", "mesh": 3 })];
    let mut prop_children = vec![];
    for (k, (kind, p, yaw, s)) in props.iter().enumerate() {
        let q = Quat::from_rotation_y(yaw.to_radians());
        nodes.push(json!({ "name": format!("{kind}.{k:03}"), "mesh": if *kind == "Tree" { 1 } else { 2 }, "translation": p.to_array(), "rotation": q.to_array(), "scale": [s, s, s] }));
        prop_children.push(nodes.len() - 1);
    }
    nodes.push(json!({ "name": "Props", "children": prop_children }));
    let props_root = nodes.len() - 1;
    // Pokémon: beside the rail at a few points along it, facing it
    let mut spawn_nodes = vec![];
    let picks = [(1usize, 0.5f32, 4.0f32), (2, 0.3, -4.5), (3, 0.6, 5.0), (4, 0.4, -4.0), (5, 0.5, 4.5), (5, 0.9, -5.0)];
    for (k, &(seg, t, side)) in picks.iter().enumerate() {
        if species.is_empty() {
            break;
        }
        let (a, b) = (RAIL[seg], RAIL[seg + 1]);
        let (x, z) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let dir = glam::Vec2::new(b.0 - a.0, b.1 - a.1).normalize();
        let off = glam::Vec2::new(-dir.y, dir.x) * side;
        let (sx, sz) = (x + off.x, z + off.y);
        let face = (-off).normalize();
        let q = Quat::from_rotation_y(face.x.atan2(face.y));
        let sp = species[k % species.len()];
        nodes.push(json!({ "name": format!("spawn_{sp}.{k:03}"), "translation": [sx, height(sx, sz), sz], "rotation": q.to_array() }));
        spawn_nodes.push(nodes.len() - 1);
    }
    nodes.push(json!({ "name": "Pokemon", "children": spawn_nodes }));
    let pk_root = nodes.len() - 1;
    let materials: Vec<serde_json::Value> = mats.iter().zip(colors).map(|(n, c)| json!({ "name": n, "pbrMetallicRoughness": { "baseColorFactor": c, "metallicFactor": 0.0, "roughnessFactor": 1.0 } })).collect();
    let gltf = json!({
        "asset": { "version": "2.0", "generator": "snap-course-editor sample island" },
        "scene": 0,
        "scenes": [{ "name": "Island", "nodes": [0, 1, props_root, pk_root] }],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        "accessors": g.accs,
        "bufferViews": g.views,
        "buffers": [{ "uri": "island.bin", "byteLength": g.bin.len() }],
    });
    std::fs::write(dir.join("island.bin"), &g.bin).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("island.gltf"), serde_json::to_string_pretty(&gltf).unwrap()).map_err(|e| e.to_string())?;
    let project = crate::remake::Project {
        pack: "sample-island".into(),
        scene: Some("island.gltf".into()),
        ground: Some(crate::remake::Layer {
            template: "SM_ENV_001_1_Ground".into(),
            materials: vec![("Grass".into(), "MI_ENV_001_1_Ground_groundD".into()), ("Path".into(), "MI_ENV_001_1_Ground_groundB".into()), ("Sand".into(), "MI_ENV_001_1_Ground_groundC".into())],
            default_material: None,
        }),
        props: Some(crate::remake::Layer {
            template: "SM_ENV_001_1_Rock2".into(),
            materials: vec![("Bark".into(), "MI_ENV_001_1_TreeA_com_barkA".into()), ("Leaves".into(), "MI_ENV_001_1_Hedge_hedgeA".into()), ("Rock".into(), "MI_ENV_001_1_Rock2_rock_bigA".into())],
            default_material: None,
        }),
        ..crate::remake::Project::default()
    };
    project.save(&dir.join("project.json"))?;
    let gt: usize = ground.iter().map(|p| p.idx.len() / 3).sum();
    Ok(format!(
        "wrote {} (ground {gt} triangles, {} props, {} Pokémon markers, rail {:.1} units) and project.json",
        dir.join("island.gltf").display(),
        props.len(),
        spawn_nodes.len(),
        rail.chunks_exact(3).collect::<Vec<_>>().windows(2).map(|w| Vec3::from_slice(w[0]).distance(Vec3::from_slice(w[1]))).sum::<f32>()
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn sample_scene_loads_with_every_role() {
        use crate::remake::{role, scene_rail, scene_spawns, Role};
        let dir = std::env::temp_dir().join(format!("le_sample_{}", std::process::id()));
        super::write(&dir, &["CH_007", "CH_016"]).unwrap();
        let nodes = crate::import::load_scene(&dir.join("island.gltf")).unwrap();
        let ground: Vec<_> = nodes.iter().filter(|n| role(n) == Role::Ground).collect();
        assert_eq!(ground.len(), 1);
        assert_eq!(ground[0].parts.len(), 3, "grass, path and sand");
        let props = nodes.iter().filter(|n| role(n) == Role::Prop && !n.parts.is_empty()).count();
        assert!(props >= 30, "{props} props");
        let rail = scene_rail(&nodes).unwrap();
        assert_eq!(rail.len(), 6 * 8 + 1);
        let sp = scene_spawns(&nodes);
        assert_eq!(sp.len(), 6);
        assert!(sp.iter().all(|s| s.0 == "CH_007" || s.0 == "CH_016"));
        // a tree node's transform moves its mesh
        let t = nodes.iter().find(|n| n.name.starts_with("Tree")).unwrap();
        let p = t.parts.values().next().unwrap().positions[0];
        assert!(glam::Vec3::from(p).distance(t.world.transform_point3(glam::Vec3::ZERO)) < 10.0);
        let p = crate::remake::Project::load(&dir.join("project.json")).unwrap();
        assert_eq!(p.scene.as_deref(), Some(std::path::Path::new("island.gltf")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

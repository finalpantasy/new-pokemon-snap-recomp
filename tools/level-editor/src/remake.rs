//! Course remake: one project file and one glTF scene replace a course leg's ground, scenery, camera rail and
//! Pokémon, written as a mod pack. A remake uses an existing course slot (for example Florio, `LC_001_A`); a new
//! course ID needs loader work that does not exist yet.
//!
//! This module is the plain data side, testable without game files:
//! - `Project`: the project file (JSON, paths relative to it), load and save;
//! - scene roles by node name: `ground*`/`terrain*` (the new ground), `rail*` (the camera rail: a line strip, or
//!   empties ordered by name), `spawn_CH_nnn*` (an empty where a Pokémon of species `CH_nnn` stands), names starting
//!   with `ignore` or `_` (skipped), everything else with triangles (scenery props); a node without a role of its
//!   own takes its nearest named ancestor's;
//! - `fit_rail`: a drawn rail laid onto the course's rail parts, keeping each part's point count and each edge's
//!   share of the length, so the game's per-edge event records fire at the same share of the ride;
//! - `Heights`: ground height queries over the new ground's triangles.
//!
//! `app::remake` runs a project on a loaded course.

use crate::import::SceneNode;
use glam::{Mat4, Vec3};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const FORMAT: &str = "snap-course-editor-project";
pub const VERSION: u64 = 1;

/// Game materials for one group of imported geometry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layer {
    /// model group of the course whose vertex layout and lighting the new model copies
    pub template: String,
    /// source material name -> game material (`MI_*`)
    pub materials: Vec<(String, String)>,
    /// game material for source materials not listed
    pub default_material: Option<String>,
}

impl Layer {
    /// The importer's material list: `source=MI_x` pairs for every source material, in the given order.
    pub fn assign(&self, sources: &[String]) -> Result<Vec<String>, String> {
        sources
            .iter()
            .map(|s| {
                self.materials
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(s))
                    .map(|(_, m)| m.clone())
                    .or_else(|| self.default_material.clone())
                    .map(|m| format!("{s}={m}"))
                    .ok_or_else(|| format!("no game material for source material {s} (add it to \"materials\" or set \"default_material\")"))
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpawnSpec {
    /// species folder name, e.g. `CH_007`; the first spawn of that species with its own spawn point is copied
    pub species: String,
    /// or an explicit source spawn `level:index` (as in the editor's Pokémon list)
    pub from: Option<(usize, usize)>,
    pub at: Vec3,
    /// heading in degrees; none = face the rail
    pub yaw: Option<f32>,
    /// put the Pokémon on the new ground under `at` (plus the source's own height above its ground, for flyers)
    pub on_ground: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RailSpec {
    /// rail points as drawn (world space); empty = take the scene's rail
    pub points: Vec<Vec3>,
    /// smooth the drawn points (Catmull-Rom) before fitting
    pub smooth: bool,
    /// put every point this high above the new ground (none = keep the drawn heights)
    pub above_ground: Option<f32>,
}

impl Default for RailSpec {
    fn default() -> Self {
        RailSpec { points: vec![], smooth: true, above_ground: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    /// folder of the project file; relative paths start here
    pub dir: PathBuf,
    pub course: String,
    pub leg: u32,
    pub pack: String,
    pub scene: Option<PathBuf>,
    /// hide the course's own ground, scenery and water and sink its Pokémon (sky and backdrops stay)
    pub replace_course: bool,
    /// model names (substrings) that stay when replacing
    pub keep: Vec<String>,
    pub ground: Option<Layer>,
    pub props: Option<Layer>,
    pub rail: RailSpec,
    pub spawns: Vec<SpawnSpec>,
    /// steepest walkable ground in degrees, for the new navmesh
    pub max_slope: f32,
    /// ride speed factor for this course (pack.json "rail_speed"; 0.5 to 2.0), None: the game's own speed
    pub rail_speed: Option<f32>,
    /// spots (x, z, radius) where the course's own scenery is deleted (with replace_course off: keep the rest)
    pub delete: Vec<[f32; 3]>,
}

impl Default for Project {
    fn default() -> Self {
        Project {
            dir: PathBuf::from("."),
            course: "LC_001_A".into(),
            leg: 1,
            pack: "course-remake".into(),
            scene: None,
            replace_course: true,
            keep: vec![],
            ground: None,
            props: None,
            rail: RailSpec::default(),
            spawns: vec![],
            max_slope: 45.0,
            rail_speed: None,
            delete: vec![],
        }
    }
}

fn v3(v: &Value) -> Result<Vec3, String> {
    let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| format!("a position [x, y, z] expected, found {v}"))?;
    let f = |i: usize| a[i].as_f64().map(|x| x as f32).ok_or_else(|| format!("a number expected, found {}", a[i]));
    Ok(Vec3::new(f(0)?, f(1)?, f(2)?))
}

fn layer(v: Option<&Value>) -> Result<Option<Layer>, String> {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Ok(None) };
    let template = v.get("template").and_then(Value::as_str).ok_or("a layer needs \"template\" (a model group of the course)")?.to_string();
    let mut materials = vec![];
    if let Some(m) = v.get("materials") {
        let m = m.as_object().ok_or("\"materials\" maps source material names to game materials")?;
        for (k, x) in m {
            materials.push((k.clone(), x.as_str().ok_or("game material names are strings")?.to_string()));
        }
    }
    let default_material = v.get("default_material").and_then(Value::as_str).map(str::to_string);
    Ok(Some(Layer { template, materials, default_material }))
}

fn layer_json(l: &Layer) -> Value {
    let mut m = Map::new();
    for (k, v) in &l.materials {
        m.insert(k.clone(), json!(v));
    }
    let mut o = json!({ "template": l.template, "materials": Value::Object(m) });
    if let Some(d) = &l.default_material {
        o["default_material"] = json!(d);
    }
    o
}

fn parse_li(s: &str) -> Option<(usize, usize)> {
    let (a, b) = s.split_once(':')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

impl Project {
    pub fn load(path: &Path) -> Result<Project, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut p = Project::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        p.dir = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        Ok(p)
    }

    pub fn parse(text: &str) -> Result<Project, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
        if v.get("format").and_then(Value::as_str) != Some(FORMAT) {
            return Err(format!("not a project file (\"format\" must be \"{FORMAT}\")"));
        }
        let ver = v.get("version").and_then(Value::as_u64).unwrap_or(0);
        if ver != VERSION {
            return Err(format!("project version {ver}; this editor reads version {VERSION}"));
        }
        let d = Project::default();
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let mut rail = RailSpec::default();
        if let Some(r) = v.get("rail").filter(|r| !r.is_null()) {
            if let Some(pts) = r.get("points").and_then(Value::as_array) {
                rail.points = pts.iter().map(v3).collect::<Result<_, _>>()?;
            }
            rail.smooth = r.get("smooth").and_then(Value::as_bool).unwrap_or(true);
            rail.above_ground = r.get("above_ground").and_then(Value::as_f64).map(|x| x as f32);
        }
        let mut spawns = vec![];
        for sp in v.get("spawns").and_then(Value::as_array).into_iter().flatten() {
            spawns.push(SpawnSpec {
                species: sp.get("species").and_then(Value::as_str).unwrap_or("").to_string(),
                from: sp.get("from").and_then(Value::as_str).and_then(parse_li),
                at: v3(sp.get("at").ok_or("a spawn needs \"at\"")?)?,
                yaw: sp.get("yaw").and_then(Value::as_f64).map(|x| x as f32),
                on_ground: sp.get("on_ground").and_then(Value::as_bool).unwrap_or(true),
            });
            if spawns.last().is_some_and(|s: &SpawnSpec| s.species.is_empty() && s.from.is_none()) {
                return Err("a spawn needs \"species\" (CH_nnn) or \"from\" (level:index)".into());
            }
        }
        Ok(Project {
            dir: d.dir,
            course: s("course").unwrap_or(d.course),
            leg: v.get("leg").and_then(Value::as_u64).map(|x| x as u32).unwrap_or(d.leg),
            pack: s("pack").unwrap_or(d.pack),
            scene: s("scene").map(PathBuf::from),
            replace_course: v.get("replace_course").and_then(Value::as_bool).unwrap_or(true),
            keep: v.get("keep").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            ground: layer(v.get("ground"))?,
            props: layer(v.get("props"))?,
            rail,
            spawns,
            max_slope: v.get("max_slope").and_then(Value::as_f64).map(|x| x as f32).unwrap_or(d.max_slope),
            rail_speed: v.get("rail_speed").and_then(Value::as_f64).map(|x| crate::edit::clamp_rail_speed(x as f32)),
            delete: match v.get("delete") {
                None => vec![],
                Some(a) => a
                    .as_array()
                    .ok_or("\"delete\" is a list of [x, z, radius]")?
                    .iter()
                    .map(|e| {
                        let f: Vec<f32> = e.as_array().map(|a| a.iter().filter_map(Value::as_f64).map(|x| x as f32).collect()).unwrap_or_default();
                        match f[..] {
                            [x, z] => Ok([x, z, 3.0]),
                            [x, z, r] if r > 0.0 => Ok([x, z, r]),
                            _ => Err(format!("\"delete\": [x, z, radius] expected, found {e}")),
                        }
                    })
                    .collect::<Result<_, String>>()?,
            },
        })
    }

    pub fn to_json(&self) -> String {
        let p3 = |v: Vec3| json!([v.x, v.y, v.z]);
        let mut o = json!({
            "format": FORMAT,
            "version": VERSION,
            "course": self.course,
            "leg": self.leg,
            "pack": self.pack,
            "replace_course": self.replace_course,
            "max_slope": self.max_slope,
        });
        if let Some(f) = self.rail_speed {
            o["rail_speed"] = json!(f);
        }
        if let Some(s) = &self.scene {
            o["scene"] = json!(s.to_string_lossy().replace('\\', "/"));
        }
        if !self.keep.is_empty() {
            o["keep"] = json!(self.keep);
        }
        if !self.delete.is_empty() {
            o["delete"] = json!(self.delete);
        }
        if let Some(l) = &self.ground {
            o["ground"] = layer_json(l);
        }
        if let Some(l) = &self.props {
            o["props"] = layer_json(l);
        }
        let mut r = json!({ "smooth": self.rail.smooth, "points": self.rail.points.iter().map(|p| p3(*p)).collect::<Vec<_>>() });
        if let Some(h) = self.rail.above_ground {
            r["above_ground"] = json!(h);
        }
        o["rail"] = r;
        o["spawns"] = Value::Array(
            self.spawns
                .iter()
                .map(|s| {
                    let mut x = json!({ "species": s.species, "at": p3(s.at), "on_ground": s.on_ground });
                    if let Some(y) = s.yaw {
                        x["yaw"] = json!(y);
                    }
                    if let Some((l, i)) = s.from {
                        x["from"] = json!(format!("{l}:{i}"));
                    }
                    x
                })
                .collect(),
        );
        serde_json::to_string_pretty(&o).unwrap_or_default() + "\n"
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        std::fs::write(path, self.to_json()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// A path from the project file, relative to the project's folder.
    pub fn resolve(&self, p: &Path) -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.dir.join(p)
        }
    }
}

/// What a scene node becomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Ground,
    Rail,
    /// species folder name, e.g. `CH_007`
    Spawn(String),
    Prop,
    Skip,
}

fn role_of_name(n: &str) -> Option<Role> {
    let l = n.to_ascii_lowercase();
    if l.starts_with("ignore") || l.starts_with('_') {
        return Some(Role::Skip);
    }
    if l.starts_with("ground") || l.starts_with("terrain") {
        return Some(Role::Ground);
    }
    if l.starts_with("rail") {
        return Some(Role::Rail);
    }
    if let Some(rest) = l.strip_prefix("spawn_") {
        let sp: String = rest.chars().take(6).collect();
        if sp.len() == 6 && sp.starts_with("ch_") && sp[3..].chars().all(|c| c.is_ascii_digit()) {
            return Some(Role::Spawn(sp.to_ascii_uppercase()));
        }
        return Some(Role::Skip);
    }
    if l.starts_with("prop") || l.starts_with("scenery") {
        return Some(Role::Prop);
    }
    None
}

/// A node's role: its own name's, else its nearest ancestor's, else Prop.
pub fn role(n: &SceneNode) -> Role {
    std::iter::once(&n.name).chain(n.ancestors.iter().rev()).find_map(|x| role_of_name(x)).unwrap_or(Role::Prop)
}

/// Natural order of names, so `rail.2` comes before `rail.10`.
fn natural_key(s: &str) -> Vec<(String, u64)> {
    let mut out = vec![];
    let mut text = String::new();
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            if !num.is_empty() {
                out.push((std::mem::take(&mut text), num.parse().unwrap_or(0)));
                num.clear();
            }
            text.push(c.to_ascii_lowercase());
        }
    }
    out.push((text, num.parse().unwrap_or(0)));
    out
}

/// Chains line segments into one polyline, starting at an end (a point used once). Errors when the lines branch
/// or break.
pub fn chain_lines(segs: &[[Vec3; 2]]) -> Result<Vec<Vec3>, String> {
    if segs.is_empty() {
        return Ok(vec![]);
    }
    let key = |v: Vec3| ((v.x * 1000.0).round() as i64, (v.y * 1000.0).round() as i64, (v.z * 1000.0).round() as i64);
    let mut adj: std::collections::HashMap<(i64, i64, i64), Vec<usize>> = std::collections::HashMap::new();
    for (i, s) in segs.iter().enumerate() {
        adj.entry(key(s[0])).or_default().push(i);
        adj.entry(key(s[1])).or_default().push(i);
    }
    if adj.values().any(|v| v.len() > 2) {
        return Err("the rail line branches; draw one line from start to end".into());
    }
    // start at an end; a closed loop starts at the first segment
    let start = segs.iter().flat_map(|s| s.iter()).find(|p| adj[&key(**p)].len() == 1).copied().unwrap_or(segs[0][0]);
    let mut out = vec![start];
    let mut used = vec![false; segs.len()];
    let mut at = start;
    loop {
        let Some(&i) = adj[&key(at)].iter().find(|&&i| !used[i]) else { break };
        used[i] = true;
        at = if key(segs[i][0]) == key(at) { segs[i][1] } else { segs[i][0] };
        out.push(at);
    }
    if used.iter().any(|u| !u) {
        return Err("the rail line has gaps; draw one connected line".into());
    }
    Ok(out)
}

/// The rail of a scene: line segments of rail nodes, chained; else the positions of rail empties in name order.
pub fn scene_rail(nodes: &[SceneNode]) -> Result<Vec<Vec3>, String> {
    let rails: Vec<&SceneNode> = nodes.iter().filter(|n| role(n) == Role::Rail).collect();
    let segs: Vec<[Vec3; 2]> = rails.iter().flat_map(|n| n.lines.iter().copied()).collect();
    if !segs.is_empty() {
        return chain_lines(&segs);
    }
    let mut empties: Vec<&SceneNode> = rails.into_iter().filter(|n| n.parts.is_empty()).collect();
    empties.sort_by_key(|n| natural_key(&n.name));
    Ok(empties.iter().filter(|n| role_of_name(&n.name) == Some(Role::Rail)).map(|n| n.world.transform_point3(Vec3::ZERO)).collect())
}

/// Spawn empties of a scene: (species, position, heading in degrees from the node's rotation).
pub fn scene_spawns(nodes: &[SceneNode]) -> Vec<(String, Vec3, f32)> {
    nodes
        .iter()
        .filter_map(|n| match role_of_name(&n.name) {
            Some(Role::Spawn(s)) => {
                let p = n.world.transform_point3(Vec3::ZERO);
                let f = n.world.transform_vector3(Vec3::Z);
                Some((s, p, f.x.atan2(f.z).to_degrees()))
            }
            _ => None,
        })
        .collect()
}

/// Catmull-Rom through the points, `per` samples per span (end points kept).
pub fn smooth(p: &[Vec3], per: usize) -> Vec<Vec3> {
    if p.len() < 3 || per < 2 {
        return p.to_vec();
    }
    let at = |i: isize| p[i.clamp(0, p.len() as isize - 1) as usize];
    let mut out = vec![];
    for i in 0..p.len() - 1 {
        let (p0, p1, p2, p3) = (at(i as isize - 1), at(i as isize), at(i as isize + 1), at(i as isize + 2));
        for k in 0..per {
            let t = k as f32 / per as f32;
            let (t2, t3) = (t * t, t * t * t);
            out.push(0.5 * ((2.0 * p1) + (p2 - p0) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (3.0 * p1 - p0 - 3.0 * p2 + p3) * t3));
        }
    }
    out.push(*p.last().unwrap());
    out
}

fn poly_len(p: &[Vec3]) -> f32 {
    p.windows(2).map(|w| w[0].distance(w[1])).sum()
}

/// The point at distance `d` along the polyline.
fn point_at(p: &[Vec3], d: f32) -> Vec3 {
    let mut left = d.max(0.0);
    for w in p.windows(2) {
        let l = w[0].distance(w[1]);
        if left <= l && l > 0.0 {
            return w[0].lerp(w[1], left / l);
        }
        left -= l;
    }
    *p.last().unwrap()
}

/// Lays a drawn rail onto the course's rail parts. Every part keeps its point count; each original point keeps its
/// share of the whole rail's length (so the parts still join, and each edge's events fire at the same share of the
/// ride). Returns the new points per part.
pub fn fit_rail(drawn: &[Vec3], parts: &[Vec<Vec3>]) -> Result<Vec<Vec<Vec3>>, String> {
    if drawn.len() < 2 {
        return Err("a rail needs at least two points".into());
    }
    let total_new = poly_len(drawn);
    if total_new < 1.0 {
        return Err("the drawn rail is shorter than one unit".into());
    }
    let lens: Vec<f32> = parts.iter().map(|s| poly_len(s)).collect();
    let total: f32 = lens.iter().sum();
    if total <= 0.0 {
        return Err("the course's rail has no length".into());
    }
    let mut out = vec![];
    let mut base = 0.0;
    for (s, seg) in parts.iter().enumerate() {
        let mut acc = 0.0;
        let mut pts = vec![];
        for (i, _) in seg.iter().enumerate() {
            if i > 0 {
                acc += seg[i - 1].distance(seg[i]);
            }
            pts.push(point_at(drawn, (base + acc) / total * total_new));
        }
        base += lens[s];
        out.push(pts);
    }
    Ok(out)
}

/// Ground height queries over a triangle soup (a 4-unit grid of triangle lists).
pub struct Heights {
    tris: Vec<[Vec3; 3]>,
    cell: f32,
    min: (f32, f32),
    dims: (usize, usize),
    grid: Vec<Vec<u32>>,
}

impl Heights {
    pub fn new(tris: Vec<[Vec3; 3]>) -> Heights {
        let cell = 4.0;
        let (mut lo, mut hi) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        for t in &tris {
            for p in t {
                lo = (lo.0.min(p.x), lo.1.min(p.z));
                hi = (hi.0.max(p.x), hi.1.max(p.z));
            }
        }
        if tris.is_empty() {
            return Heights { tris, cell, min: (0.0, 0.0), dims: (0, 0), grid: vec![] };
        }
        let dims = (((hi.0 - lo.0) / cell) as usize + 1, ((hi.1 - lo.1) / cell) as usize + 1);
        let mut grid = vec![vec![]; dims.0 * dims.1];
        for (i, t) in tris.iter().enumerate() {
            let (x0, x1) = (t.iter().map(|p| p.x).fold(f32::MAX, f32::min), t.iter().map(|p| p.x).fold(f32::MIN, f32::max));
            let (z0, z1) = (t.iter().map(|p| p.z).fold(f32::MAX, f32::min), t.iter().map(|p| p.z).fold(f32::MIN, f32::max));
            for gz in ((z0 - lo.1) / cell) as usize..=((z1 - lo.1) / cell) as usize {
                for gx in ((x0 - lo.0) / cell) as usize..=((x1 - lo.0) / cell) as usize {
                    if gx < dims.0 && gz < dims.1 {
                        grid[gz * dims.0 + gx].push(i as u32);
                    }
                }
            }
        }
        Heights { tris, cell, min: lo, dims, grid }
    }

    /// Highest ground at (x, z), if any triangle covers it.
    pub fn at(&self, x: f32, z: f32) -> Option<f32> {
        if self.dims.0 == 0 {
            return None;
        }
        let gx = ((x - self.min.0) / self.cell).floor();
        let gz = ((z - self.min.1) / self.cell).floor();
        if gx < 0.0 || gz < 0.0 || gx as usize >= self.dims.0 || gz as usize >= self.dims.1 {
            return None;
        }
        self.grid[gz as usize * self.dims.0 + gx as usize]
            .iter()
            .filter_map(|&i| {
                let t = &self.tris[i as usize];
                crate::terrain::tri_height(t[0], t[1], t[2], x, z)
            })
            .reduce(f32::max)
    }

    pub fn tris(&self) -> &[[Vec3; 3]] {
        &self.tris
    }
}

/// World triangles of scene nodes' parts.
pub fn world_tris<'a>(nodes: impl IntoIterator<Item = &'a SceneNode>) -> Vec<[Vec3; 3]> {
    let mut out = vec![];
    for n in nodes {
        for p in n.parts.values() {
            for t in p.indices.chunks_exact(3) {
                out.push([0, 1, 2].map(|k| Vec3::from(p.positions[t[k] as usize])));
            }
        }
    }
    out
}

/// Transforms triangles (world to a ground model's space).
pub fn to_space(tris: &[[Vec3; 3]], m: Mat4) -> Vec<[Vec3; 3]> {
    tris.iter().map(|t| t.map(|v| m.transform_point3(v))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::Part;

    fn node(name: &str, anc: &[&str]) -> SceneNode {
        SceneNode { name: name.into(), ancestors: anc.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn roles_follow_names_and_ancestors() {
        assert_eq!(role(&node("Terrain", &[])), Role::Ground);
        assert_eq!(role(&node("mesh12", &["Island", "Ground_main"])), Role::Ground);
        assert_eq!(role(&node("Rail", &[])), Role::Rail);
        assert_eq!(role(&node("spawn_CH_016.003", &[])), Role::Spawn("CH_016".into()));
        assert_eq!(role(&node("spawn_pidgey", &[])), Role::Skip);
        assert_eq!(role(&node("Tree.004", &["Props"])), Role::Prop);
        assert_eq!(role(&node("Rock", &[])), Role::Prop);
        assert_eq!(role(&node("_hidden", &["Ground"])), Role::Skip);
    }

    #[test]
    fn rail_empties_sort_naturally_and_lines_chain() {
        let mut ns = vec![];
        for (k, x) in [(10, 3.0), (2, 1.0), (1, 0.0), (3, 2.0)] {
            let mut n = node(&format!("rail.{k}"), &[]);
            n.world = Mat4::from_translation(Vec3::new(x, 0.0, 0.0));
            ns.push(n);
        }
        let r = scene_rail(&ns).unwrap();
        assert_eq!(r.iter().map(|p| p.x).collect::<Vec<_>>(), vec![0.0, 1.0, 2.0, 3.0]);
        let a = Vec3::ZERO;
        let b = Vec3::X;
        let c = Vec3::new(1.0, 0.0, 1.0);
        let d = Vec3::new(2.0, 0.0, 1.0);
        let chained = chain_lines(&[[c, b], [d, c], [a, b]]).unwrap();
        assert!(chained == vec![a, b, c, d] || chained == vec![d, c, b, a]);
        assert!(chain_lines(&[[a, b], [b, c], [b, d]]).is_err());
        assert!(chain_lines(&[[a, b], [c, d]]).is_err());
    }

    #[test]
    fn fitted_rail_keeps_counts_joints_and_edge_shares() {
        let parts = vec![
            vec![Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), Vec3::new(4.0, 0.0, 0.0), Vec3::new(6.0, 0.0, 0.0)],
            vec![Vec3::new(6.0, 0.0, 0.0), Vec3::new(8.0, 0.0, 0.0)],
        ];
        let drawn = vec![Vec3::ZERO, Vec3::new(0.0, 0.0, 10.0), Vec3::new(10.0, 0.0, 10.0)];
        let f = fit_rail(&drawn, &parts).unwrap();
        assert_eq!(f.iter().map(Vec::len).collect::<Vec<_>>(), vec![4, 2]);
        assert_eq!(f[0][3], f[1][0], "parts still join");
        assert_eq!(f[0][0], drawn[0]);
        assert!(f[1][1].distance(drawn[2]) < 1e-4, "the rail ends where the drawing ends");
        // edge 1 is 3 of 8 units of the original, so 7.5 of 20 units of the new one
        assert!((f[0][1].distance(f[0][2]) - 7.5).abs() < 1e-3 || (poly_len(&[f[0][1], drawn[1], f[0][2]]) - 7.5).abs() < 1e-3);
        assert!(fit_rail(&[Vec3::ZERO], &parts).is_err());
    }

    #[test]
    fn smoothing_passes_through_the_points() {
        let p = vec![Vec3::ZERO, Vec3::new(5.0, 0.0, 0.0), Vec3::new(5.0, 0.0, 5.0), Vec3::new(10.0, 0.0, 5.0)];
        let s = smooth(&p, 8);
        assert_eq!(s.len(), 3 * 8 + 1);
        for (i, q) in p.iter().enumerate() {
            assert!(s[i * 8].distance(*q) < 1e-5);
        }
    }

    #[test]
    fn project_round_trips() {
        let p = Project {
            scene: Some(PathBuf::from("island.gltf")),
            ground: Some(Layer { template: "SM_ENV_001_1_Ground".into(), materials: vec![("Grass".into(), "MI_a".into())], default_material: Some("MI_b".into()) }),
            rail: RailSpec { points: vec![Vec3::ZERO, Vec3::ONE], smooth: false, above_ground: Some(1.0) },
            spawns: vec![SpawnSpec { species: "CH_007".into(), from: Some((1, 5)), at: Vec3::new(1.0, 2.0, 3.0), yaw: Some(90.0), on_ground: true }],
            delete: vec![[12.0, -4.5, 3.0]],
            ..Project::default()
        };
        let back = Project::parse(&p.to_json()).unwrap();
        assert_eq!(back, p);
        assert!(Project::parse("{\"format\": \"x\"}").is_err());
        let mut j: Value = serde_json::from_str(&p.to_json()).unwrap();
        j["delete"] = json!([[12.0]]);
        assert!(Project::parse(&j.to_string()).is_err());
        let l = p.ground.unwrap();
        assert_eq!(l.assign(&["grass".into(), "Sand".into()]).unwrap(), vec!["grass=MI_a", "Sand=MI_b"]);
    }

    #[test]
    fn heights_find_the_top_surface() {
        let t = vec![[Vec3::new(0.0, 1.0, 0.0), Vec3::new(10.0, 1.0, 0.0), Vec3::new(0.0, 1.0, 10.0)], [Vec3::new(0.0, 3.0, 0.0), Vec3::new(10.0, 3.0, 0.0), Vec3::new(0.0, 3.0, 10.0)]];
        let h = Heights::new(t);
        assert_eq!(h.at(2.0, 2.0), Some(3.0));
        assert_eq!(h.at(9.0, 9.0), None);
        let mut n = node("Ground", &[]);
        n.parts.insert("a".into(), Part { positions: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], indices: vec![0, 1, 2], ..Default::default() });
        assert_eq!(world_tris([&n]).len(), 1);
    }
}

//! Runs a course remake project (`crate::remake::Project`) on the editor: opens the leg, lays the new rail, sinks the
//! course's own Pokémon and places the project's, exports the levels, then hides the course's own ground and
//! scenery, imports the new ground and props as models, and writes the ground collision and a navmesh built from the
//! new ground into the same mod pack.

use super::*;
use crate::import::SceneNode;
use crate::remake::{self, Project, Role};
use crate::{hide, import, import_pack, navgen, seafill, terrain};
use glam::Vec3;
use std::path::Path;

/// Backdrop objects this close to the new rail (ground-plane units) are hidden with the rest of the old course.
const NEAR_BACKDROP: f32 = 40.0;

/// A sea or water object is hidden with the old course when more than this share of the new ground under it lies below
/// its top (it would flood the island rather than surround it).
const WATER_OVER_GROUND: f32 = 0.25;

/// Sea and water meshes by name: a `_`-separated word sea, ocean, water or waves, with the suffixes the courses use
/// (Sea1, SeaB, SeaObj, WaterA, All_water), but not sea rocks, sea plants, seaweed or waterfalls.
fn is_water_name(n: &str) -> bool {
    n.to_ascii_lowercase().split(['_', '.']).any(|w| {
        let sea = w.strip_prefix("sea").is_some_and(|r| r.is_empty() || r == "obj" || r.len() == 1);
        let water = w.strip_prefix("water").is_some_and(|r| !r.starts_with("fall"));
        sea || water || matches!(w, "ocean" | "wave" | "waves")
    })
}

/// Indexed vertices for a triangle soup (welded at 1 mm).
fn weld(tris: &[[Vec3; 3]]) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let mut map: std::collections::HashMap<(i64, i64, i64), u32> = std::collections::HashMap::new();
    let mut verts = vec![];
    let mut out = vec![];
    for t in tris {
        let ids = t.map(|v| {
            let k = ((v.x * 1000.0).round() as i64, (v.y * 1000.0).round() as i64, (v.z * 1000.0).round() as i64);
            *map.entry(k).or_insert_with(|| {
                verts.push(v);
                (verts.len() - 1) as u32
            })
        });
        if ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2] {
            out.push(ids);
        }
    }
    (verts, out)
}

impl EditorApp {
    /// Builds a remake project into the mod pack `<root>/<project.pack>`. Returns the report.
    pub fn build_remake(&mut self, p: &Project, root: &Path) -> Result<String, String> {
        let mut rep: Vec<String> = vec![];
        self.open(&p.course, p.leg)?;
        self.ensure_ground();
        if let Some(c) = self.loaded.as_mut() {
            c.rail_speed = p.rail_speed.map(crate::edit::clamp_rail_speed).unwrap_or(1.0);
        }
        self.pack_name = p.pack.clone();
        let key = Some("course remake");
        let label = "Course remake".to_string();

        // the scene
        let nodes: Vec<SceneNode> = match &p.scene {
            Some(s) => import::load_scene(&p.resolve(s))?,
            None => vec![],
        };
        let with_role = |r: Role| -> Vec<&SceneNode> { nodes.iter().filter(|n| remake::role(n) == r && !n.parts.is_empty()).collect() };
        let ground_nodes = with_role(Role::Ground);
        let prop_nodes = with_role(Role::Prop);
        let ground_tris = remake::world_tris(ground_nodes.iter().copied());
        let prop_tris = remake::world_tris(prop_nodes.iter().copied());
        let heights = remake::Heights::new(ground_tris.clone());
        if p.replace_course && (ground_tris.is_empty() || p.ground.is_none()) {
            return Err("replace_course needs a ground: a node named Ground or Terrain in the scene and a \"ground\" layer in the project".into());
        }
        rep.push(format!(
            "scene: {} nodes; ground {} triangles from {} node(s), props {} triangles from {} node(s)",
            nodes.len(),
            ground_tris.len(),
            ground_nodes.len(),
            prop_tris.len(),
            prop_nodes.len()
        ));

        // 1. rail
        let drawn = if p.rail.points.len() >= 2 { p.rail.points.clone() } else { remake::scene_rail(&nodes)? };
        if drawn.len() >= 2 {
            let mut d = if p.rail.smooth { remake::smooth(&drawn, 6) } else { drawn.clone() };
            if let Some(h) = p.rail.above_ground {
                for q in &mut d {
                    if let Some(y) = heights.at(q.x, q.z) {
                        q.y = y + h;
                    }
                }
            }
            let c = self.loaded.as_ref().ok_or("no course loaded")?;
            let (l, pi) = edit::rail_ref(c).ok_or("this course has no rail")?;
            let parts: Vec<Vec<Vec3>> = c.levels[l].paths[pi].segments.iter().map(|s| s.iter().map(|q| Vec3::from(*q)).collect()).collect();
            let fitted = remake::fit_rail(&d, &parts)?;
            for (s, pts) in fitted.iter().enumerate() {
                let c = self.loaded.as_ref().unwrap();
                let w = edit::set_rail_part(c, s, pts)?;
                self.apply(label.clone(), key, Ok(w));
            }
            let c = self.loaded.as_ref().unwrap();
            let st = edit::rail_stats(c).ok_or("no rail")?;
            let sharp: Vec<String> = st.sharp.iter().map(|(s, i, t, _)| format!("part {s} point {i} turns {t:.0} degrees")).collect();
            rep.push(format!(
                "rail: {} drawn points -> parts of {:?} points; {} ({:.0} s at {:.2} units/s){}",
                drawn.len(),
                parts.iter().map(Vec::len).collect::<Vec<_>>(),
                st.summary(),
                st.seconds(),
                edit::RAIL_SPEED * st.speed,
                if sharp.is_empty() { String::new() } else { format!("; sharp turns: {}", sharp.join(", ")) }
            ));
        } else if p.replace_course {
            rep.push("rail: none in the project or scene; the course's own rail stays (it may run through the new ground)".into());
        }

        // 2. Pokémon: sources (and their height above their ground) first, then sink the course's own, then copies
        let c = self.loaded.as_ref().unwrap();
        let sources = Self::species_sources(c);
        let mut todo: Vec<(Sel, String, Vec3, Option<f32>, bool)> = vec![];
        let scene_spawns = remake::scene_spawns(&nodes);
        let specs = p.spawns.iter().map(|s| (s.species.clone(), s.from, s.at, s.yaw, s.on_ground)).chain(scene_spawns.iter().map(|(s, at, yaw)| (s.clone(), None, *at, Some(*yaw), true)));
        let mut missing = std::collections::BTreeSet::new();
        for (species, from, at, yaw, on_ground) in specs {
            let src = match from {
                Some((l, i)) => {
                    let s = Sel::Spawn(l, i);
                    Self::can_copy(c, s).map(|_| s).ok()
                }
                None => sources.iter().find(|(k, _)| k.starts_with(&species)).map(|(_, s)| *s),
            };
            match src {
                Some(s) => todo.push((s, species, at, yaw, on_ground)),
                None => {
                    missing.insert(species);
                }
            }
        }
        let lifts: Vec<f32> = todo.iter().map(|t| self.src_height(t.0).min(12.0)).collect();
        let (mut sunk, mut world_props) = (0, 0);
        if p.replace_course {
            let c = self.loaded.as_ref().unwrap();
            let mut moved_routes = std::collections::BTreeSet::new();
            let mut w: edit::Writes = vec![];
            for (li, l) in c.levels.iter().enumerate() {
                for (si, sp) in l.spawns.iter().enumerate() {
                    // added copies stay. Spawns at the origin with no route are course props authored in world space (the
                    // course's own CH_<course>_* characters: Bidoof dams and nests, branches, flowers); their stored position is
                    // the origin, so they sink like the rest (skipping them left a dam on the remade path).
                    // Backdrop characters (CH_000_Background_*) stay, like the sky and backdrop meshes.
                    if sp.alive_off.is_some() || sp.label.contains("Background") {
                        continue;
                    }
                    let at_origin = sp.pos == [0.0; 3] && !sp.pos_from_path;
                    let routed = sp.pos_from_path || sp.pos_off.is_none();
                    if routed && !sp.path_idx.is_some_and(|pi| moved_routes.insert((li, pi))) {
                        continue;
                    }
                    if let Ok(mw) = edit::move_by(c, Sel::Spawn(li, si), Vec3::new(0.0, -100.0, 0.0)) {
                        w.extend(mw);
                        sunk += 1;
                        world_props += at_origin as usize;
                    }
                }
            }
            self.apply(label.clone(), key, Ok(w));
            rep.push(format!("course's own Pokémon and props: {sunk} moved 100 units under the ground ({world_props} of them props placed at the origin)"));
        }
        let mut placed = vec![];
        for ((src, species, at, yaw, on_ground), lift) in todo.into_iter().zip(lifts) {
            let y = if on_ground { heights.at(at.x, at.z).map(|h| h + lift).unwrap_or(at.y) } else { at.y };
            let pos = Vec3::new(at.x, y, at.z);
            let c = self.loaded.as_mut().unwrap();
            let yaw_rad = yaw.map(f32::to_radians).or_else(|| edit::yaw_facing_rail(c, pos));
            let rot = edit::rot_of(c, src).map(|r| place::orient(r, yaw_rad, Vec3::Y, false));
            match edit::place_copy(c, src, pos, rot, 1.0) {
                Ok((ns, w)) => {
                    self.apply(label.clone(), key, Ok(w));
                    placed.push(format!("{} at ({:.1}, {:.1}, {:.1}) from {}", species, pos.x, pos.y, pos.z, self.label(ns)));
                    let _ = src;
                }
                Err(e) => rep.push(format!("  {species}: {e}")),
            }
        }
        rep.push(format!("Pokémon placed: {}{}", placed.len(), if placed.is_empty() { String::new() } else { format!(" ({})", placed.join("; ")) }));
        if !missing.is_empty() {
            let have: Vec<&String> = sources.keys().collect();
            rep.push(format!("  no copyable spawn on this leg for {:?}; species here: {:?}", missing, have));
        }
        self.history.end_interaction();

        // deleted spots (the export below hides them); a full replace hides everything anyway
        self.delete_areas = if p.replace_course { vec![] } else { p.delete.iter().map(|d| hide::Corridor::circle(d[0], d[1], d[2])).collect() };
        // 3. the levels
        rep.push(self.export_to(root.to_path_buf(), &p.pack)?);

        // 4. hide the course's own ground and scenery (sky and backdrops stay). The lighting helper shapes go too: they
        // draw as flat white boxes (a Constant material) that the old ground and props covered, and a lower new ground
        // shows their tops as white shapes on the path (run 0-20261208_115357).
        let c = self.loaded.as_ref().unwrap();
        let arch = root.join(edit::sanitize_pack(&p.pack)).join(c.archive.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(&arch).map_err(|e| e.to_string())?;
        let mut kept_water: Vec<(String, seafill::Water)> = vec![];
        if p.replace_course {
            let mut done = std::collections::BTreeSet::new();
            let (mut objects, mut files, mut near_backdrop) = (0, 0, 0);
            // backdrop objects stay, except those within NEAR_BACKDROP of the new rail: the old course stood between
            // them and the ride, so up close they float over the new ground's edge (Blushing Beach: a tree canopy
            // over the void at the ride's end, run 0-20261209_064141 frame 12)
            let rail: Vec<glam::Vec2> = edit::rail_ref(c)
                .map(|(l, pi)| c.levels[l].paths[pi].segments.iter().flatten().map(|q| glam::Vec2::new(q[0], q[2])).collect())
                .unwrap_or_default();
            let near_rail = |lo: Vec3, hi: Vec3| {
                rail.iter().any(|p| {
                    let d = glam::Vec2::new((lo.x - p.x).max(p.x - hi.x).max(0.0), (lo.z - p.y).max(p.y - hi.z).max(0.0));
                    d.length() < NEAR_BACKDROP
                })
            };
            let all = |_: Vec3, _: Vec3| true;
            // sea and water stay unless they cut through the new ground: an object is hidden when more than
            // WATER_OVER_GROUND of the new ground's vertices inside its ground-plane bounds lie below its top
            let gv: Vec<Vec3> = ground_tris.iter().flatten().copied().collect();
            let water_cuts = |lo: Vec3, hi: Vec3| {
                let inn: Vec<&Vec3> = gv.iter().filter(|v| v.x >= lo.x && v.x <= hi.x && v.z >= lo.z && v.z <= hi.z).collect();
                !inn.is_empty() && inn.iter().filter(|v| v.y < hi.y).count() as f32 > WATER_OVER_GROUND * inn.len() as f32
            };
            let (mut water_kept, mut water_hidden) = (0, 0);
            for m in &c.models {
                let n = &m.inst.name;
                let backdrop = n.to_ascii_lowercase().contains("backdrop");
                let water = is_water_name(n);
                let skip = (place::Site::kind_of_name(n) == place::SurfaceKind::Skip && !backdrop) || n.starts_with("SM_USR") || p.keep.iter().any(|k| n.contains(k.as_str()));
                let Some(src) = m.source.as_ref().filter(|_| !skip) else { continue };
                let Some(dir) = src.parent() else { continue };
                if !dir.to_string_lossy().replace('\\', "/").to_lowercase().ends_with(&c.archive.to_lowercase()) {
                    continue;
                }
                let Ok(modl) = ssbh_data::prelude::ModlData::from_file(src) else { continue };
                let mut whole = water;
                for f in hide::mesh_files(dir, &modl.mesh_file_name) {
                    if !done.insert(f.clone()) {
                        continue;
                    }
                    let inside: hide::Inside = if backdrop { &near_rail } else if water { &water_cuts } else { &all };
                    if water {
                        water_kept += hide::mesh_object_count(&f);
                    }
                    if let Some((b, k)) = hide::collapse_mesh(&f, ground::inst_xf(&m.inst), inside)? {
                        if backdrop {
                            near_backdrop += k;
                        }
                        if water {
                            water_kept -= k;
                            water_hidden += k;
                            whole = false;
                        }
                        let out = arch.join(f.file_name().ok_or("bad file name")?);
                        std::fs::write(&out, b).map_err(|e| format!("{}: {e}", out.display()))?;
                        files += 1;
                        objects += k;
                    }
                }
                // water kept whole: its surface, for the sea fill below
                if whole {
                    match seafill::load_water(src, ground::inst_xf(&m.inst)) {
                        Ok(w) if !w.tris.is_empty() => kept_water.push((n.clone(), w)),
                        Ok(_) => {}
                        Err(e) => rep.push(format!("  sea fill: {n}: {e}")),
                    }
                }
            }
            rep.push(format!("course's own ground and scenery hidden: {objects} mesh objects in {files} files ({near_backdrop} of them backdrop within {NEAR_BACKDROP} units of the rail); sea and water: {water_kept} objects kept, {water_hidden} hidden where they would cover the new ground"));
        }

        // 5. the new ground and props as models
        let leg = p.leg;
        let import_layer = |me: &mut Self, nodes: &[&SceneNode], layer: &remake::Layer, name: String, color: Option<[f32; 4]>| -> Result<Vec<String>, String> {
            let parts = import::merge_parts(nodes.iter().copied());
            let sources: Vec<String> = parts.iter().map(|x| x.material.clone()).collect();
            let spec = scenery::Spec {
                file: p.scene.as_ref().map(|s| p.resolve(s)).unwrap_or_default(),
                name,
                template: layer.template.clone(),
                materials: layer.assign(&sources)?,
                scale: 1.0,
                place: (Vec3::ZERO, 0.0),
                parts: Some(parts),
                color,
                absolute: true,
                skip_ground_files: true,
            };
            let (Some(c), Ok(data)) = (&mut me.loaded, &me.data) else { return Err("no course loaded".into()) };
            let r = import_pack::import_into(data, c, &spec, Vec3::ZERO, 0.0, None, root, &p.pack);
            me.history = History::default();
            me.ov_dirty = true;
            me.geo_dirty = true;
            r
        };
        if let (Some(layer), false) = (&p.ground, ground_nodes.is_empty()) {
            rep.extend(import_layer(self, &ground_nodes, layer, format!("SM_USR_Leg{leg}Ground"), Some([1.0; 4]))?);
        }
        if !prop_nodes.is_empty() {
            match &p.props {
                Some(layer) => rep.extend(import_layer(self, &prop_nodes, layer, format!("SM_USR_Leg{leg}Props"), None)?),
                None => rep.push("props: the scene has props but the project has no \"props\" layer; skipped".into()),
            }
        }

        // 5b. sea fill: the kept sea is often a ring around the old shoreline; where the new island stops short of it,
        // a flat sheet of the sea's own material at the sea's height covers the hole (seafill)
        if !kept_water.is_empty() && !ground_tris.is_empty() {
            let waters: Vec<seafill::Water> = kept_water.iter().map(|(_, w)| seafill::Water { tris: w.tris.clone(), uvs: w.uvs.clone(), material: w.material.clone() }).collect();
            let (tname, big) = kept_water.iter().max_by(|a, b| seafill::area(&a.1).total_cmp(&seafill::area(&b.1))).unwrap();
            match seafill::measure(&waters, &ground_tris) {
                Some(f) if f.gap_cells > 0 && !big.material.is_empty() => {
                    let mut part = import::Part { material: "Sea".into(), ..Default::default() };
                    for (t, uv) in f.tris.iter().zip(&f.uvs) {
                        for k in 0..3 {
                            part.indices.push(part.positions.len() as u32);
                            part.positions.push(t[k].to_array());
                            part.normals.push([0.0, 1.0, 0.0]);
                            part.uvs.push(uv[k].to_array());
                        }
                    }
                    let spec = scenery::Spec {
                        file: p.scene.as_ref().map(|s| p.resolve(s)).unwrap_or_default(),
                        name: format!("SM_USR_Leg{leg}Sea"),
                        template: tname.clone(),
                        materials: vec![format!("Sea={}", big.material)],
                        scale: 1.0,
                        place: (Vec3::ZERO, 0.0),
                        parts: Some(vec![part]),
                        color: None,
                        absolute: true,
                        skip_ground_files: true,
                    };
                    let (Some(c), Ok(data)) = (&mut self.loaded, &self.data) else { return Err("no course loaded".into()) };
                    let r = import_pack::import_into(data, c, &spec, Vec3::ZERO, 0.0, None, root, &p.pack);
                    self.history = History::default();
                    self.ov_dirty = true;
                    self.geo_dirty = true;
                    rep.extend(r?);
                    rep.push(format!(
                        "sea fill: {} cells of {:.1} units around the new ground had neither water nor new ground ({} cells water, {} new ground; {:.0}..{:.0} x {:.0}..{:.0}); filled with {} triangles of {} ({}) at height {:.2}; {} shore cells cut to the new ground's outline ({} under it), {} new-ground triangles lie below the sea's height and stay dry",
                        f.gap_cells, f.cell, f.water_cells, f.ground_cells, f.lo.x, f.hi.x, f.lo.y, f.hi.y, f.tris.len(), big.material, tname, f.level, f.shore_cells, seafill::OVERLAP, f.wet_ground
                    ));
                }
                Some(f) => rep.push(format!("sea fill: none needed (the kept sea meets the new ground all round; {} water cells of {:.1} units)", f.water_cells, f.cell)),
                None => {}
            }
        }

        // 6. collision and navmesh: the leg's main ground (the largest collision file) carries the new ground and the
        // props; the other ground files (water) are emptied when the course is replaced
        let c = self.loaded.as_ref().unwrap();
        let mut grounds: Vec<(usize, std::path::PathBuf, std::path::PathBuf, u64)> = vec![];
        for (mi, m) in c.models.iter().enumerate().filter(|(_, m)| ground::is_terrain_name(&m.inst.name)) {
            let Some(dir) = m.source.as_ref().and_then(|s| s.parent()) else { continue };
            let col = dir.join(format!("{}.DC4A8177", m.inst.name));
            let nav = dir.join(format!("{}.navmshb", m.inst.name));
            if let Ok(md) = std::fs::metadata(&col) {
                if !grounds.iter().any(|g| g.1 == col) {
                    grounds.push((mi, col, nav, md.len()));
                }
            }
        }
        grounds.sort_by_key(|g| std::cmp::Reverse(g.3));
        let spawn_pts: Vec<Vec3> = c.levels.iter().flat_map(|l| l.spawns.iter().filter(|s| s.alive && s.pos[1] > -50.0).map(|s| Vec3::from(s.pos))).collect();
        for (k, (mi, col, nav, _)) in grounds.iter().enumerate() {
            let m = &c.models[*mi];
            let packed = |f: &Path| arch.join(f.file_name().unwrap());
            let read = |f: &Path| std::fs::read(packed(f)).or_else(|_| std::fs::read(f)).map_err(|e| format!("{}: {e}", f.display()));
            let inv = ground::inst_xf(&m.inst).inverse();
            let main = k == 0 && !ground_tris.is_empty();
            let mut cb = read(col)?;
            let orig_flags = terrain::ground_face_flags(&cb);
            if p.replace_course {
                let (b, n) = terrain::collapse_all_shapes(&cb)?;
                cb = b;
                rep.push(format!("collision {}: {n} original shapes collapsed", m.inst.name));
            }
            if main {
                let (v, t) = weld(&remake::to_space(&ground_tris, inv));
                let flags = orig_flags.ok_or("the ground collision has no ground faces")?;
                cb = terrain::append_shape(&cb, &v, &t, flags, crc32fast::hash(format!("SM_USR_Leg{leg}Ground").as_bytes()))?;
                let mut msg = format!("collision {}: new ground shape, {} triangles (surface flags {flags:x?})", m.inst.name, t.len());
                if !prop_tris.is_empty() && p.props.is_some() {
                    let (v, t) = weld(&remake::to_space(&prop_tris, inv));
                    let pf = terrain::prop_face_flags(&cb).ok_or("no prop surface flags")?;
                    cb = terrain::append_shape(&cb, &v, &t, pf, crc32fast::hash(format!("SM_USR_Leg{leg}Props").as_bytes()))?;
                    msg += &format!(", props shape {} triangles", t.len());
                }
                rep.push(msg);
            }
            if p.replace_course || main {
                std::fs::write(packed(col), &cb).map_err(|e| e.to_string())?;
            }
            let Ok(mut nb) = read(nav) else { continue };
            if main {
                let tile = navgen::tile_of(&nb)?;
                let tp = navgen::TileParams { max_slope: p.max_slope, ..navgen::TileParams::from_tile(&nb, &tile) };
                // the new ground (and the props shape) from the collision just written, trimmed by the tile's agent
                // radius like a rebuilt course tile (navfit); the untrimmed area is reported for comparison
                let local = remake::to_space(&ground_tris, inv);
                let bare = navgen::build_tile(&local, &tp)?;
                let bw = navgen::rewrap(&nb, &bare)?;
                let bare_area = navgen::tile_of(&bw)?.open_area(&bw);
                let (fit, st) = crate::navfit::trim(&terrain::parse_collision(&cb)?, &crate::navfit::Agent::of(&tp));
                let t = navgen::build_tile(&fit, &tp)?;
                let mut w = navgen::rewrap(&nb, &t)?;
                let nt = navgen::tile_of(&w)?;
                let v = navgen::validate(&w, &nt, tp.winding)?;
                let keep: Vec<Vec3> = spawn_pts.iter().map(|q| inv.transform_point3(*q)).collect();
                let (closed, all) = if prop_tris.is_empty() { (0, nt.poly_count) } else { nt.close_under(&mut w, &remake::to_space(&prop_tris, inv), &keep) };
                let area = nt.open_area(&w);
                rep.push(format!(
                    "navmesh {}: rebuilt from the new ground: {v}; {closed} of {all} polygons closed under props; open ground {area:.0} square units against {bare_area:.0} without the agent margin ({:+.1}%; radius {:.2}, {} in the margin); {} -> {} bytes ({} polygons and {} bytes without the margin)",
                    m.inst.name,
                    (area / bare_area.max(1e-3) - 1.0) * 100.0,
                    tp.walkable.1,
                    st.dropped_margin,
                    nb.len(),
                    w.len(),
                    bare.polys,
                    bw.len()
                ));
                nb = w;
            } else if p.replace_course {
                let tile = navgen::tile_of(&nb)?;
                let mut n = 0;
                for q in 0..tile.poly_count {
                    let at = tile.polys_at + 32 * q;
                    if nb[at + 28] != 0 || nb[at + 29] != 0 {
                        nb[at + 28] = 0;
                        nb[at + 29] = 0;
                        n += 1;
                    }
                }
                rep.push(format!("navmesh {}: all {n} polygons switched off", m.inst.name));
            } else {
                continue;
            }
            std::fs::write(packed(nav), &nb).map_err(|e| e.to_string())?;
        }
        let msg = rep.join("\n");
        self.status = format!("Remake built into {}", root.join(edit::sanitize_pack(&p.pack)).display());
        Ok(msg)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn weld_merges_shared_corners_and_drops_degenerate_triangles() {
        use glam::Vec3;
        let a = Vec3::ZERO;
        let b = Vec3::X;
        let c = Vec3::Z;
        let d = Vec3::new(1.0, 0.0, 1.0);
        let (v, t) = super::weld(&[[a, b, c], [b, d, c], [a, a, b]]);
        assert_eq!(v.len(), 4);
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn sea_and_water_names() {
        assert!(super::is_water_name("SM_ENV_003_1_Ground1_Sea") && super::is_water_name("SM_ENV_001_1_Water2") && super::is_water_name("SM_ENV_005_Waves"));
        assert!(!super::is_water_name("SM_ENV_003_1_Seaweed") && !super::is_water_name("SM_ENV_001_1_Ground"));
        for n in ["SM_ENV_003_1_SeaObj_LightmapUV", "SM_ENV_003_2_SeaB", "SM_ENV_009_1_Sea2", "SM_ENV_010_1_WaterA", "SM_ENV_006_1_All_water"] {
            assert!(super::is_water_name(n), "{n}");
        }
        for n in ["SM_ENV_003_1_Searock1", "SM_ENV_004_1_Seaplantset1", "SM_ENV_005_1_Waterfall"] {
            assert!(!super::is_water_name(n), "{n}");
        }
    }

    #[test]
    fn delete_spots_survive_a_project_save_and_open() {
        // the panel's spots -> project file (as Save writes it) -> a fresh editor (as Open reads it)
        let mut ed = crate::app::EditorApp::new(Err("no data".into()));
        ed.set_delete_list(&[[27.0, 15.0, 10.0], [-3.5, 8.25, 2.0]]);
        let dir = std::env::temp_dir().join(format!("le_delete_rt_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("project.json");
        let p = crate::remake::Project { delete: ed.delete_list(), ..Default::default() };
        p.save(&f).unwrap();
        let back = crate::remake::Project::load(&f).unwrap();
        let mut ed2 = crate::app::EditorApp::new(Err("no data".into()));
        ed2.set_delete_list(&back.delete);
        assert_eq!(ed2.delete_list(), vec![[27.0, 15.0, 10.0], [-3.5, 8.25, 2.0]]);
        assert!(ed2.delete_areas[0].holds(glam::Vec3::new(25.0, 0.0, 13.0), glam::Vec3::new(29.0, 9.0, 17.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The "Remake a course" panel and the Draw rail tool's state.
pub struct RemakeForm {
    /// project file path as typed
    pub path: String,
    /// the open project (a fresh one until Open or Save)
    pub project: Project,
    /// rail points drawn with the Draw rail tool (world space, already lifted)
    pub drawn: Vec<Vec3>,
    /// how high above the clicked ground each drawn point sits
    pub lift: f32,
    /// last build report
    pub report: String,
}

impl Default for RemakeForm {
    fn default() -> Self {
        RemakeForm { path: String::new(), project: Project::default(), drawn: vec![], lift: 1.5, report: String::new() }
    }
}

impl EditorApp {
    /// Shows a finished build in the Remake a course panel (used by `--project ... --shot`).
    /// The Delete original scenery spots as a project's `delete` list ([x, z, radius]).
    pub fn delete_list(&self) -> Vec<[f32; 3]> {
        self.delete_areas.iter().map(|a| [a.rail[0].x, a.rail[0].y, a.width]).collect()
    }
    pub fn set_delete_list(&mut self, d: &[[f32; 3]]) {
        self.delete_areas = d.iter().map(|d| hide::Corridor::circle(d[0], d[1], d[2])).collect();
    }
    pub fn set_remake_path(&mut self, path: &str) {
        self.remake.path = path.to_string();
    }
    pub fn show_remake(&mut self, path: &Path, p: &Project, report: String) {
        self.remake.path = path.display().to_string();
        self.remake.project = p.clone();
        self.remake.drawn = p.rail.points.clone();
        self.remake.report = report;
    }

    /// Draw rail tool: adds a point above the clicked ground.
    pub(super) fn rail_click(&mut self, at: Vec3) {
        let p = at + Vec3::Y * self.remake.lift;
        self.remake.drawn.push(p);
        let n = self.remake.drawn.len();
        let len: f32 = self.remake.drawn.windows(2).map(|w| w[0].distance(w[1])).sum();
        self.status = format!("Rail point {n} at ({:.1}, {:.1}, {:.1}); drawn length {len:.1} units", p.x, p.y, p.z);
    }

    /// Lays the drawn points over the loaded leg's rail (one undo step per rail part).
    fn apply_drawn_rail(&mut self) -> Result<String, String> {
        let d = if self.remake.project.rail.smooth { remake::smooth(&self.remake.drawn, 6) } else { self.remake.drawn.clone() };
        let c = self.loaded.as_ref().ok_or("no course loaded")?;
        let (l, pi) = edit::rail_ref(c).ok_or("this course has no rail")?;
        let parts: Vec<Vec<Vec3>> = c.levels[l].paths[pi].segments.iter().map(|s| s.iter().map(|q| Vec3::from(*q)).collect()).collect();
        let fitted = remake::fit_rail(&d, &parts)?;
        for (s, pts) in fitted.iter().enumerate() {
            let c = self.loaded.as_ref().unwrap();
            let w = edit::set_rail_part(c, s, pts)?;
            self.apply("Draw rail".into(), Some("draw rail"), Ok(w));
        }
        let c = self.loaded.as_ref().unwrap();
        let st = edit::rail_stats(c).ok_or("no rail")?;
        Ok(format!("Rail laid: {} (about {:.0} s of ride){}", st.summary(), st.seconds(), if st.sharp.is_empty() { String::new() } else { format!("; {} sharp turn(s), drag those points to soften them", st.sharp.len()) }))
    }

    /// Right panel for the Draw rail tool.
    pub(super) fn rail_draw_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("Draw rail");
        ui.label("Click the ground from the start of the ride to its end. Each click adds a point above the ground. The points are spread over this leg's rail parts, so events stay on the same share of the ride.");
        ui.add(egui::Slider::new(&mut self.remake.lift, 0.2..=10.0).text("height above ground"));
        ui.checkbox(&mut self.remake.project.rail.smooth, "Smooth the drawn line").on_hover_text("Rounds the corners between clicks (Catmull-Rom) before laying the rail");
        let n = self.remake.drawn.len();
        let len: f32 = self.remake.drawn.windows(2).map(|w| w[0].distance(w[1])).sum();
        let speed = self.loaded.as_ref().map(|c| c.rail_speed).unwrap_or(1.0);
        ui.weak(format!("{n} point(s), {len:.1} units (about {:.0} s of ride)", len / (edit::RAIL_SPEED * speed)));
        ui.horizontal(|ui| {
            if ui.add_enabled(n > 0, egui::Button::new("Undo point")).clicked() {
                self.remake.drawn.pop();
            }
            if ui.add_enabled(n > 0, egui::Button::new("Clear")).clicked() {
                self.remake.drawn.clear();
            }
            if ui.add_enabled(n >= 2, egui::Button::new("Lay rail")).on_hover_text("Replaces this leg's rail with the drawn one (undo with Ctrl+Z)").clicked() {
                self.status = match self.apply_drawn_rail() {
                    Ok(s) | Err(s) => s,
                };
            }
        });
        if n >= 2 {
            ui.weak("Save project (Remake a course, left panel) keeps the drawn points in the project file.");
        }
    }

    /// Draws the drawn rail in the viewport.
    pub(super) fn paint_drawn_rail(&self, painter: &egui::Painter, rect: egui::Rect) {
        if self.remake.drawn.is_empty() {
            return;
        }
        let col = egui::Color32::from_rgb(255, 200, 60);
        let pts: Vec<egui::Pos2> = self.remake.drawn.iter().filter_map(|p| pick::project(&self.cam, rect, *p)).collect();
        if pts.len() >= 2 {
            painter.add(egui::Shape::line(pts.clone(), egui::Stroke::new(2.5, col)));
        }
        for p in pts {
            painter.circle_filled(p, 4.0, col);
        }
    }

    /// The "Remake a course" panel: open, save and build a remake project.
    pub(super) fn remake_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Remake a course").default_open(!self.remake.report.is_empty()).show(ui, |ui| {
            ui.weak("A project file names a course slot, a scene (glTF with nodes named Ground, Rail, Props and spawn_CH_nnn) and the materials to use. Build writes a mod pack that hides the course's own ground and scenery and puts the scene in its place, with collision and a new navmesh.");
            ui.horizontal(|ui| {
                ui.label("Project file");
                ui.text_edit_singleline(&mut self.remake.path).on_hover_text("Full path of a project .json (editor --sample-island DIR writes an example)");
            });
            let has_path = !self.remake.path.trim().is_empty();
            ui.horizontal(|ui| {
                if ui.add_enabled(has_path, egui::Button::new("Open")).clicked() {
                    match Project::load(Path::new(self.remake.path.trim())) {
                        Ok(p) => {
                            self.remake.drawn = p.rail.points.clone();
                            self.set_delete_list(&p.delete);
                            self.status = format!("Project opened: {} leg {}, pack {}, {} drawn rail point(s), {} delete spot(s)", p.course, p.leg, p.pack, p.rail.points.len(), p.delete.len());
                            self.remake.project = p;
                        }
                        Err(e) => self.status = e,
                    }
                }
                if ui.add_enabled(has_path, egui::Button::new("Save")).on_hover_text("Writes the project, with the rail drawn by the Draw rail tool and the Delete original scenery spots").clicked() {
                    let path = PathBuf::from(self.remake.path.trim());
                    let dl = self.delete_list();
                    let p = &mut self.remake.project;
                    if let Some(d) = path.parent() {
                        p.dir = d.to_path_buf();
                    }
                    p.rail.points = self.remake.drawn.clone();
                    p.delete = dl;
                    if let Some(c) = &self.loaded {
                        p.course = c.course.clone();
                        p.leg = c.variant;
                    }
                    self.status = match p.save(&path) {
                        Ok(()) => format!("Project saved to {}", path.display()),
                        Err(e) => e,
                    };
                }
            });
            let p = &mut self.remake.project;
            ui.horizontal(|ui| {
                ui.label("Pack name");
                ui.text_edit_singleline(&mut p.pack);
            });
            ui.weak(format!(
                "{} leg {}; scene {}; ground {}; props {}; {} spawn(s) in the project",
                p.course,
                p.leg,
                p.scene.as_ref().map(|s| s.display().to_string()).unwrap_or("none".into()),
                if p.ground.is_some() { "set" } else { "none" },
                if p.props.is_some() { "set" } else { "none" },
                p.spawns.len()
            ));
            ui.checkbox(&mut p.replace_course, "Replace the course's own ground, scenery and Pokémon");
            let mut speed = p.rail_speed.unwrap_or(1.0);
            let r = ui
                .add(egui::Slider::new(&mut speed, edit::RAIL_SPEED_MIN..=edit::RAIL_SPEED_MAX).step_by(0.05).text("ride speed"))
                .on_hover_text("How fast the NEO-ONE rides this course: 1.0 is the game's own speed, 1.25 a quarter faster. Written to the pack's pack.json; the game applies it while the pack is on.");
            if r.changed() {
                p.rail_speed = ((speed - 1.0).abs() > 1e-3).then_some(edit::clamp_rail_speed(speed));
                if let Some(c) = self.loaded.as_mut() {
                    c.rail_speed = p.rail_speed.unwrap_or(1.0);
                }
            }
            if ui
                .add_enabled(has_path, egui::Button::new("Build into mod pack"))
                .on_hover_text("Reopens the leg from the game files (unsaved edits are dropped), then writes the pack into the export folder (Save as a mod pack)")
                .clicked()
            {
                let mut proj = self.remake.project.clone();
                proj.rail.points = self.remake.drawn.clone();
                proj.delete = self.delete_list();
                let root = PathBuf::from(self.export_dir.trim());
                match self.build_remake(&proj, &root) {
                    Ok(r) => {
                        self.status = format!("Built pack {} in {}", proj.pack, root.display());
                        self.remake.report = r;
                    }
                    Err(e) => self.status = e,
                }
            }
            if !self.remake.report.is_empty() {
                egui::ScrollArea::vertical().id_salt("remake_report").max_height(160.0).show(ui, |ui| {
                    ui.monospace(&self.remake.report);
                });
            }
        });
    }
}

//! `levelb` reader (FlatBuffers, version 6). Field meaning comes from analysis of LC_001_A (Florio):
//!
//! - root slot 1 = entry name, slot 2 = entities (`{components[], hash}`), slot 3 = scene nodes
//!   (`{components[], node_id (s1), entity_hash (s2), s4}`), slot 6 = course parameters whose s0 is the scene
//!   node of the NEO-ONE rail, slot 11 = species numbers used in the map, slot 13 = environment parameters.
//! - a component is a table with a tag byte in s0 and exactly one sub-table in a higher slot; the slot says the
//!   kind: 5 model instance (name, pos, quat, scale), 6 character template (skeleton, animation archive),
//!   8 path (segments of points), 9 character name (`CH_nnn`), 10 spawn (pos, quat, records -> template + path node).
//!
//! Rail check: Florio leg 1 rail (s6.s0 -> node -> path) measures 115.7 units; the runtime log reads 0..116.

use crate::fb::{Buf, Table};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
pub struct ModelInstance {
    pub name: String,
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 3],
    /// Byte offsets of the stored fields (None when the field is not in the file and so cannot be patched in place).
    pub pos_off: Option<usize>,
    pub rot_off: Option<usize>,
    pub scale_off: Option<usize>,
    /// Index of the owning entity in the root entity list (the clone source when adding a copy).
    pub entity: usize,
    /// Added in the editor: its floats live in the level's virtual region and `alive_off` holds its present flag.
    pub alive_off: Option<usize>,
    pub alive: bool,
}

#[derive(Clone, Debug)]
pub struct PathData {
    pub entity: u32,
    pub segments: Vec<Vec<[f32; 3]>>,
    /// Byte offset of every point, same shape as `segments`.
    pub offs: Vec<Vec<usize>>,
}

impl PathData {
    pub fn length(&self, seg: usize) -> f32 {
        self.segments
            .get(seg)
            .map(|s| s.windows(2).map(|w| dist(w[0], w[1])).sum())
            .unwrap_or(0.0)
    }
    pub fn start(&self) -> Option<[f32; 3]> {
        self.segments.iter().find_map(|s| s.first().copied())
    }
}

#[derive(Clone, Debug, Default)]
pub struct CharTemplate {
    pub ch_name: String,
    pub skeleton: String,
    pub anim: String,
}

#[derive(Clone, Debug)]
pub struct Spawn {
    pub entity: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    /// Position came from the linked path's first point because the spawn's own position is the origin.
    pub pos_from_path: bool,
    /// Template entity hashes of the spawn records.
    pub templates: Vec<u32>,
    /// Path entity of the first record that names a scene node, if any.
    pub path: Option<u32>,
    pub label: String,
    pub pos_off: Option<usize>,
    pub rot_off: Option<usize>,
    /// Index into `Level::paths` of `path`.
    pub path_idx: Option<usize>,
    pub entity_idx: usize,
    pub alive_off: Option<usize>,
    pub alive: bool,
    /// Appear conditions (signal, test, value), spawn field 4.
    pub conds: Vec<(u32, u8, u32)>,
}

#[derive(Clone, Debug, Default)]
pub struct Level {
    pub name: String,
    pub file: String,
    pub size: usize,
    pub entity_count: usize,
    pub node_count: usize,
    pub component_kinds: BTreeMap<String, usize>,
    pub models: Vec<ModelInstance>,
    pub paths: Vec<PathData>,
    pub templates: HashMap<u32, CharTemplate>,
    pub spawns: Vec<Spawn>,
    pub rail: Option<u32>,
    pub species: Vec<u32>,
    /// Entity whose spawn conditions added spawn copies take (see `start_conds_donor`).
    pub start_conds: Option<usize>,
    /// The signal and value the rail sets at its first point record (see `start_signal`).
    pub start_signal: Option<(u32, u32)>,
    pub env_params: Vec<String>,
    /// Working copy of the file. Edits patch floats in place, so unedited data stays byte-identical.
    pub data: Vec<u8>,
    /// The file as read, for change detection.
    pub orig: Vec<u8>,
    pub dirty: bool,
    /// Floats of objects added in the editor, addressed from `VBASE` so the same float writes (and undo) apply.
    pub extra: Vec<u8>,
}

/// Start of the virtual float region (offsets at or past it address `Level::extra`, not the file).
pub const VBASE: usize = 1 << 30;

pub fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

pub fn kind_name(slot: usize) -> &'static str {
    match slot {
        1 => "light/probe (s1)",
        4 => "transform",
        5 => "model instance",
        6 => "character template",
        7 => "collision/trigger shape",
        8 => "path",
        9 => "character name",
        10 => "spawn",
        11 => "character behaviour",
        14 => "effect",
        15 => "decal/texture (s15)",
        _ => "unnamed",
    }
}

/// Returns (slot, sub-table) of a component.
fn component_body<'a>(c: &Table<'a>) -> Option<(usize, Table<'a>)> {
    (1..c.slot_count()).find_map(|s| c.table(s).map(|t| (s, t)))
}

pub fn parse(bytes: &[u8], file: &str) -> Result<Level, String> {
    let buf = Buf(bytes);
    let root = buf.root().ok_or("not a FlatBuffers file")?;
    let version = root.u32(0).unwrap_or(0);
    if version != 6 {
        return Err(format!("levelb version {version}, expected 6"));
    }
    let mut lv = Level {
        name: root.str(1).unwrap_or("?").to_string(),
        file: file.to_string(),
        size: bytes.len(),
        ..Default::default()
    };
    let entities = root.tables(2);
    let nodes = root.tables(3);
    lv.entity_count = entities.len();
    lv.node_count = nodes.len();

    // node id -> entity hash
    let node_entity: HashMap<u32, u32> =
        nodes.iter().filter_map(|n| Some((n.u32(1)?, n.u32(2)?))).collect();

    let mut path_by_entity: HashMap<u32, usize> = HashMap::new();
    type RawSpawn = (u32, [f32; 3], [f32; 4], Vec<(u32, Option<u32>)>, Option<usize>, Option<usize>, usize);
    let mut raw_spawns: Vec<RawSpawn> = vec![];

    for (ei, e) in entities.iter().enumerate() {
        let hash = e.u32(1).unwrap_or(0);
        let mut tmpl = CharTemplate::default();
        let mut is_tmpl = false;
        for c in e.tables(0) {
            let Some((slot, t)) = component_body(&c) else { continue };
            *lv.component_kinds.entry(format!("{:>2} {}", slot, kind_name(slot))).or_default() += 1;
            match slot {
                5 => lv.models.push(ModelInstance {
                    name: t.str(1).unwrap_or("").to_string(),
                    pos: t.floats::<3>(3).unwrap_or([0.0; 3]),
                    rot: t.floats::<4>(4).unwrap_or([0.0, 0.0, 0.0, 1.0]),
                    scale: t.floats::<3>(5).unwrap_or([1.0; 3]),
                    pos_off: t.field(3),
                    rot_off: t.field(4),
                    scale_off: t.field(5),
                    entity: ei,
                    alive_off: None,
                    alive: true,
                }),
                6 => {
                    is_tmpl = true;
                    tmpl.skeleton = t.str(1).unwrap_or("").to_string();
                    tmpl.anim = t.str(3).unwrap_or("").to_string();
                }
                9 => {
                    is_tmpl = true;
                    tmpl.ch_name = t.str(1).unwrap_or("").to_string();
                }
                8 => {
                    let mut segments = vec![];
                    let mut offs = vec![];
                    for seg in t.tables(1) {
                        let pts = seg.vec3s(1);
                        if pts.is_empty() {
                            continue;
                        }
                        let (p0, _) = seg.vec(1).unwrap_or((0, 0));
                        offs.push((0..pts.len()).map(|i| p0 + 12 * i).collect());
                        segments.push(pts);
                    }
                    if !segments.is_empty() {
                        path_by_entity.insert(hash, lv.paths.len());
                        lv.paths.push(PathData { entity: hash, segments, offs });
                    }
                }
                10 => {
                    let pos = t.floats::<3>(1).unwrap_or([0.0; 3]);
                    let rot = t.floats::<4>(2).unwrap_or([0.0, 0.0, 0.0, 1.0]);
                    let recs = t
                        .tables(3)
                        .iter()
                        .map(|r| (r.u32(0).unwrap_or(0), r.u32(2).and_then(|n| node_entity.get(&n).copied())))
                        .collect();
                    raw_spawns.push((hash, pos, rot, recs, t.field(1), t.field(2), ei));
                }
                _ => {}
            }
        }
        if is_tmpl {
            lv.templates.insert(hash, tmpl);
        }
    }

    for (entity, pos, rot, recs, pos_off, rot_off, entity_idx) in raw_spawns {
        let path = recs.iter().find_map(|r| r.1.filter(|p| path_by_entity.contains_key(p)));
        let mut p = pos;
        let mut from_path = false;
        if pos == [0.0; 3] {
            if let Some(start) = path.and_then(|pe| lv.paths[path_by_entity[&pe]].start()) {
                p = start;
                from_path = true;
            }
        }
        let templates: Vec<u32> = recs.iter().map(|r| r.0).collect();
        let mut names: Vec<String> = templates
            .iter()
            .map(|h| match lv.templates.get(h) {
                Some(t) if !t.ch_name.is_empty() => t.ch_name.clone(),
                Some(t) => t.skeleton.clone(),
                None => format!("#{h:08x}"),
            })
            .collect();
        names.dedup();
        lv.spawns.push(Spawn {
            entity,
            pos: p,
            rot,
            pos_from_path: from_path,
            templates,
            path,
            label: names.join(" / "),
            pos_off,
            rot_off,
            path_idx: path.map(|pe| path_by_entity[&pe]),
            entity_idx,
            alive_off: None,
            alive: true,
            conds: vec![],
        });
    }

    // Rail: course parameters s0 -> scene node -> entity -> path component.
    if let Some(params) = root.table(6) {
        if let Some(node) = params.u32(0) {
            lv.rail = node_entity.get(&node).copied().filter(|e| path_by_entity.contains_key(e));
        }
    }
    lv.start_conds = lv.rail.and_then(|r| start_conds_donor(bytes, r));
    lv.start_signal = lv.rail.and_then(|r| start_signal(bytes, r));
    for s in lv.spawns.iter_mut() {
        s.conds = spawn_conds(bytes, s.entity_idx).map(|x| x.0).unwrap_or_default();
    }
    lv.species = root.u32s(11);
    if let Some(env) = root.table(13) {
        lv.env_params = env.tables(1).iter().filter_map(|p| p.str(0).map(str::to_string)).collect();
    }
    lv.data = bytes.to_vec();
    lv.orig = bytes.to_vec();
    Ok(lv)
}

impl Level {
    pub fn f32_at(&self, off: usize) -> f32 {
        if off >= VBASE {
            return Buf(&self.extra).f32_at(off - VBASE).unwrap_or(0.0);
        }
        Buf(&self.data).f32_at(off).unwrap_or(0.0)
    }
    pub fn write_f32(&mut self, off: usize, v: f32) {
        let (buf, o) = if off >= VBASE { (&mut self.extra, off - VBASE) } else { (&mut self.data, off) };
        if let Some(b) = buf.get_mut(o..o + 4) {
            b.copy_from_slice(&v.to_le_bytes());
        }
    }
    fn virt(&mut self, floats: usize) -> usize {
        let base = VBASE + self.extra.len();
        self.extra.resize(self.extra.len() + 4 * floats, 0);
        base
    }
    /// Reserves a copy of model instance `src` (not present until its alive flag is written as 1). Returns its index.
    pub fn add_model_slot(&mut self, src: usize) -> usize {
        let base = self.virt(11);
        let mut m = self.models[src].clone();
        m.alive_off = Some(base);
        m.alive = false;
        m.pos_off = Some(base + 4);
        m.rot_off = Some(base + 16);
        m.scale_off = Some(base + 32);
        let (p, r, s) = (m.pos, m.rot, m.scale);
        self.models.push(m);
        for i in 0..3 {
            self.write_f32(base + 4 + 4 * i, p[i]);
            self.write_f32(base + 32 + 4 * i, s[i]);
        }
        for i in 0..4 {
            self.write_f32(base + 16 + 4 * i, r[i]);
        }
        self.models.len() - 1
    }
    /// Reserves a copy of spawn `src` (own-position spawns only). Returns its index.
    pub fn add_spawn_slot(&mut self, src: usize) -> Result<usize, String> {
        let s0 = &self.spawns[src];
        if s0.pos_from_path || s0.pos_off.is_none() || s0.rot_off.is_none() {
            return Err("only Pokémon with their own spawn point can be copied (this one follows a route)".into());
        }
        let mut s = s0.clone();
        let base = self.virt(8);
        s.alive_off = Some(base);
        s.alive = false;
        s.pos_off = Some(base + 4);
        // a copy of a route walker keeps its route (copies of route walkers are not yet seen in game); a
        // stationary copy drops the path link at export (`drop_path`) so it stays where it is put
        s.rot_off = Some(base + 16);
        let (p, r) = (s.pos, s.rot);
        self.spawns.push(s);
        for i in 0..3 {
            self.write_f32(base + 4 + 4 * i, p[i]);
        }
        for i in 0..4 {
            self.write_f32(base + 16 + 4 * i, r[i]);
        }
        Ok(self.spawns.len() - 1)
    }
    /// The grow requests for the added objects that are present.
    pub fn adds(&self) -> Vec<crate::grow::Add> {
        let mut out = vec![];
        for m in self.models.iter().filter(|m| m.alive_off.is_some() && m.alive) {
            out.push(crate::grow::Add {
                entity: m.entity,
                set: vec![(5, 3, m.pos.to_vec()), (5, 4, m.rot.to_vec()), (5, 5, m.scale.to_vec())],
                names: vec![],
                lists: vec![],
                conds_from: None,
                drop_path: false,
            });
        }
        for s in self.spawns.iter().filter(|s| s.alive_off.is_some() && s.alive) {
            out.push(crate::grow::Add { entity: s.entity_idx, set: vec![(10, 1, s.pos.to_vec()), (10, 2, s.rot.to_vec())], names: vec![], lists: vec![], conds_from: None, drop_path: s.path.is_none() });
        }
        out
    }
    pub fn has_adds(&self) -> bool {
        self.models.iter().any(|m| m.alive_off.is_some() && m.alive) || self.spawns.iter().any(|s| s.alive_off.is_some() && s.alive)
    }
    /// The bytes to export: the patched file, grown with the added objects.
    pub fn export_bytes(&self) -> Result<Vec<u8>, String> {
        let adds = self.adds();
        if adds.is_empty() {
            return Ok(self.data.clone());
        }
        let (out, _) = crate::grow::grow(&self.data, &adds)?;
        crate::grow::verify(&self.data, &out, &adds)?;
        Ok(out)
    }
    fn read3(&self, off: usize) -> [f32; 3] {
        [self.f32_at(off), self.f32_at(off + 4), self.f32_at(off + 8)]
    }
    /// Re-reads every patchable value from `data` after edits (or undo).
    pub fn refresh(&mut self) {
        for i in 0..self.models.len() {
            let m = &self.models[i];
            let (po, ro, so) = (m.pos_off, m.rot_off, m.scale_off);
            if let Some(o) = po {
                self.models[i].pos = self.read3(o);
            }
            if let Some(o) = ro {
                let r = self.read3(o);
                self.models[i].rot = [r[0], r[1], r[2], self.f32_at(o + 12)];
            }
            if let Some(o) = so {
                self.models[i].scale = self.read3(o);
            }
            if let Some(o) = self.models[i].alive_off {
                self.models[i].alive = self.f32_at(o) != 0.0;
            }
        }
        for pi in 0..self.paths.len() {
            for si in 0..self.paths[pi].offs.len() {
                for k in 0..self.paths[pi].offs[si].len() {
                    let o = self.paths[pi].offs[si][k];
                    self.paths[pi].segments[si][k] = self.read3(o);
                }
            }
        }
        for i in 0..self.spawns.len() {
            let s = &self.spawns[i];
            let (po, ro, from_path, pidx) = (s.pos_off, s.rot_off, s.pos_from_path, s.path_idx);
            if from_path {
                if let Some(p) = pidx.and_then(|p| self.paths[p].start()) {
                    self.spawns[i].pos = p;
                }
            } else if let Some(o) = po {
                self.spawns[i].pos = self.read3(o);
            }
            if let Some(o) = ro {
                let r = self.read3(o);
                self.spawns[i].rot = [r[0], r[1], r[2], self.f32_at(o + 12)];
            }
            if let Some(o) = self.spawns[i].alive_off {
                self.spawns[i].alive = self.f32_at(o) != 0.0;
            }
        }
    }
    pub fn path(&self, entity: u32) -> Option<&PathData> {
        self.paths.iter().find(|p| p.entity == entity)
    }
    pub fn kind(&self) -> &'static str {
        if self.name.starts_with("LV_ENV") {
            "environment"
        } else if self.name.starts_with("LV_MAP") {
            "map (rail, paths, spawns)"
        } else if self.name.starts_with("LV_SND") {
            "sound"
        } else {
            "other"
        }
    }
}

/// Test aid: every spawn component's fields as text (one line per spawn entity, then one per record and link), with
/// the number of places in the file that hold the entity's hash or node id. Slot types follow the inferred schema.
pub fn spawn_records(bytes: &[u8]) -> String {
    let buf = Buf(bytes);
    let Some(root) = buf.root() else { return String::new() };
    let nodes = root.tables(3);
    let node_of: HashMap<u32, u32> = nodes.iter().filter_map(|n| Some((n.u32(2)?, n.u32(1)?))).collect();
    let count = |v: u32| (0..bytes.len() / 4).filter(|i| u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()) == v).count();
    let field = |t: &Table, s: usize| -> String {
        match s {
            9 | 11 => format!("{:?}", t.str(s).unwrap_or("")),
            3..=8 | 14 | 15 => format!("{}", t.f32(s).unwrap_or(f32::NAN)),
            13 | 16 | 18 | 19 | 24 | 26 => format!("{}", t.u8(s).unwrap_or(0)),
            _ => format!("{:#x}", t.u32(s).unwrap_or(0)),
        }
    };
    let mut out = String::new();
    for (ei, e) in root.tables(2).iter().enumerate() {
        let hash = e.u32(1).unwrap_or(0);
        let comps: Vec<(usize, Table)> = e.tables(0).iter().filter_map(component_body).collect();
        let Some((_, t)) = comps.iter().find(|c| c.0 == 10) else { continue };
        let kinds: Vec<String> = comps.iter().map(|c| c.0.to_string()).collect();
        let node = node_of.get(&hash).copied().unwrap_or(0);
        out += &format!(
            "entity {ei} hash {hash:#x} (seen {}) node {node:#x} (seen {}) kinds [{}] s0 {:#x} s5 {:?}\n",
            count(hash),
            count(node),
            kinds.join(","),
            t.table(0).and_then(|x| x.u32(0)).unwrap_or(0),
            t.u8(5)
        );
        for r in t.tables(3) {
            let f: Vec<String> = (0..r.slot_count()).filter(|&s| r.has(s)).map(|s| format!("{s}={}", field(&r, s))).collect();
            out += &format!("  rec {}\n", f.join(" "));
        }
        for r in t.tables(4) {
            let f: Vec<String> = (0..r.slot_count())
                .filter(|&s| r.has(s))
                .map(|s| if s == 1 { format!("1={}", r.u8(1).unwrap_or(0)) } else { format!("{s}={:#x}", r.u32(s).unwrap_or(0)) })
                .collect();
            out += &format!("  link {}\n", f.join(" "));
        }
    }
    out
}

/// Test aid: where a u32 value appears in a levelb, as the schema path of the smallest table or scalar vector that
/// holds it (`?` when none does). Walks every table reachable from the root by the inferred schema.
pub fn find_refs(bytes: &[u8], v: u32) -> Vec<String> {
    let schema = crate::grow::Schema::levelb();
    let buf = Buf(bytes);
    let Some(root) = buf.root() else { return vec![] };
    let mut spans: Vec<(usize, usize, String)> = vec![];
    fn walk(schema: &crate::grow::Schema, t: Table, ty: &str, path: String, spans: &mut Vec<(usize, usize, String)>) {
        spans.push((t.pos, t.pos + t.inline_size(), path.clone()));
        for s in 0..t.slot_count() {
            let Some(ft) = schema.field_type(ty, s) else { continue };
            let inner = ft.trim_matches(|c| c == '[' || c == ']');
            let is_table = inner.starts_with("levelb_") || inner == "LevelData";
            if !is_table {
                if let (true, Some((p, n))) = (ft.starts_with('['), t.vec(s)) {
                    spans.push((p, p + 4 * n, format!("{path}.{s}[]")));
                }
                continue;
            }
            if ft.starts_with('[') {
                for (i, c) in t.tables(s).into_iter().enumerate() {
                    walk(schema, c, inner, format!("{path}.{s}[{i}]"), spans);
                }
            } else if let Some(c) = t.table(s) {
                walk(schema, c, inner, format!("{path}.{s}"), spans);
            }
        }
    }
    walk(&schema, root, "LevelData", "root".into(), &mut spans);
    let mut out = vec![];
    for i in 0..bytes.len() / 4 {
        let o = 4 * i;
        if u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) != v {
            continue;
        }
        let best = spans.iter().filter(|s| s.0 <= o && o < s.1).min_by_key(|s| s.1 - s.0);
        out.push(match best {
            Some(s) => format!("{o:#x} {} +{}", s.2, o - s.0),
            None => format!("{o:#x} ?"),
        });
    }
    out
}

/// Test aid: root list 4 entry `k` (an event-graph node: id in s0, items in s1) with every item's tag, kind slot and
/// raw u32 fields.
pub fn event_dump(bytes: &[u8], k: usize) -> String {
    let buf = Buf(bytes);
    let Some(e) = buf.root().and_then(|r| r.tables(4).get(k).copied()) else { return format!("event {k}: none\n") };
    let mut out = format!("event {k} id {:#x} items {}\n", e.u32(0).unwrap_or(0), e.tables(1).len());
    for (i, it) in e.tables(1).iter().enumerate() {
        let tag = it.u8(0).unwrap_or(0);
        let body = component_body(it);
        let f = body
            .map(|(s, t)| {
                let v: Vec<String> = (0..t.slot_count()).filter(|&q| t.has(q)).map(|q| format!("{q}={:#x}", t.u32(q).unwrap_or(0))).collect();
                format!("kind {s} {}", v.join(" "))
            })
            .unwrap_or_default();
        out += &format!("  [{i}] tag {tag} {f}\n");
    }
    out
}

/// Test aid: index in root list 4 of the event-graph node with id `id`.
pub fn event_index(bytes: &[u8], id: u32) -> Option<usize> {
    Buf(bytes).root()?.tables(4).iter().position(|e| e.u32(0) == Some(id))
}

/// The spawn whose appear conditions are exactly the signal the rail sets at its first point record, as an index in
/// the root entity list. A Pokémon spawn lists its appear conditions in s4 as (signal hash s0, test s1, value s2). The
/// rail's point records name event-graph nodes (root list 4 by id), and a kind 3 item there sets a signal (s0) to a
/// value (s1): Florio leg 1 sets 0x07444cbb = 1 at its first point and spawns that need only that signal (the Pichu
/// group, 1:0) are out from the start. Copies take these conditions, so they show whatever their source waits for.
pub fn start_conds_donor(bytes: &[u8], rail: u32) -> Option<usize> {
    let root = Buf(bytes).root()?;
    let ents = root.tables(2);
    fn body<'a>(e: &Table<'a>, kind: usize) -> Option<Table<'a>> { e.tables(0).iter().filter_map(component_body).find(|c| c.0 == kind).map(|c| c.1) }
    let rail_t = ents.iter().filter(|e| e.u32(1) == Some(rail)).find_map(|e| body(e, 8))?;
    let events = root.tables(4);
    let seg = rail_t.tables(1).into_iter().next()?;
    for rec in seg.tables(2) {
        for item in rec.tables(0) {
            let Some(id) = item.u32(1) else { continue };
            let Some(ev) = events.iter().find(|e| e.u32(0) == Some(id)) else { continue };
            for it in ev.tables(1) {
                let Some((3, set)) = component_body(&it) else { continue };
                let (key, val) = (set.u32(0)?, set.u32(1).unwrap_or(0));
                let donor = ents.iter().position(|e| {
                    body(e, 10).is_some_and(|sp| {
                        let c = sp.tables(4);
                        c.len() == 1 && c[0].u32(0) == Some(key) && c[0].u32(2).unwrap_or(0) == val && c[0].u8(1).unwrap_or(0) == 0
                    })
                });
                if donor.is_some() {
                    return donor;
                }
            }
        }
    }
    None
}

/// A spawn entity's appear conditions (signal, test, value) and whether any of its records links a path.
pub fn spawn_conds(bytes: &[u8], entity: usize) -> Option<(Vec<(u32, u8, u32)>, bool)> {
    let e = *Buf(bytes).root()?.tables(2).get(entity)?;
    let sp = e.tables(0).iter().filter_map(component_body).find(|c| c.0 == 10)?.1;
    let conds = sp.tables(4).iter().map(|c| (c.u32(0).unwrap_or(0), c.u8(1).unwrap_or(0), c.u32(2).unwrap_or(0))).collect();
    Some((conds, sp.tables(3).iter().any(|r| r.has(2))))
}

/// The scene node id of the entity with hash `hash`.
pub fn node_of(bytes: &[u8], hash: u32) -> Option<u32> {
    Buf(bytes).root()?.tables(3).iter().find(|n| n.u32(2) == Some(hash))?.u32(1)
}

/// The signal and value set by the first kind 3 item among the events the rail's point records name, in rail order:
/// on Florio leg 1, 0x07444cbb = 1 at the first point. Spawns waiting on it are out from the ride's start.
pub fn start_signal(bytes: &[u8], rail: u32) -> Option<(u32, u32)> {
    let root = Buf(bytes).root()?;
    let ents = root.tables(2);
    let rail_t = ents.iter().filter(|e| e.u32(1) == Some(rail)).find_map(|e| e.tables(0).iter().filter_map(component_body).find(|c| c.0 == 8).map(|c| c.1))?;
    let events = root.tables(4);
    let seg = rail_t.tables(1).into_iter().next()?;
    for rec in seg.tables(2) {
        for item in rec.tables(0) {
            let Some(ev) = item.u32(1).and_then(|id| events.iter().find(|e| e.u32(0) == Some(id))) else { continue };
            for it in ev.tables(1) {
                if let Some((3, set)) = component_body(&it) {
                    return Some((set.u32(0)?, set.u32(1).unwrap_or(0)));
                }
            }
        }
    }
    None
}

/// Signal 0xf3ef63a3: on most spawns with a test and a value from 1 to 3, likely the course's research level.
pub const LEVEL_SIGNAL: u32 = 0xf3ef63a3;

impl Level {
    /// Whether spawn `i` is out from the ride's start on every research level and stands at its own point: it waits
    /// for the rail-start signal and nothing else, apart from a research-level test that every level passes (test 5
    /// with value 1 or less, test 3 with value 3 or more; read as at-least and at-most, an assumption from the data),
    /// and it has no route. Copies of other spawns may wait on signals the ride never sets, or walk their source's route.
    pub fn always_on(&self, i: usize) -> bool {
        let (Some(s), Some((key, val))) = (self.spawns.get(i), self.start_signal) else { return false };
        if s.path.is_some() || s.pos_from_path || s.alive_off.is_some() {
            return false;
        }
        let ok = |&(k, t, v): &(u32, u8, u32)| (k == key && t == 0 && v == val) || (k == LEVEL_SIGNAL && ((t == 5 && v <= 1) || (t == 3 && v >= 3)));
        s.conds.iter().any(|c| c.0 == key && c.2 == val) && s.conds.iter().all(ok)
    }
}

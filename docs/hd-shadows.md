# HD shadows

Status (2026-11-15): Stage A (upscale, every course, background build) works and is committed. Stage B (a real GPU ray-traced re-bake) is a working tool that is still being calibrated. Off by default, opt-in, local only.

Goal: sharper, correct sun shadows on every course and time of day, built from the player's own game files in the background. The game's scenery shadows are baked into low-resolution per-mesh textures, so close up they are blocky and soft in the wrong places.

## What the game stores

Every lightmapped mesh object of a course has baked textures in the course pack
(`nx/Pack/LevelComposite/master/LC_<id>.drp/`), named

`<level>^<model>^<hash>^<shape>^<n>^Shadow.nutexb` and `<level>^<model>^<hash>^<shape>^<n>^<k>^Lightmap.nutexb`

- `<model>` is an environment model (`SM_ENV_001_1_Ground`), `<shape>` and `<n>` are the mesh object name and subindex
  inside its `*_LightmapUV.numshb`. Environment models are placed at the identity transform, so their vertices are already
  in world space; every object has a second UV set (`LightMapTextureCoordinate1`) for the baked textures.
- **Shadow** is BC3 (sRGB) with the shadow in alpha and black colour, one mip level. Florio Day leg 1: 328 textures,
  64 to 2048 pixels square. The alpha is almost binary (hard edges, foliage cut-outs), so the game's own look is
  "crisp but blocky".
- **Lightmap** `k = 0` is BC6H bounced light, `k = 1..3` are signed directional terms. The Lighting row of the HD textures
  pack (owned by the hdtex work) upsamples `k = 0`; this feature leaves the light maps alone.
- All courses together: 4,578 Shadow and 9,738 Lightmap textures.
- The only dynamic shadow is one 1024 map around the subject; PCSS in Enhanced lighting only filters that map, so trees,
  rocks and stairs stay as baked.

## What the rival does (NewSnapRecomp 0.9.15, MIT; ideas only, nothing copied)

`newsnap/hdshadows.py` runs Real-ESRGAN over the baked textures: light maps on a log scale with gutter fill, shadow alpha
masks clamped to the original's min/max, soft half-tone regions kept as plain bicubic. It cannot add information.

## Stage A: upscale, read from the game files, every course (done)

Built into the hdtex pipeline (`builder/snapbuild/hdtex*.py`), no model and no play-through:

```
snap_builder.py hdtex --level hd --cats shadow --from-romfs <extracted romfs folder> --pack-id hd-shadows --pause-game [--json]
```

- `shadow` is its own texture category. The textures pack never builds it; the HD shadows pack (`hd-shadows`) only builds it.
- Levels: Sharp and HD 2x, Ultra 4x, Custom `shadow.scale=N` (`shadow.strength=0` is plain enlargement, de-ringed). Shadow maps
  stop at 2048 pixels, so an original that is already 2048 stays as the game has it.
- `process_shadow`: Lanczos enlargement kept inside the original's local min/max (no ringing, the amount of shadow stays the
  game's), then hard edges, and only those, are steepened by the scale; soft half-tones stay plain. Like the originals, the
  output keeps one mip level.
- `--from-romfs` reads the course archives directly: `scripts/drp_unpack.py --name '\^Shadow\.nutexb$'` decodes the 4,578
  shadow maps of the 29 course packs (1.3 GB, 64 s) into the work folder, so nothing has to be played first and no unpacked
  game tree is needed. `--from-data` takes an already unpacked tree instead.
- Background: BelowNormal, `--pause-game` waits while `SnapRecomp.exe` or `snap_boot.exe` runs, and every finished texture is
  recorded, so a stop or a crash resumes where it left off ("N of M already up to date").
- `--json` prints `{"progress": {...}}` lines and a final `{"done": {...}}` for the launcher's progress bar; `--dry-run` prints
  `{"plan": {...}}`. Each pack keeps its own work folder, so this build never touches the HD textures state.

On the reference PC (4,493 of 4,578 maps are planned; 16 are skipped by the classifier and 69 are 2048 already): one course
(203 maps) built at about 340 maps a minute, so the estimate for all courses was about 13 minutes of build time and 3.8 GB on
disk at HD. Measured for all of them (2026-11-16, CPU only, three runs because of `--limit` chunks and a resume): 4,493 maps built,
0 failed, 3.9 GB on disk, 12.7 minutes (3.7 + 5.9 + 3.1).

| | NewSnapRecomp 0.9.15 | This build |
| --- | --- | --- |
| Every course at install, no play-through | yes | yes (`--from-romfs`) |
| Painted shadows on stairs, decks, rocks, ground | yes | yes, every per-mesh sun-shadow map of every course |
| Edges cleaned, soft foliage left soft | yes (ESRGAN, clamped) | yes (clamped Lanczos, hard edges only steepened) |
| Pauses when the game starts, resumes | yes | yes |
| Time | about 35 min, RTX 4060 | 12.7 min measured, CPU only (4090 PC) |
| Disk | 6.3 GB | 3.9 GB at HD |
| Progress bar | 0.9.20 | JSON progress events; launcher row pending |

Result on Florio Day (crops of the same texture, original at 4x nearest | plain Lanczos | Stage A): Stage A keeps the
game's edges where Lanczos blurs them and is smoother than nearest. `A:\AI\Recomps\snap-hdshadows\cmp_stageA.png` (local only).

### In-game check (Florio Day, 2026-11-15)

Two frozen-time captures of the same rail position with `host/ab_capture.ps1`, one with an empty mods folder and one with the
HD shadows pack (`host/routes/hds_florio.txt` is `core_florio_a` without the camera sweep, so both runs show the same view).
The pack loads, every ground and tree shadow is where it was, and nothing is missing or shifted. At 4K on this view the two
frames are not visibly different: the ground shadows here are mostly soft and come from the light maps, the Laplacian energy
of the ground band is the same (19.76 against 19.76), so Stage A's gain shows up only on the hard-edged cut-outs, which are
clearest in the texture crops (`cmp_stageA.png`). Stage B has to beat that before it is rolled out.

Other courses, in game (2026-11-16): the same pair of runs for Jungle and Sands loaded the all-course pack without errors, but
a matched Off and On frame was not obtained. The route's end-of-ride moment drifts with machine load (one capture landed on the
pause menu, one on a different scene), so those frames cannot be compared pixel for pixel. Only the Florio pair above is a
matched in-game view.

Every course, from the files (2026-11-16, `scripts/hd/hdshadows_verify.py` on a seeded sample of 12 maps per pack, 326 maps over all 29 packs):
each output shrunk back to the original size matches the original alpha, mean absolute difference 0.0032 overall (worst pack
0.0093), at least 99.2% of pixels on the same side of 50% in every map, and the half-tone share stays close to the original
(for example 4.9% to 5.1% on LC_001_A). Every sampled map is exactly 2x the original size. No size mismatches.

Harness caveat: `SNAP_MODS_AB` (the same-frame mod swap) drops the ground shadows in the swapped frame even for a same-size
re-encode of the original alpha, so it cannot judge Shadow textures. Use separate frozen-time runs as above. The photo
check stays inconclusive on this route (it takes few shots to keep film).

## Stage B: a real re-bake on the GPU (every course, 2026-11-21)

`tools/hd-shadows/` (Rust, `ash`, Vulkan ray query; `build.rs` compiles the shaders with glslc). The course geometry is read
with the level editor's readers, every level of a course pack is loaded (each time-of-day level has its own sun), and two
acceleration structures hold the environment (sky and water left out): one-sided geometry and cut-out cards in one, culled per
ray by the level's flags, and two-sided geometry in an instance with culling off. Cut-out materials (alpha-tested foliage)
come from each material's `baseColorTexture` alpha (`scripts/hd/hdshadows_alpha.py` writes the masks; BC1, BC3 and BC7) and
are traced as non-opaque geometry, confirmed in the ray query where alpha is over 102/255. Each texel of each Shadow texture
is rasterized in the lightmap UV set (the last one, no V flip) and traced to the sun through a disc of the real sun's size
(0.27 degrees, 32 samples, Vogel disk rotated per texel). File names that carry an instance number (`GrassX3` for `GrassX31`)
are matched by prefix, so every Shadow file of Florio Day (328 of 328) finds its mesh.

**Calibration** (`hd-shadows calib`, per level): a 4 degree grid over the sky on about 150,000 thinned texels, for 4 culling
flag sets and both polarities, in batched dispatches (many sun directions per dispatch, about 100 s per course), then the best
4 refined at 1 and 0.25 degrees, then the ray bias and the penumbra radius. Only texels the game shows lit by the sun are
scored: covered, facing the sun (the game applies N.L at runtime, so back faces are free), and on the solid part of a card.
Flags 3 (no N.L in the bake, back faces culled) fit best almost everywhere; fitting two-sided models one by one gave no gain on
Florio and is opt-in (`--fit-two-sided`). Result: `tools/hd-shadows/sun.tsv`, the table below.

**Bake and fallback** (`hd-shadows bake`, then `scripts/hd/hdshadows_pack.py`): each map is baked at 2x (HD) or 4x (Ultra)
the original size, at most 4096, then scored shrunk back to the original size against the original on the same texels as
`calib` (`report.tsv`). The packer uses the re-bake only where it scores balanced accuracy 0.85 or more and agreement 0.88 or
more (fewer than 32 scored texels: agreement 0.9); every other map is the Stage A file. Inside a re-baked map, only the scored
texels (sun-facing, solid; `<stem>.care.png` from the bake) take the re-bake: back faces, gutters and see-through card parts
keep the Stage A value (the game's own map, enlarged, when there is no Stage A file), so nothing the score did not judge
changes. The 15 non-square maps (LC_005_1, LC_009) keep Stage A.

Result, all 29 packs at HD (2026-11-21, RTX 4090, BelowNormal): 4,578 maps; 2,585 re-baked, 1,981 Stage A, 12 left as the
game has them (no Stage A file and no passing re-bake). Bake 54 minutes (a second 21-minute pass added the scored-texel masks; a fresh run makes both in one pass), pack
5.8 GB (Stage A 3.9 GB).
`hdshadows_verify.py` on every map of the pack: mean absolute difference 0.0085 against the originals (Stage A 0.0032), worst
map agreement 0.922 (Florio Day 0.952). What falls back: the trees, flowers and grasses whose original shadows are painted or
blocky per island (Florio `Flower2`/`Flower3` near 0.6, the seasonal trees of LC_006 0 of 95, `GrassX` 20 of 114). What
re-bakes: rock, cliff, ground, cave, wall, crystal and building geometry (`Cave`, `WallrockA`, `CrystalA` 100%).

### In-game check (2026-11-21)

Frozen-time 4K captures (`host/ab_capture.ps1`, 3840 x 2160, render scale 2, hidden and muted, `SNAP_MODS_DIR` set to a
folder with only the pack under test): Florio Day with Stage A and with the re-bake (`hds_florio`, ride 40), and the re-bake
alone on Blushing Beach (`core_beach_0`, ride 3), Outaway Cave (`core_cave_0`, ride 10) and Florio Night (`live_florio_night`,
ride 40). The pack loads (4,566 overrides), every ground, rock and tree shadow is where it was, and nothing is missing, shifted
or speckled. At 4K the Florio Day pair is not visibly different, as with Stage A against the original: most of what the
player sees is soft light-map shading, and the maps that would change the most (foliage) are the ones that fall back. In the
textures the re-bake keeps the originals' shapes, loses their per-texel stair steps on rock and ground, and adds thin casters
the originals lost (vines and branch tips in the cave). Scoring: `florio_eval` with only the re-baked pack reached
`ui=evaluation:Score` and the end of the route (exit 0). Frames and the sheet stay local:
`analysis/hdshadows/hdshadows_stageB_contact.png`. Harness note: `ab_capture.ps1`'s compare step needs PIL, which
`tools/venv-recomp` does not have; `host/ab_compare.py` runs with a Python that has it.

Design rule for the runtime and for later (moving sun, time of day, cloud shadows): the baked sun-shadow factor stays its
own texture, separate from the light map and the ambient term, and the bake takes the sun direction as an argument.

## Sun per course

Fitted by `calib` per level (azimuth and elevation in degrees, culling flags, balanced accuracy of the fit against the
originals on sun-facing texels). Mean 0.902; the lowest are LC_005_2_A 0.820, LC_001_B leg 1 0.834, LC_007_1_B 0.835 and
LC_005_2_B 0.838, below Florio Day leg 1 (0.841): their maps that miss the 0.85 bar per map use Stage A.

| Course pack | Level | Azimuth | Elevation | Flags | Fit |
| --- | --- | --- | --- | --- | --- |
| LC_001_A | LV_ENV_001_1_A | 5.25 | 47.00 | 3 | 0.841 |
| LC_001_A | LV_ENV_001_2_A | 237.50 | 79.25 | 3 | 0.902 |
| LC_001_B | LV_ENV_001_1_B | 107.75 | 59.75 | 3 | 0.834 |
| LC_001_B | LV_ENV_001_2_B | 11.75 | 24.50 | 3 | 0.952 |
| LC_001_C | LV_ENV_001_1_C | 227.25 | 29.75 | 3 | 0.879 |
| LC_003_1_A | LV_ENV_003_1_A | 352.25 | 44.25 | 3 | 0.849 |
| LC_003_1_B | LV_ENV_003_1_B | 313.75 | 39.75 | 3 | 0.853 |
| LC_003_2_A | LV_ENV_003_2_A | 43.50 | 69.75 | 3 | 0.882 |
| LC_003_2_B | LV_ENV_003_2_B | 350.50 | 7.25 | 3 | 0.942 |
| LC_004_1_A | LV_ENV_004_1_A | 138.00 | 62.50 | 5 | 0.889 |
| LC_004_3_C | LV_ENV_004_3_C | 198.25 | 69.25 | 3 | 0.941 |
| LC_005_1_A | LV_ENV_005_1_A | 17.75 | 69.50 | 3 | 0.853 |
| LC_005_1_B | LV_ENV_005_1_B | 290.00 | 54.25 | 3 | 0.877 |
| LC_005_2_A | LV_ENV_005_2_A | 174.50 | 72.25 | 3 | 0.820 |
| LC_005_2_B | LV_ENV_005_2_B | 193.50 | 66.75 | 3 | 0.838 |
| LC_006_3_C | LV_ENV_006_3_C | 211.75 | 70.00 | 3 | 0.976 |
| LC_006_A | LV_ENV_006_1_A | 308.75 | 69.50 | 3 | 0.961 |
| LC_006_A | LV_ENV_006_2_A | 309.00 | 69.75 | 0 | 0.864 |
| LC_007_1_A | LV_ENV_007_1_A | 104.50 | 23.50 | 0 | 0.903 |
| LC_007_1_B | LV_ENV_007_1_B | 225.50 | 25.75 | 5 | 0.835 |
| LC_007_2_A | LV_ENV_007_2_A | 178.25 | 47.00 | 0 | 0.916 |
| LC_007_2_B | LV_ENV_007_2_B | 108.00 | 59.75 | 0 | 0.906 |
| LC_008_3_C | LV_ENV_008_3_C | 197.50 | 69.50 | 3 | 0.925 |
| LC_008_A | LV_ENV_008_1_A | 277.50 | 43.00 | 3 | 0.951 |
| LC_009_A | LV_ENV_009_1_A | 133.50 | 46.75 | 3 | 0.854 |
| LC_009_B | LV_ENV_009_1_B | 252.75 | 45.75 | 3 | 0.891 |
| LC_010_1_A | LV_ENV_010_1_A | 228.50 | 75.50 | 3 | 0.971 |
| LC_010_3_C | LV_ENV_010_3_C | 103.50 | 1.25 | 0 | 0.983 |
| LC_011_3_C | LV_ENV_011_3_C | 155.25 | 85.00 | 3 | 0.950 |
| LC_011_A | LV_ENV_011_1_A | 145.75 | 41.50 | 3 | 0.958 |
| LC_101_A | LV_ENV_101_1_A | 145.25 | 50.50 | 3 | 0.878 |
| LC_103_A | LV_ENV_103_1_A | 331.00 | 62.00 | 5 | 0.999 |

## Pieces

| Piece | Where |
| --- | --- |
| Stage A (shadow category, `--from-data`, `--pause-game`) | `builder/snapbuild/hdtex*.py`, tests in `builder/tests/test_hdtex.py` |
| Bake tool (Rust, ray query) | `tools/hd-shadows/` (`survey`, `calib`, `bake`), shader `shaders/bake.comp` |
| Originals dump (calibration, sizes) | `scripts/hd/hdshadows_orig.py` |
| Packer (BC3 and mips into a mod pack) | `scripts/hd/hdshadows_pack.py` |
| Pack check (output shrunk to original size vs original alpha) | `scripts/hd/hdshadows_verify.py` |
| Re-bake in the builder (`hdtex --shadow-source rebaked`) | `builder/snapbuild/hdshadows_rebake.py` (pack `hd-shadows-rebaked`), cut-out masks `scripts/hd/hdshadows_alpha.py` |
| Launcher row | "HD shadows": Off / Upscaled / Re-baked, then the size (Sharp, HD, Ultra) |

Output only goes under the player's local data folder (`%APPDATA%\SnapRecomp\mods\hd-shadows` and `hd-shadows-rebaked`, only one of them on at a time; a work folder
for progress); none of it is committed.

## Shadow resolution row (1024 / 2048 / 4096), tested on every course (2026-12-09)

The Graphics row "Shadow resolution" (`gfx_shadow_res`, env `SNAP_SHADOW_RES`) sets the size of the game's 1024x1024 moving-shadow map (the `rp 1024x1024 c0 f0 z` pass).
1024 is the game's own and the default; 2048 and 4096 are the two choices above it (512 and 8192 are not offered). It is not part of any preset.
Test tool: `scripts/shadowcmp` (Rust, reads PNGs only); routes: `host/routes/sr_core_*.txt` (full ride, state-driven, `unlock_all_claimed` fixture) and `sr_ab_core_*.txt` (for `host\ab_capture.ps1`).

How it was measured, per course:

1. **Full ride at each size**, game state driven to the end of the course (`sr_core_<course>`, 640x360 hidden muted, frame cap 60, `SNAP_NEO_SPEED=3`; the brief said 30, but 30 made the routes miss their 590 s limit).
   Pass: exit 0, `end of route reached`, and the same ordered list of UI transitions (hash below). 45 of 45 runs finished.
2. **Frozen-frame compare at two moments of the ride** with `host\ab_capture.ps1 -Effect opts -Values 'gfx_shadow_res=-|gfx_shadow_res=2048|gfx_shadow_res=4096'` (the first value repeated as a control): game time is frozen, the row is switched live and the same frame is dumped at 1920x1080.
   FREEZE CHECK passed in all 30 captures. `shadowcmp diff` leaves out pixels that animate (first against the control) and the teal scan ring; it reports the share of pixels that changed by more than 24/255 ("changed>24"), the most-changed window and the share of near-black pixels, which I also looked at as images (the zoomed difference sheet) for the largest cases.
3. **Cost**: GPU ms of the shadow pass per frame at each size, from the same captures (mean of the two moments; one game at a time, frame cap 60).

Run-to-run image pairing is not used: rides are driven by game time and the taps by present count, so the same present of two runs is a different moment.

| Course | 1024 / 2048 / 4096 end state | Defect seen | Shadow pass GPU ms/frame (1024 / 2048 / 4096) | Pixels changed >24/255, 4096 vs 1024 (max of 2 moments) |
|---|---|---|---|---|
| Florio Day A | same, same, same | none | 0.020 / 0.022 / 0.025 | 0.012% |
| Florio Day B | same | none | 0.025 / 0.035 / 0.058 | 0.001% |
| Florio Day C | same | none | 0.015 / 0.017 / 0.018 | 0.000% |
| Badlands | same | none | 0.027 / 0.032 / 0.056 | 0.045% |
| Beach | same | none | 0.020 / 0.026 / 0.041 | 0.089% |
| Cave | same | none | 0.036 / 0.052 / 0.087 | 0.000% (no moving shadow in view) |
| Jungle | same | none | 0.023 / 0.026 / 0.035 | 0.000% |
| Reef | same | none | 0.010 / 0.012 / 0.014 | 0.000% |
| River | same | none | 0.019 / 0.019 / 0.026 | 0.000% |
| Ruins | same | none | 0.029 / 0.032 / 0.049 | 0.103% (the scan ring, not a shadow) |
| Sands | same | none | 0.022 / 0.037 / 0.070 | 0.116% (mostly the scan ring) |
| Seafloor | same | none | 0.022 / 0.027 / 0.033 | 0.031% |
| Snow | same | none | 0.034 / 0.051 / 0.097 | 0.000% |
| SSP | same | none | 0.031 / 0.029 / 0.043 | 0.004% |
| Volcano | same | none | 0.028 / 0.041 / 0.075 | 0.186% (a soft shadow edge that becomes crisp) |

"Same" means every full ride ended with exit 0 and the identical 12-step UI transition list (hash `02CDD330`), and the rail restart times agree within 0.7 s between sizes (for example Florio A 115.73 / 115.58 / 115.71 s).

Findings:

* No shadow acne, no peter-panning, no missing or flickering shadow and no new black area in any of the 30 captures (near-black share identical at every size, at most 0.53%, and only in the dark cave and snow frames).
* What changes is the edge: at 1024 the edge of the moving shadow is soft, at 2048 and 4096 it is crisper (volcano is the clearest case). The change touches well under 0.2% of the frame, because the shadow shader's blur window is fixed in UV space and the maps are small in the frame. 4096 adds almost nothing over 2048 in these scenes; in the one pair compared directly (Florio A ride40) 2048 and 4096 differ by 0.000%.
* Cost is below 0.1 ms per frame at 4096 in every course (largest: snow 0.097, cave 0.087); whole-frame GPU time moves by more than that from run to run, so the whole-frame cost is lost in the noise. The machine was shared with other jobs, so absolute frame times in the run logs are not a measure.
* Two ab moments showed no shadow pass at all (Florio C ride40 and reef ride50); the other moment of each course has one.
* A first batch of ab captures was discarded: the driver had `SNAP_SHADOW_RES` set in its environment, which beats the setting, so all four states rendered at 2048. They sit in `analysis/shadowres/ab_invalid` and were redone in fresh processes. The shadow-pass label in each result (`1024x1024`, `2048x2048`, `4096x4096`) is the check that the size really changed.

Scored route (`florio_eval`, the post-tutorial fixture, one photo run to the professor): both the 1024 run and the 4096 run reached `wait 'ui=evaluation:End' met` and exited 0 (run ids 0-20261209_061633 and 0-20261209_061949).
The log does not print the score values. The 4096 run took two photos through the evaluation and the 1024 run one (the route's ride is timed by game time, its photo taps by present count), so these two runs are not the same photo; the claim "scores are equal" rests on the score being computed on the CPU from game state (`docs/photo-scoring.md`), with no read-back from the shadow map. It is not a measured score comparison.

Run ids (full rides are `0-20261209_<time>`, ab captures `nl-20261209_<time>`; full rides at 1024 / 2048 / 4096, then the two ab captures). Screenshots and logs: `analysis/shadowres/<course>/<size>/`, ab frames `analysis/boot/route__abcap_<stamp>_nl-<run>_NN.png` (00 = 1024, 01 = 2048, 02 = 4096, 03 = control), result sheets `analysis/shadowres/ab/<course>/` and `analysis/shadowres/diff/`.

| Course | Full rides | ab captures |
|---|---|---|
| Florio A | 001828, 002321, 002752 | 003201 (ride40), 051819 (ride80) |
| Florio B | 003441, 003811, 004132 | 052043, 052232 |
| Florio C | 004554, 040450, 005220 | 052440, 052635 |
| Badlands | 005508, 005956, 010324 | 052842, 053041 |
| Beach | 010647, 011050, 011459 | 053255, 053446 |
| Cave | 011946, 012331, 014120 | 053647, 053851 |
| Jungle | 014531, 014856, 015228 | 054106, 054254 |
| Reef | 015550, 020236, 020641 | 054456, 054704 |
| River | 021057, 022031, 022827 | 054923, 055123 |
| Ruins | 023513, 024213, 024604 | 055323, 055516 |
| Sands | 025231, 025835, 030148 | 055723, 055914 |
| Seafloor | 030523, 030911, 031311 | 060118, 060312 |
| Snow | 031642, 032008, 032433 | 051457, 060515 |
| SSP | 032812, 033245, 033645 | 060730, 060913 |
| Volcano | 034101, 034605, 035132 | 061103, 061324 |

## Shadow distance row (1x / 2x / 4x), tested 2026-12-09

The Graphics row "Shadow distance" (`gfx_shadow_dist`, env `SNAP_SHADOW_DISTANCE`, live) widens the moving shadow map's coverage k times and scales the shadow fade the same way
(`ShadowDistanceOnBind` and `ShadowFadeOnBind` in `runtime/nvn/nvn_draw.cpp`, lookup remap in `nvn_shadowpcf.cpp`). 1x is the game's own and the default (key erased); 2x and 4x are the values the Lighting presets used.
The map stays 1024x1024, so at k = 4 each texel covers 4 times the area. Not part of any preset. Help text says photo scores are not measured; they were not (nothing here reads the shadow map back, but that is reasoning, not a test).

Method as for the shadow resolution row: full rides (`sr_core_*`, frame cap 60, hidden, muted) at 2x and 4x against the 1x rides already recorded above, and `ab_capture` frozen-frame triples (`gfx_shadow_dist=-|2|4`, first value repeated as the control; FREEZE CHECK passed in every capture used) compared with `scripts/shadowcmp diff`.
Night: Florio entry 2 (`core_florio_b`) and Blushing Beach entry 2 (`sr_core_beach_1`, new route); day: Florio entry 1 and Blushing Beach entry 1; Florio entry 3 (Illumina Spot) too.

| Course | Full rides 2x / 4x | Captures (ride seconds) | Changed pixels >24/255, 4x vs 1x | Shadow pass GPU ms (1x / 2x / 4x) | What the frames show |
|---|---|---|---|---|---|
| Florio day | 071254 / 071549 | 40, 80 | 0.003%, 0.004% | 0.0155/0.0135/0.0156, 0.0167/0.0163/0.0137 | grass-blade and Pokemon shadows differ in a few speckles; no acne, no gap |
| Florio night | 073147 / 073450 | 20, 45 | 0.000%, 0.002% | 0.0416/0.0317/0.0288, 0.0219/0.014/0.0167 | the shadow under the Pokemon is a little coarser; none missing |
| Florio Illumina | 074133 / 074410 | 20, 40 | 0.000%, 0.000% | 0.0192/0.022/0.0217, 0.0261/0.0246/0.0114 | identical to the eye |
| Beach day | 080048 / 081402 | 25, 50 | 0.016%, 0.068% | 0.0257/0.0252/0.0249, 0.0277/0.0235/0.0254 | the largest "difference" is the teal scan ring, not a shadow |
| Beach night | 141539 / 143740 | 25, 50, 75 | 0.013%, 0.025%, 0.002% | 0.0218/0.0213/0.0209, 0.0156/0.0163/0.0162, 0.0177/0.0161/0.0153 | at 4x a long ground shadow has a stair-stepped edge (2x: clean). No acne, peter-panning or missing shadow |

Whole-frame GPU time moves by more than the shadow pass between states in the same capture (the machine was shared), so only the shadow-pass column is a cost: it is 0.01 to 0.04 ms per frame at every value and does not rise with k (the map size does not change).

Other courses (ruins, snow, sands, volcano, ssp and the rest of the sweep) also ran 2x and 4x: 33 of 35 full rides in `analysis/shadowdist/results.tsv` reached `end of route reached` with the same 12 UI transitions (hash `02CDD330`).
The two that did not were both volcano:

* 4x (0-20261209_111319, exit 3, stuck before the Course Select panel): a route timeout on a loaded machine, not the setting. The same 4x rerun passed (0-20261209_135923, exit 0, hash `02CDD330`); a 1x rerun then failed too, the second failure (0-20261209_135342, frame time 290 ms, stuck after the title), so the failure follows the machine load.

Findings: the far edge shows no cut-off, popping or seam in any capture; acne and peter-panning did not appear at either value. The only visible cost of 4x is a coarser, stair-stepped shadow edge on long ground shadows (beach night). 2x is clean in every capture viewed. The row's help text says edges close up get rougher.
Frames: `analysis/shadowdist/diff/*.view.png` (first | other | difference), result sheets `analysis/shadowdist/ab/<course>/`, raw frames `analysis/boot/route__abcap_*_nl-<run>_NN.png` (00 = 1x, 01 = 2x, 02 = 4x, 03 = control).
Capture run ids (`nl-20261209_...`): Florio day 071850, 072931; Florio night 073748, 073936; Illumina 074641, 074824; Beach day 081800, 081950; Beach night 145010, 145425, 145651. Beach night 1x ride: 0-20261209_144104.

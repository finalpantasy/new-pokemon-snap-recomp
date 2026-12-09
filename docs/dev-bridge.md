# Dev bridge: drive a running game from the command line

Boot the game once into a course, stop it at a rail point, then test graphics options and editor packs in seconds per frame instead of a
3 to 5 minute scripted ride per check. Built on the `SNAP_DEV=1` control channel (`docs/devloop.md`), the in-RAM save state
(`docs/save-states.md`), and the free camera (`docs/freecam.md`). Nothing here runs without `SNAP_DEV=1`.

Parts:

| File | What |
|---|---|
| `runtime/nvn/nvn_devbridge.cpp` | the bridge verbs (below), reached from `ctl_poll` in `nvn_dev.cpp` |
| `runtime/nvn/nvn_dev.cpp` | command files may now hold verbs that take several presents: the lines after one wait for it, and `<pid>.out` is written once the whole file is done (files with only the old verbs answer as before) |
| `tools/snapctl` | Rust CLI: writes the command file, waits for the answer, prints it, exits non-zero on `err` |
| `scripts/devbridge.ps1` | boot script: one hidden, muted, BelowNormal game in a course at a rail point, state `start` saved, idles until `snapctl quit` |

## Verbs

All answers are lines starting `ok` or `err`. A verb that takes presents (marked *) times out after 120 s with `err timeout`.

| Verb | Answer |
|---|---|
| `state save <name>` * / `state load <name>` * | after the save-state worker finished: `ok state load 'start' 412 ms: ...` (one slot; a load of another name is refused) |
| `shot <path.png>` * | a clean shot of the finished 3D scene at render size (no HUD, no host overlay; the free camera's F9 path) written to that path: `ok shot <path> 960x540 present N (M ms)` |
| `opt <settings_key> [<value>]` | sets an F1 option through the menu's own setter (`options_test_set`) and prints the value now in effect and whether it is `live`; rows that need a restart say so and are not applied. Examples: `opt gfx_shadow_res 4096`, `opt gfx_shadow_res default` (the game's 1024), `opt gfx_shadow_dist 2`, `opt gfx_lighting <value>`. The session uses a private `SNAP_CONFIG_DIR`, so the owner's settings never change |
| `freecam on` * / `freecam off` * | the free camera (only during a ride; on stops the NEO-ONE on its rail) |
| `freecam pose` | `ok pose <right> <up> <fwd> <yaw> <pitch> eye <x> <y> <z> frozen <0/1>`: offsets from the rail camera latched at switch-on, as `fcpose` takes them |
| `freecam pose set <right> <up> <fwd> <yaw> <pitch>` * | moves the camera there; answers with the new pose |
| `freeze on` * / `freeze off` * | stops / restarts the game clock (needs the free camera on), so frames of one moment match |
| `wait <presents>` * | answers after that many presents: `ok waited 20 presents 680 ms` |
| `info` * | after 0.5 s: course pack (`LC_<id>_<leg>_<x>`), rail progress and presents since it advanced, free camera and freeze, save-state slot, fps, GPU busy ms (`timing on` first, else `off`) |

The old verbs (`set`, `get`, `list`, `passes`, `overlay`, `timing`, `renderer`, `reload`, `shaders`, `ping`) work in the same files.

Time of day is not a separate control: day and night are different course entries. Pick the night entry with `-Variant night`.

## snapctl

```
cargo build --release --manifest-path tools\snapctl\Cargo.toml
snapctl --ctl <dir> <verb...>                  one command
snapctl --ctl <dir> batch <file> [--keep-going] one per line, each answer with its time; stops at the first err
snapctl --ctl <dir> batch <file> --one         the whole file as one command file (fewest round trips)
snapctl --ctl <dir> quit                       ends the session (the boot script kills its game and releases the lock)
```

`--ctl` defaults to `$env:SNAP_DEV_CTL`; the game pid is the newest `<pid>.info` there (or `--pid`). Exit codes: 0 ok, 1 an `err` answer,
2 usage, 3 timeout or no game.

## Boot script

```powershell
# in the background (it returns when the session ends)
powershell -File scripts\devbridge.ps1 -Course florio -Variant day -Rail 10
Get-Content build\devbridge\session.txt     # status booting|ready|failed|ended, game_pid, ctl <dir>, log, boot_s
```

What it does: waits while `build\play.lock` is held (the owner plays) and for the shared game lock (`-Lock`, mkdir, owner file
`devbridge <course> ...`), polled every 10 s for up to 60 min. Writes a route (Lental Map path per course from `host/routes/core_<course>_0.txt`,
course panel entry, ride to `-Rail`, free camera on), then starts `host\run_boot.ps1` under `turn run --gpu --cpu 4` with `SNAP_DEV=1`,
a private `SNAP_DEV_CTL` (`build\devbridge\ctl_<pid>`), a private `SNAP_CONFIG_DIR`, `SNAP_FAST_BOOT=1`, 960x540 (`-Width/-Height`),
30 fps cap (`-FpsCap`), save fixture `unlock_all`. run_boot keeps the game hidden (ghost desktop), muted (null audio) and BelowNormal.
Once the log says the rail point was reached it sends `freecam on`, `freeze on`, `wait 30`, `state save start`, `info`, writes `status ready`,
and idles. It ends on `snapctl quit`, when the game exits, or after `-IdleMinutes` (30) without a command: it kills only its own game PID
(`taskkill /PID <pid> /T /F`), waits for run_boot to clean up, and removes the lock.

Options: `-Course florio|ssp|beach|reef|seafloor|ruins|cave|snow|volcano|jungle|river|sands|badlands`, `-Variant day|night`, `-Entry <n>`
(course panel entry, overrides the variant), `-Rail <x>` (about 0.9 a second), `-BuildDir` (default `build\w\devbridge`), `-Session <file>`.

## Example A/B session

Shadow resolution 1024 against 4096 on Florio day and Florio night, four frames plus one control frame each (the same setting again, to see
what moves by itself):

```
# ab.txt
opt gfx_shadow_res default
state load start
wait 20
shot A:\tmp\ab\florio_1024.png
opt gfx_shadow_res 4096
state load start
wait 20
shot A:\tmp\ab\florio_4096.png
opt gfx_shadow_res default
state load start
wait 20
shot A:\tmp\ab\florio_1024_ctl.png
```

```powershell
$s = Get-Content build\devbridge\session.txt; $ctl = ($s | Select-String '^ctl (.*)').Matches[0].Groups[1].Value
tools\snapctl\target\release\snapctl.exe --ctl $ctl batch ab.txt
scripts\shadowcmp\target\release\shadowcmp.exe diff A:\tmp\ab\florio_1024.png A:\tmp\ab\florio_4096.png A:\tmp\ab\florio_1024_ctl.png A:\tmp\ab\florio_diff.png
tools\snapctl\target\release\snapctl.exe --ctl $ctl quit
```

Then the same with `-Variant night` in a second session.

## Verified

2026-12-09, build `build\w\devbridge`, two sessions (Florio day to rail 10, Florio night to rail 20), each one game process:

- Boot to `ready`: the game reached the rail point about 230 s after start (fast boot, frame-based route); the setup batch (`freecam on`,
  `freeze on`, `wait 30`, `state save start`, `info`) took 3.2 to 3.8 s; the save 514 ms. `info` reported `pack LC_001_A` (day) and
  `LC_001_B` (night).
- A/B `gfx_shadow_res` default (1024) / 4096 / default again, each frame `opt`, `state load start`, `wait 20`, `shot`: about 2.3 s per frame
  (load 330 to 380 ms, 20 presents 640 ms at the 30 fps cap, PNG write about 1.1 s at 1920x1080), so 4.6 s per A/B pair; the whole
  three-frame batch 7.5 s (day) and 7.7 s (night).
- `shadowcmp diff 1024 4096 1024-control`: day changed>24 0.090%, changed>2 0.59%, mean 0.084, all of it on shadow edges (the most-changed
  window shows only the edges of the Pokémon and tree shadows); night 0.000% / 0.007%: at night this view has no sun-shadow change.
- `freecam pose set 0 2 -4 15 -10` answered with that pose and its eye; `set 0 0 0 0 0` went back to the latched rail pose exactly.
- `timing on` then `info`: fps 30.0, gpu_busy_ms 2.8.
- `snapctl quit`: the boot script killed only its game PID, run_boot cleaned up, the game lock was released.

Not done: `opt gfx_shadow_dist` and `opt gfx_lighting` answer `err unknown option` on this base: those rows are not in `ui_options.cpp`
on main (the option audit branch has them). `opt` works for any row that is there.

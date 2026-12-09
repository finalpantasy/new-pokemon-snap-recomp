# Dev bridge session (docs/dev-bridge.md): boots one hidden, muted, BelowNormal game into a course, rides to a rail point, switches the free
# camera on, freezes the world, saves state "start", then idles until `snapctl quit` (or 30 idle minutes) and kills only its own game PID.
#
#   powershell -File scripts\devbridge.ps1 -Course florio -Variant day -Rail 10
#   powershell -File scripts\devbridge.ps1 -Course florio -Variant night -Rail 20 -Session build\devbridge\night.txt
#
# Run it in the background; it returns when the session ends. Callers read the session file (default build\devbridge\session.txt):
#   status booting|ready|degraded|failed|ended, game_pid, ctl (the private SNAP_DEV_CTL dir: pass it as snapctl --ctl), log (game stderr), started.
# Exit codes: 0 session ended normally, 2 bad arguments, 3 owner is playing (build\play.lock) or game lock busy for 60 min, 4 boot failed.
param(
    [string]$Course = 'florio',            # florio beach ssp jungle river reef seafloor ruins cave snow sands badlands volcano
    [ValidateSet('day', 'night')][string]$Variant = 'day',
    [int]$Entry = -1,                      # course panel entry (0 = first); default: day 0, night 1
    [double]$Rail = 10,                    # rail progress to ride to (about 0.9 a second)
    [string]$Fixture = 'unlock_all',
    [string]$BuildDir = 'build\w\devbridge',
    [int]$Width = 960, [int]$Height = 540, [int]$FpsCap = 30,
    [string]$Session = 'build\devbridge\session.txt',
    [string]$Ctl = '',                     # default: build\devbridge\ctl_<this script's pid>
    [int]$IdleMinutes = 30,
    [int]$BootMinutes = 10,
    [string]$Lock = $(if ($env:SNAP_GAME_LOCK) { $env:SNAP_GAME_LOCK } else { 'A:\Temp\claude\s\497542796635\scratchpad\game.lock.d' }),   # shared one-game-at-a-time lock (mkdir)
    [switch]$NoGameLock
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root
$paths = @{ florio = ''; ssp = 'Right'; beach = 'Right Right'; reef = 'Right Right Right'; seafloor = 'Right Right Right Right'; ruins = 'Right Right Right Right Right'
    cave = 'Right Right Right Right Right Up'; snow = 'Right Right Right Right Right Up Up'; volcano = 'Right Right Right Right Right Up Up Left Left Left'
    jungle = 'Up'; river = 'Right Up'; sands = 'Up Up Right'; badlands = 'Up Up Right Right' }   # from host/routes/core_<course>_0.txt
if (-not $paths.ContainsKey($Course)) { Write-Host "unknown course $Course (one of $($paths.Keys -join ' '))"; exit 2 }
if ($Entry -lt 0) { $Entry = if ($Variant -eq 'night') { 1 } else { 0 } }
$snapctl = Join-Path $root 'tools\snapctl\target\release\snapctl.exe'
if (-not (Test-Path $snapctl)) { Write-Host "build snapctl first: cargo build --release --manifest-path tools\snapctl\Cargo.toml"; exit 2 }
$exe = Join-Path $root "$BuildDir\snap_boot.exe"
if (-not (Test-Path $exe)) { Write-Host "no game build at $exe"; exit 2 }

if (-not $Ctl) { $Ctl = Join-Path $root "build\devbridge\ctl_$PID" }
$Session = [IO.Path]::GetFullPath((Join-Path $root $Session))
$dir = Split-Path $Session
New-Item -ItemType Directory -Force $dir, $Ctl | Out-Null
Get-ChildItem $Ctl -File -ErrorAction SilentlyContinue | Remove-Item -Force
$log = Join-Path $Ctl 'boot_trace.log'; $err = Join-Path $Ctl 'boot_stderr.log'
function Write-Session([string]$status, [string]$extra = '') {
    $t = "status $status`ngame_pid $script:gamePid`nctl $Ctl`nlog $err`ncourse $Course $Variant entry $Entry rail $Rail`nstarted $script:started`nupdated $(Get-Date -Format s)`n$extra"
    [IO.File]::WriteAllText("$Session.tmp", $t); Move-Item -Force "$Session.tmp" $Session
}
$script:gamePid = 0; $script:started = Get-Date -Format s
Write-Session 'waiting'

# 1. the owner plays: wait; then the shared game lock (one game at a time), polled every 10 s for up to 60 min
$haveLock = $false
$deadline = (Get-Date).AddMinutes(60)
while ($true) {
    $pl = Join-Path $root 'build\play.lock'
    $playing = $false
    if (Test-Path $pl) { $c = (Get-Content $pl -ErrorAction SilentlyContinue) -join ' '; $playing = -not ($c -match 'pid=(\d+)') -or [bool](Get-Process -Id ([int]$Matches[1]) -ErrorAction SilentlyContinue) }
    if (-not $playing) {
        if ($NoGameLock) { break }
        try { New-Item -ItemType Directory $Lock -ErrorAction Stop | Out-Null; $haveLock = $true; Set-Content (Join-Path $Lock 'owner') "devbridge $Course $Variant pid $PID $(Get-Date -Format s)"; break } catch {}
    }
    if ((Get-Date) -gt $deadline) { Write-Session 'failed' 'reason lock busy or owner playing for 60 min'; exit 3 }
    Start-Sleep -Seconds 10
}

$launcher = $null
try {
    # 2. route: map -> course panel -> entry -> ride -> rail point (state waits, so it holds at any frame rate)
    $route = Join-Path $Ctl 'route.txt'
    $r = @("# fixture: $Fixture", "# dev bridge route (scripts/devbridge.ps1): $Course $Variant entry $Entry to rail $Rail",
        'repeat @f300 @f30000 120 8 A', 'wait ui=map_select:StageSelect timeout=360')
    $f = 90
    foreach ($k in ($paths[$Course] -split ' ' | Where-Object { $_ })) { $r += "@f$f 6 $k"; $f += 90 }
    $r += "@f$f 6 A"; $r += 'wait ui=map_select:CourseSelect timeout=60'
    $f = 90
    for ($i = 0; $i -lt $Entry; $i++) { $r += "@f$f 6 Down"; $f += 90 }
    $r += "@f$($f + 90) 6 A"; $r += 'repeat @f200 @f30000 120 8 A'
    $r += 'wait ride timeout=400'; $r += "wait ride>=$Rail timeout=900"
    $r += '@f0 1 fc=on'    # free camera on at the rail pose the moment the point is reached (the bridge confirms below)
    Set-Content -Encoding ascii $route $r

    # 3. launch: hidden (ghost desktop), muted (null audio), BelowNormal (run_boot), through the machine-wide turn queue
    $cfg = Join-Path $Ctl 'config'; New-Item -ItemType Directory -Force $cfg | Out-Null   # private settings: `opt` never touches the owner's
    $env:SNAP_DEV = '1'; $env:SNAP_DEV_CTL = $Ctl; $env:SNAP_CONFIG_DIR = $cfg
    $env:SNAP_SHADERCACHE_DIR = Join-Path $env:APPDATA 'SnapRecomp\shadercache'   # seed for run_boot's per-slot pipeline cache
    $env:SNAP_WINDOW_W = "$Width"; $env:SNAP_WINDOW_H = "$Height"; $env:SNAP_WINDOW_FRAME_CAP = "$FpsCap"; $env:SNAP_FAST_BOOT = '1'
    $env:SNAP_INPUT_SCRIPT = $route; $env:SNAP_AUDIO_BACKEND = 'null'; $env:SNAP_FREECAM = '1'   # the free camera hotkeys and hook are off by default since 2026-12-08
    $env:SNAP_SHADOW_RES = $null; $env:SNAP_SHADOW_DISTANCE = $null   # an env var would win over `opt`
    $hours = 4   # run_boot's own hard cap; the idle timeout below normally ends the session first
    $rbArgs = "run --gpu --cpu 4 -- powershell -NoProfile -ExecutionPolicy Bypass -File `"$root\host\run_boot.ps1`" -SaveFixture $Fixture -ShotAt 99999 -ShotMax 0 -Timeout $($hours * 3600) -BuildDir `"$root\$BuildDir`" -Log `"$log`""
    $launcher = Start-Process -FilePath 'turn' -ArgumentList $rbArgs -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $Ctl 'launcher.out') -RedirectStandardError (Join-Path $Ctl 'launcher.err')
    $null = $launcher.Handle
    Write-Session 'booting' "launcher_pid $($launcher.Id)"

    # 4. the game pid from its control-channel .info (written at the first present)
    $t0 = Get-Date; $bootEnd = $t0.AddMinutes($BootMinutes + 60)   # + time waiting for a turn
    while (-not $script:gamePid) {
        $info = Get-ChildItem $Ctl -Filter '*.info' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if ($info) { $script:gamePid = [int]$info.BaseName }
        elseif ($launcher.HasExited -or (Get-Date) -gt $bootEnd) { Write-Session 'failed' "reason the game never started (see $Ctl\launcher.out)"; exit 4 }
        else { Start-Sleep -Seconds 2 }
    }
    Write-Session 'booting' "launcher_pid $($launcher.Id)"
    $tBoot = Get-Date
    $rx = [regex]::Escape("wait 'ride>=$Rail' met")
    while (-not ((Test-Path $err) -and (Select-String -Path $err -Pattern $rx -Quiet))) {
        if (-not (Get-Process -Id $script:gamePid -ErrorAction SilentlyContinue)) { Write-Session 'failed' 'reason the game exited during boot'; exit 4 }
        if ((Get-Date) -gt $tBoot.AddMinutes($BootMinutes)) { Write-Session 'failed' "reason the ride did not reach rail $Rail in $BootMinutes min"; throw 'boot timeout' }
        Start-Sleep -Seconds 2
    }
    $bootS = [int]((Get-Date) - $t0).TotalSeconds

    # 5. settle: free camera on (the route asked; confirm), world frozen, a short wait for temporal effects, save state "start"
    $setup = Join-Path $Ctl 'setup.txt'
    Set-Content -Encoding ascii $setup @('wait 10', 'freecam on', 'freeze on', 'wait 30', 'state save start', 'wait 5', 'info')
    $so = & $snapctl --ctl $Ctl --pid $script:gamePid batch $setup 2>&1 | Out-String
    Set-Content (Join-Path $Ctl 'setup.out') $so
    $state = if ($LASTEXITCODE -eq 0) { 'ready' } else { 'degraded' }   # degraded: the game runs, a setup step failed (see setup.out); it still idles for snapctl
    Write-Session $state "launcher_pid $($launcher.Id)`nboot_s $bootS`nsnapctl $snapctl"
    Write-Host "ready: game pid $($script:gamePid), ctl $Ctl, boot $bootS s"

    # 6. idle until quit, the game exits, or no command for $IdleMinutes
    $quit = Join-Path $Ctl 'quit'
    while ($true) {
        if (Test-Path $quit) { Write-Host 'quit requested'; break }
        if (-not (Get-Process -Id $script:gamePid -ErrorAction SilentlyContinue)) { Write-Host 'game exited'; break }
        $last = Get-ChildItem $Ctl -Filter "$($script:gamePid).out" -ErrorAction SilentlyContinue | Select-Object -First 1
        $lastT = if ($last) { $last.LastWriteTime } else { $tBoot }
        if (((Get-Date) - $lastT).TotalMinutes -gt $IdleMinutes) { Write-Host "idle for $IdleMinutes min"; break }
        Start-Sleep -Seconds 1
    }
} finally {
    if ($script:gamePid -and (Get-Process -Id $script:gamePid -ErrorAction SilentlyContinue)) { taskkill /PID $script:gamePid /T /F | Out-Null }
    if ($launcher -and -not $launcher.HasExited) { if (-not $launcher.WaitForExit(90000)) { taskkill /PID $launcher.Id /T /F | Out-Null } }
    if ($haveLock) { Remove-Item (Join-Path $Lock 'owner') -Force -ErrorAction SilentlyContinue; [IO.Directory]::Delete($Lock, $false) }
    Remove-Item (Join-Path $Ctl 'quit') -Force -ErrorAction SilentlyContinue
    $st = (Get-Content $Session -ErrorAction SilentlyContinue | Select-Object -First 1)
    if ($st -notmatch 'failed') { Write-Session 'ended' }
}
exit 0

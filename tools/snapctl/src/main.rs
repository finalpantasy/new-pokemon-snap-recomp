// SPDX-License-Identifier: MIT
// snapctl: talks to a running game started with SNAP_DEV=1 through its control channel (docs/devloop.md, docs/dev-bridge.md).
//
//   snapctl [--ctl <dir>] [--pid <pid>] [--timeout <s>] <verb> [args...]   one command; prints the answer; exit 1 on an `err` line
//   snapctl [--ctl <dir>] batch <file> [--one] [--keep-going]               one command per line (# comments); prints each answer with its
//                                                                           time; stops at the first err unless --keep-going. --one sends the
//                                                                           whole file as one command file (one answer block at the end).
//   snapctl [--ctl <dir>] quit                                              asks the boot script (scripts/devbridge.ps1) to end the session
//
// --ctl defaults to $SNAP_DEV_CTL. The game pid defaults to the newest <pid>.info in that directory. Exit codes: 0 ok, 1 err answer, 2 usage,
// 3 timeout or no game.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::time::{Duration, Instant};

fn usage() -> ! {
    eprintln!("usage: snapctl [--ctl <dir>] [--pid <pid>] [--timeout <s>] <verb> [args...] | batch <file> [--one] [--keep-going] | quit");
    exit(2)
}

fn find_pid(ctl: &Path) -> Option<u32> {
    let mut best: Option<(std::time::SystemTime, u32)> = None;
    for e in fs::read_dir(ctl).ok()?.flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if let Some(stem) = n.strip_suffix(".info") {
            if let Ok(pid) = stem.parse::<u32>() {
                let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                if best.map_or(true, |(bt, _)| t > bt) { best = Some((t, pid)); }
            }
        }
    }
    best.map(|(_, p)| p)
}

// writes <pid>.cmd through a temp name, waits for <pid>.out, returns it
fn send(ctl: &Path, pid: u32, body: &str, timeout: Duration) -> Result<String, String> {
    let cmd = ctl.join(format!("{pid}.cmd"));
    let tmp = ctl.join(format!("{pid}.cmd.tmp"));
    let out = ctl.join(format!("{pid}.out"));
    // a command file the game has not picked up yet: wait for it (another client), then claim the channel
    let t0 = Instant::now();
    while cmd.exists() {
        if t0.elapsed() > timeout { return Err(format!("err timeout: {} was never read (is the game running?)", cmd.display())); }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = fs::remove_file(&out);
    fs::write(&tmp, body).map_err(|e| format!("err write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, &cmd).map_err(|e| format!("err rename to {}: {e}", cmd.display()))?;
    loop {
        if let Ok(s) = fs::read_to_string(&out) { return Ok(s); }
        if t0.elapsed() > timeout {
            let picked = !cmd.exists();
            return Err(format!("err timeout after {:.0} s ({})", timeout.as_secs_f64(), if picked { "the game read the command but did not answer" } else { "the game never read the command" }));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn has_err(s: &str) -> bool { s.lines().any(|l| l.starts_with("err")) }

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut ctl: Option<PathBuf> = std::env::var_os("SNAP_DEV_CTL").map(PathBuf::from);
    let mut pid: Option<u32> = None;
    let mut timeout = Duration::from_secs(180);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ctl" => { i += 1; ctl = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage()))); }
            "--pid" => { i += 1; pid = args.get(i).and_then(|s| s.parse().ok()); if pid.is_none() { usage() } }
            "--timeout" => { i += 1; timeout = Duration::from_secs_f64(args.get(i).and_then(|s| s.parse().ok()).unwrap_or_else(|| usage())); }
            _ => break,
        }
        i += 1;
    }
    let rest = &args[i..];
    if rest.is_empty() { usage() }
    let ctl = ctl.unwrap_or_else(|| { eprintln!("snapctl: no --ctl and SNAP_DEV_CTL is not set"); exit(2) });

    if rest[0] == "quit" {
        let q = ctl.join("quit");
        if let Err(e) = fs::write(&q, "quit\n") { eprintln!("err write {}: {e}", q.display()); exit(3) }
        let t0 = Instant::now();
        while q.exists() {   // the boot script deletes it once the game is gone
            if t0.elapsed() > Duration::from_secs(60) { println!("err quit requested, but no boot script answered in 60 s"); exit(3) }
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("ok quit");
        return;
    }

    let pid = pid.or_else(|| find_pid(&ctl)).unwrap_or_else(|| { eprintln!("err no <pid>.info in {}", ctl.display()); exit(3) });

    if rest[0] == "batch" {
        let file = rest.get(1).unwrap_or_else(|| usage());
        let one = rest.iter().any(|a| a == "--one");
        let keep = rest.iter().any(|a| a == "--keep-going");
        let text = fs::read_to_string(file).unwrap_or_else(|e| { eprintln!("err read {file}: {e}"); exit(2) });
        let t_all = Instant::now();
        let mut failed = false;
        if one {
            match send(&ctl, pid, &text, timeout) {
                Ok(s) => { print!("{s}"); failed = has_err(&s); }
                Err(e) => { println!("{e}"); exit(3) }
            }
        } else {
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
                let t0 = Instant::now();
                match send(&ctl, pid, &format!("{line}\n"), timeout) {
                    Ok(s) => {
                        let ms = t0.elapsed().as_secs_f64() * 1000.0;
                        let first = s.lines().next().unwrap_or("");
                        println!("[{ms:7.0} ms] {line}  ->  {first}");
                        for l in s.lines().skip(1) { println!("              {l}"); }
                        if has_err(&s) { failed = true; if !keep { break; } }
                    }
                    Err(e) => { println!("[timeout] {line}  ->  {e}"); exit(3) }
                }
            }
        }
        println!("batch {} in {:.2} s", if failed { "FAILED" } else { "ok" }, t_all.elapsed().as_secs_f64());
        exit(if failed { 1 } else { 0 });
    }

    let line = rest.join(" ");
    match send(&ctl, pid, &format!("{line}\n"), timeout) {
        Ok(s) => { print!("{s}"); if has_err(&s) { exit(1) } }
        Err(e) => { println!("{e}"); exit(3) }
    }
}

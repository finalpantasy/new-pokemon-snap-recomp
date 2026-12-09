// SPDX-License-Identifier: MIT
// Compares two folders of route screenshots (docs/hd-shadows.md, "Shadow resolution test"). Not game data: it reads PNGs a test run wrote.
//
//   shadowcmp pair <dirA> <dirB> [--win N] [--sheets <outdir>] [--top K]
//       Each shot of A is matched with the most similar shot of B (within +-N places, default: all; the two runs take their shots at the same
//       wall-clock seconds, so the same game moment lands at different places). Matching uses a 4x smaller luma copy, the numbers below use full size. Prints one line per shot of A:
//       idxA  idxB  mad  big%  darkA%  darkB%  near-black pixels (luma < 6) of each, so a new black area shows
//       mad = mean absolute luma difference (0..255), big% = share of pixels that differ by more than 24 (a shadow edge that moved or appeared).
//       --sheets writes A | B | difference x4 for the K pairs with the largest big% (default 6).
//   shadowcmp stats <dir>   per-shot dark% and mean edge gradient of every PNG in a folder.
//   shadowcmp diff <first.png> <other.png> <control.png> <out.png>   (ab_capture frames of one frozen moment: first and control are the same setting)
//       Pixels that animate (first vs control) and the teal HUD are left out. Prints changed>2%, changed>24%, mean abs difference and the most-changed window; writes first | other | difference.
//   shadowcmp crop <in.png> <x> <y> <w> <h> <scale> <out.png>   a nearest-neighbor enlarged crop
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

struct Img { w: usize, h: usize, rgb: Vec<u8> }

fn load(p: &Path) -> Img {
    let dec = png::Decoder::new(File::open(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())));
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).unwrap();
    let ch = match info.color_type { png::ColorType::Rgb => 3, png::ColorType::Rgba => 4, png::ColorType::Grayscale => 1, _ => panic!("png color type") };
    let (w, h) = (info.width as usize, info.height as usize);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for i in 0..w * h {
        if ch == 1 { let v = buf[i]; rgb.extend_from_slice(&[v, v, v]); } else { rgb.extend_from_slice(&buf[i * ch..i * ch + 3]); }
    }
    Img { w, h, rgb }
}
fn save(p: &Path, w: usize, h: usize, rgb: &[u8]) {
    let mut e = png::Encoder::new(BufWriter::new(File::create(p).unwrap()), w as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(rgb).unwrap();
}
fn luma(i: &Img, k: usize) -> i32 { (i.rgb[k * 3] as i32 * 77 + i.rgb[k * 3 + 1] as i32 * 150 + i.rgb[k * 3 + 2] as i32 * 29) >> 8 }
// 4x smaller luma copy used to find the matching shot
fn small(i: &Img) -> Vec<u8> {
    let (w, h) = (i.w / 4, i.h / 4);
    let mut o = vec![0u8; w * h];
    for r in 0..h { for c in 0..w {
        let mut s = 0i32;
        for dy in 0..4 { for dx in 0..4 { s += luma(i, (r * 4 + dy) * i.w + c * 4 + dx); } }
        o[r * w + c] = (s / 16) as u8;
    } }
    o
}
fn files(d: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(d).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "png")).collect();
    v.sort();
    v
}
// (mad, share of pixels differing by more than 24, near-black share of a, near-black share of b)
fn stats(a: &Img, b: &Img) -> (f64, f64, f64, f64) {
    if a.w != b.w || a.h != b.h { return (255.0, 100.0, 0.0, 0.0); }
    let n = a.w * a.h;
    let (mut s, mut big, mut da, mut db) = (0u64, 0usize, 0usize, 0usize);
    for k in 0..n {
        let (la, lb) = (luma(a, k), luma(b, k));
        let d = (la - lb).abs();
        s += d as u64;
        if d > 24 { big += 1; }
        if la < 6 { da += 1; }
        if lb < 6 { db += 1; }
    }
    (s as f64 / n as f64, big as f64 * 100.0 / n as f64, da as f64 * 100.0 / n as f64, db as f64 * 100.0 / n as f64)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(|s| s.as_str()) {
        Some("pair") => {
            let (da, db) = (PathBuf::from(&a[2]), PathBuf::from(&a[3]));
            let mut win = 100000i64; let mut sheets: Option<PathBuf> = None; let mut top = 6usize;
            let mut i = 4;
            while i < a.len() {
                match a[i].as_str() { "--win" => { win = a[i + 1].parse().unwrap(); i += 1 } "--sheets" => { sheets = Some(PathBuf::from(&a[i + 1])); i += 1 } "--top" => { top = a[i + 1].parse().unwrap(); i += 1 } _ => {} }
                i += 1;
            }
            let (fa, fb) = (files(&da), files(&db));
            let ib: Vec<Img> = fb.iter().map(|p| load(p)).collect();
            let sb: Vec<Vec<u8>> = ib.iter().map(small).collect();
            let mut rows: Vec<(usize, usize, f64, f64, f64, f64)> = vec![];
            let mut imgs_a = vec![];
            for (i, p) in fa.iter().enumerate() {
                let im = load(p);
                let sa = small(&im);
                let mut bj: Option<(usize, u64)> = None;
                for j in (i as i64 - win).max(0)..=(i as i64 + win).min(fb.len() as i64 - 1) {
                    let d: u64 = sa.iter().zip(&sb[j as usize]).map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs() as u64).sum();
                    if bj.map_or(true, |b| d < b.1) { bj = Some((j as usize, d)); }
                }
                if let Some((j, _)) = bj { let s = stats(&im, &ib[j]); rows.push((i, j, s.0, s.1, s.2, s.3)); }
                imgs_a.push(im);
            }
            println!("idxA\tidxB\tmad\tbig%\tdarkA%\tdarkB%\tfileA\tfileB");
            for r in &rows { println!("{}\t{}\t{:.3}\t{:.3}\t{:.2}\t{:.2}\t{}\t{}", r.0, r.1, r.2, r.3, r.4, r.5, fa[r.0].file_name().unwrap().to_string_lossy(), fb[r.1].file_name().unwrap().to_string_lossy()); }
            let n = rows.len().max(1) as f64;
            println!("# {} shots, mean mad {:.3}, mean big% {:.3}, max big% {:.3}, mean dark A {:.2}% B {:.2}%", rows.len(), rows.iter().map(|r| r.2).sum::<f64>() / n,
                     rows.iter().map(|r| r.3).sum::<f64>() / n, rows.iter().map(|r| r.3).fold(0.0, f64::max), rows.iter().map(|r| r.4).sum::<f64>() / n, rows.iter().map(|r| r.5).sum::<f64>() / n);
            if let Some(out) = sheets {
                std::fs::create_dir_all(&out).unwrap();
                let mut order: Vec<usize> = (0..rows.len()).collect();
                order.sort_by(|&x, &y| rows[y].3.partial_cmp(&rows[x].3).unwrap());
                for &k in order.iter().take(top) {
                    let (i, j) = (rows[k].0, rows[k].1);
                    let (x, y) = (&imgs_a[i], &ib[j]);
                    if x.w != y.w || x.h != y.h { continue; }
                    let (w, h) = (x.w, x.h);
                    let mut o = vec![0u8; w * 3 * h * 3];
                    for r in 0..h { for c in 0..w {
                        let k1 = r * w + c;
                        let d = ((luma(x, k1) - luma(y, k1)).abs() * 4).min(255) as u8;
                        for ch in 0..3 {
                            o[(r * w * 3 + c) * 3 + ch] = x.rgb[k1 * 3 + ch];
                            o[(r * w * 3 + w + c) * 3 + ch] = y.rgb[k1 * 3 + ch];
                            o[(r * w * 3 + 2 * w + c) * 3 + ch] = d;
                        }
                    } }
                    save(&out.join(format!("sheet_{:02}_{:02}.png", i, j)), w * 3, h, &o);
                }
            }
        }
        Some("stats") => {   // shadowcmp stats <dir>: per shot mean luma, near-black share, mean gradient (edge sharpness); then the mean over all shots
            let fs = files(Path::new(&a[2]));
            println!("idx	mean_luma	dark%	grad	file");
            let (mut sl, mut sd, mut sg) = (0.0, 0.0, 0.0);
            for (k, p) in fs.iter().enumerate() {
                let im = load(p);
                let n = im.w * im.h;
                let (mut s, mut d, mut g) = (0u64, 0usize, 0u64);
                for r in 0..im.h - 1 { for c in 0..im.w - 1 {
                    let k1 = r * im.w + c;
                    let l = luma(&im, k1);
                    s += l as u64; if l < 6 { d += 1; }
                    g += ((l - luma(&im, k1 + 1)).abs() + (l - luma(&im, k1 + im.w)).abs()) as u64;
                } }
                let (ml, dp, gr) = (s as f64 / n as f64, d as f64 * 100.0 / n as f64, g as f64 / n as f64);
                sl += ml; sd += dp; sg += gr;
                println!("{}	{:.2}	{:.3}	{:.3}	{}", k, ml, dp, gr, p.file_name().unwrap().to_string_lossy());
            }
            let n = fs.len().max(1) as f64;
            println!("# {} shots, mean luma {:.2}, mean dark {:.3}%, mean gradient {:.3}", fs.len(), sl / n, sd / n, sg / n);
        }
        Some("diff") => {   // shadowcmp diff <first.png> <other.png> <control.png> <out.png>: one frozen frame at two settings plus the control repeat of the first
            let (f, o, c) = (load(Path::new(&a[2])), load(Path::new(&a[3])), load(Path::new(&a[4])));
            assert!(f.w == o.w && f.h == o.h && f.w == c.w && f.h == c.h, "frame sizes differ");
            let (w, h) = (f.w, f.h);
            // animated pixels (the control differs from the first frame, for example the scan ring): left out
            let mut noise = vec![false; w * h];
            let teal = |i: &Img, k: usize| { let (r, g, b) = (i.rgb[k * 3] as i32, i.rgb[k * 3 + 1] as i32, i.rgb[k * 3 + 2] as i32); r < 150 && g > 165 && b > 135 && g - r > 70 };   // the scan ring and lock-on marks of the HUD
            for k in 0..w * h { if (luma(&f, k) - luma(&c, k)).abs() > 2 || teal(&f, k) || teal(&o, k) { noise[k] = true; } }
            let mut dil = noise.clone();
            for r in 8..h - 8 { for cc in 8..w - 8 { if noise[r * w + cc] { for dy in 0..17 { for dx in 0..17 { dil[(r + dy - 8) * w + cc + dx - 8] = true; } } } } }
            let mut d = vec![0i32; w * h];
            let (mut n, mut sum, mut big, mut valid) = (0usize, 0i64, 0usize, 0usize);
            for k in 0..w * h {
                if dil[k] { continue; }
                valid += 1;
                d[k] = (luma(&f, k) - luma(&o, k)).abs();
                if d[k] > 2 { n += 1; }
                if d[k] > 24 { big += 1; }
                sum += d[k] as i64;
            }
            // the 240 x 135 window with the largest summed difference (step 15)
            let (ww, wh) = (240usize, 135usize);
            let (mut bx, mut by, mut bs) = (0usize, 0usize, -1i64);
            let mut y = 0; while y + wh <= h { let mut x = 0; while x + ww <= w {
                let mut s = 0i64; for r in 0..wh { for cc in 0..ww { s += d[(y + r) * w + x + cc] as i64; } }
                if s > bs { bs = s; bx = x; by = y; } x += 15; } y += 15; }
            let sc = 3usize;
            let mut out = vec![0u8; (ww * sc) * 3 * (wh * sc) * 3];
            let ow = ww * sc * 3;
            for r in 0..wh * sc { for cc in 0..ww * sc {
                let k = (by + r / sc) * w + bx + cc / sc;
                for ch in 0..3 {
                    out[(r * ow + cc) * 3 + ch] = f.rgb[k * 3 + ch];
                    out[(r * ow + ww * sc + cc) * 3 + ch] = o.rgb[k * 3 + ch];
                    out[(r * ow + 2 * ww * sc + cc) * 3 + ch] = (d[k] * 8).min(255) as u8;
                }
            } }
            save(Path::new(&a[5]), ow, wh * sc, &out);
            let dark = |i: &Img| (0..w * h).filter(|&k| luma(i, k) < 6).count() as f64 * 100.0 / (w * h) as f64;
            println!("changed>2: {:.3}%  changed>24: {:.4}%  mean_abs: {:.4}  (of {:.1}% pixels not animated)  window x={} y={}  dark first {:.2}% other {:.2}%",
                     n as f64 * 100.0 / valid.max(1) as f64, big as f64 * 100.0 / valid.max(1) as f64, sum as f64 / valid.max(1) as f64, valid as f64 * 100.0 / (w * h) as f64, bx, by, dark(&f), dark(&o));
        }
        Some("crop") => {
            let im = load(Path::new(&a[2]));
            let (x, y, w, h, s): (usize, usize, usize, usize, usize) = (a[3].parse().unwrap(), a[4].parse().unwrap(), a[5].parse().unwrap(), a[6].parse().unwrap(), a[7].parse().unwrap());
            let mut o = vec![0u8; w * s * h * s * 3];
            for r in 0..h * s { for c in 0..w * s {
                let (sx, sy) = ((x + c / s).min(im.w - 1), (y + r / s).min(im.h - 1));
                for ch in 0..3 { o[(r * w * s + c) * 3 + ch] = im.rgb[(sy * im.w + sx) * 3 + ch]; }
            } }
            save(Path::new(&a[8]), w * s, h * s, &o);
        }
        _ => eprintln!("usage: shadowcmp pair <dirA> <dirB> [--win N] [--sheets <outdir>] [--top K] | crop <in> <x> <y> <w> <h> <scale> <out>"),
    }
}

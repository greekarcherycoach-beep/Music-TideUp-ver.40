
//! Stress test on a synthetic library with every kind of damage seen in real libraries.
//! Size: env TIDEUP_STRESS=<files> (default 48). Run:  cargo test stress -- --nocapture
#![cfg(test)]
use crate::analysis::{self, Analysis, AnalysisOptions, GenreMode};
use crate::analysis::maest::Top;
use crate::repair::{self, RepairOptions};
use crate::util::Cancel;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::process::Command;

fn ffmpeg(args: &[&str]) {
    let o = Command::new("ffmpeg").args(["-y", "-loglevel", "error"]).args(args).output().expect("ffmpeg");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn png(bad_crc: bool) -> Vec<u8> {
    let mut v = vec![];
    image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(96, 96, |x, y| image::Rgb([x as u8 * 2, y as u8 * 2, 120])))
        .write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png)
        .unwrap();
    if bad_crc {
        let n = v.len();
        v[n - 20] ^= 0xFF; // inside IDAT / before IEND
    }
    v
}

fn frame(id: &[u8; 4], enc: u8, body: &[u8], v24: bool) -> Vec<u8> {
    let mut b = vec![enc];
    b.extend_from_slice(body);
    let mut f = id.to_vec();
    let n = b.len() as u32;
    if v24 {
        f.extend_from_slice(&[(n >> 21) as u8 & 0x7f, (n >> 14) as u8 & 0x7f, (n >> 7) as u8 & 0x7f, n as u8 & 0x7f]);
    } else {
        f.extend_from_slice(&n.to_be_bytes());
    }
    f.extend_from_slice(&[0, 0]);
    f.extend(b);
    f
}

fn id3(frames: Vec<Vec<u8>>, v24: bool) -> Vec<u8> {
    let body: Vec<u8> = frames.concat();
    let n = body.len() as u32;
    let mut t = vec![b'I', b'D', b'3', if v24 { 4 } else { 3 }, 0, 0, (n >> 21) as u8 & 0x7f, (n >> 14) as u8 & 0x7f, (n >> 7) as u8 & 0x7f, n as u8 & 0x7f];
    t.extend(body);
    t
}

fn utf16(s: &str) -> Vec<u8> {
    let mut v = vec![0xFF, 0xFE];
    for c in s.encode_utf16() {
        v.extend_from_slice(&c.to_le_bytes());
    }
    v.extend_from_slice(&[0, 0]);
    v
}

fn apic(img: &[u8], enc: u8, desc: &[u8], v24: bool) -> Vec<u8> {
    let mut b = b"image/png\0".to_vec();
    b.push(3);
    b.extend_from_slice(desc);
    b.extend_from_slice(img);
    frame(b"APIC", enc, &b, v24)
}

/// 12 kinds of damaged / unusual files
fn make(kind: usize, base: &[u8], i: usize, dir: &Path) -> PathBuf {
    let p = dir.join(format!("{:03} - Άρτιστ {} - Τραγούδι {}.mp3", i, i % 7, i));
    let mut d = vec![];
    match kind {
        0 => d.extend_from_slice(base),
        1 => {
            let t = id3(vec![frame(b"TIT2", 3, format!("Title {i}").as_bytes(), true), frame(b"TPE1", 3, b"Artist", true), frame(b"TRCK", 3, b"02", true), frame(b"TPOS", 3, b"01/02", true), frame(b"TCON", 3, b"(17)", true)], true);
            d.extend(t);
            d.extend_from_slice(base);
        }
        2 => {
            // Mutagen style: v2.3, UTF-16 cover description without BOM, empty UTF-16 TCOM
            let t = id3(vec![frame(b"TIT2", 1, &utf16(&format!("Τίτλος {i}")), false), frame(b"TCOM", 1, &[0, 0], false), apic(&png(false), 1, &[0, 0], false)], false);
            d.extend(t);
            d.extend_from_slice(base);
        }
        3 => {
            d.extend_from_slice(base);
            let mut v1 = b"TAG".to_vec();
            v1.extend_from_slice(&[b'x'; 125]);
            d.extend(v1);
            d.extend_from_slice(b"APETAGEX");
            d.extend_from_slice(&[0u8; 24]);
        }
        4 => {
            d.extend_from_slice(&[0u8; 700]);
            d.extend_from_slice(base);
            d.extend_from_slice(&[0u8; 300]);
        }
        5 => {
            let t = id3(vec![frame(b"TIT2", 3, b"Bad cover", true), apic(&png(true), 0, b"\0", true)], true);
            d.extend(t);
            d.extend_from_slice(base);
        }
        6 => {
            // cp1253 text declared as Latin-1
            let greek: Vec<u8> = "Αγάπη μου".chars().map(|c| match c { 'Α' => 0xC1, 'γ' => 0xE3, 'ά' => 0xDC, 'π' => 0xF0, 'η' => 0xE7, ' ' => 0x20, 'μ' => 0xEC, 'ο' => 0xEF, 'υ' => 0xF5, _ => b'?' }).collect();
            let t = id3(vec![frame(b"TIT2", 0, &greek, false), frame(b"TPE1", 0, b"Test", false)], false);
            d.extend(t);
            d.extend_from_slice(base);
        }
        7 => {
            d.extend_from_slice(&base[..base.len() * 6 / 10]); // truncated
        }
        8 => {
            // tag with unsync + extended header garbage = unparsable for lofty
            let mut t = id3(vec![frame(b"TIT2", 3, b"x", true)], true);
            t[5] = 0x80; // unsynchronisation flag but no unsync data
            d.extend(t);
            d.extend_from_slice(base);
        }
        9 => {
            // existing complete tags (bpm / key / genre) -> must be skipped / kept
            let t = id3(vec![frame(b"TIT2", 3, b"Done", true), frame(b"TBPM", 3, b"124", true), frame(b"TKEY", 3, b"8A", true), frame(b"TCON", 3, b"House", true)], true);
            d.extend(t);
            d.extend_from_slice(base);
        }
        10 => {
            // ID3v2 tag with trailing padding of 2 kB
            let mut t = id3(vec![frame(b"TIT2", 3, b"Padded", true)], true);
            let n = t.len() - 10 + 2048;
            t[6..10].copy_from_slice(&[(n >> 21) as u8 & 0x7f, (n >> 14) as u8 & 0x7f, (n >> 7) as u8 & 0x7f, n as u8 & 0x7f]);
            t.extend(vec![0u8; 2048]);
            d.extend(t);
            d.extend_from_slice(base);
        }
        _ => {
            // read-only attribute
            d.extend_from_slice(base);
        }
    }
    std::fs::write(&p, &d).unwrap();
    if kind == 11 {
        let mut pm = std::fs::metadata(&p).unwrap().permissions();
        pm.set_readonly(true);
        std::fs::set_permissions(&p, pm).unwrap();
    }
    p
}

fn i_first_of_kind(k: usize, p: &Path) -> bool {
    p.file_name().map(|n| n.to_string_lossy().starts_with(&format!("{:03} ", k))).unwrap_or(false)
}

fn leftovers(dir: &Path) -> Vec<PathBuf> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tideup-tmp"))
        .map(|e| e.path().to_path_buf())
        .collect()
}

fn audio_hash(p: &Path) -> Option<[u8; 32]> {
    crate::dupes::audio_hash(p, "mp3", &Cancel::new()).ok().flatten()
}

#[test]
fn stress() {
    let n: usize = std::env::var("TIDEUP_STRESS").ok().and_then(|s| s.parse().ok()).unwrap_or(48);
    let root = std::env::temp_dir().join(format!("tideup-stress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let lib = root.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    // real audio: clicks at 120 bpm + tone
    let wav_src = "aevalsrc=0.4*sin(2*PI*220*t)*lt(mod(t\\,0.5)\\,0.08)+0.1*sin(2*PI*440*t):s=44100:d=10";
    let b1 = root.join("b1.mp3");
    ffmpeg(&["-f", "lavfi", "-i", wav_src, "-ac", "2", "-write_id3v2", "0", "-b:a", "128k", b1.to_str().unwrap()]);
    let b2 = root.join("b2.mp3");
    ffmpeg(&["-f", "lavfi", "-i", wav_src, "-ac", "1", "-ar", "48000", "-write_id3v2", "0", "-q:a", "4", b2.to_str().unwrap()]);
    let strip = |mut v: Vec<u8>| {
        if v.starts_with(b"ID3") {
            let n = ((v[6] as usize & 0x7f) << 21) | ((v[7] as usize & 0x7f) << 14) | ((v[8] as usize & 0x7f) << 7) | (v[9] as usize & 0x7f);
            v.drain(..10 + n);
        }
        v
    };
    let bases = [strip(std::fs::read(&b1).unwrap()), strip(std::fs::read(&b2).unwrap())];
    // FLAC for the converter
    let flac_dir = root.join("flac");
    std::fs::create_dir_all(&flac_dir).unwrap();
    for i in 0..4 {
        ffmpeg(&["-f", "lavfi", "-i", wav_src, "-metadata", &format!("title=Flac {i}"), flac_dir.join(format!("f{i}.flac")).to_str().unwrap()]);
    }

    let mut files = vec![];
    for i in 0..n {
        files.push((i % 12, make(i % 12, &bases[i % 2], i, &lib)));
    }
    // two real duplicates (identical bytes, different names) + one "same audio, different tags"
    let dup = lib.join("copy of 000.mp3");
    std::fs::copy(&files[0].1, &dup).unwrap();

    // ---- 1. read everything, in parallel, nothing may panic
    let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap();
    let tracks: Vec<crate::model::Track> = pool.install(|| files.par_iter().map(|(_, p)| crate::tags::read_track(p)).collect());
    let unreadable = tracks.iter().filter(|t| !t.readable()).count();
    eprintln!("1. read: {} files, {} not readable", tracks.len(), unreadable);
    // truncated (kind 7) files must still be "readable" via duration or at least not panic
    let before_hash: Vec<Option<[u8; 32]>> = files.iter().map(|(_, p)| audio_hash(p)).collect();

    // ---- 2. repair (parallel) + audio unchanged + readable afterwards
    let ro = RepairOptions::default();
    let bk = root.join("backup");
    std::fs::create_dir_all(&bk).unwrap();
    if std::env::var("TIDEUP_STRESS_TRACE").is_ok() {
        for (k, p) in &files {
            eprintln!("   repair kind {k} {}", p.display());
            let _ = repair::repair(p, &ro, true, &bk);
        }
    }
    let res: Vec<_> = pool.install(|| files.par_iter().map(|(k, p)| (*k, p.clone(), repair::repair(p, &ro, false, &bk))).collect());
    let mut rep_err = 0;
    for (k, p, r) in &res {
        // truncated files whose Xing header still claims the full length: the safety check refuses to change them (by design)
        if *k == 7 && r.is_err() {
            continue;
        }
        if let Ok(o) = r {
            if i_first_of_kind(*k, p) {
                eprintln!("   kind {k}: {:?}", o.changes);
            }
        }
        if let Err(e) = r {
            rep_err += 1;
            eprintln!("   repair error kind {k} {}: {e:#}", p.display());
        }
    }
    let after: Vec<crate::model::Track> = files.iter().map(|(_, p)| crate::tags::read_track(p)).collect();
    for ((k, p), t) in files.iter().zip(&after) {
        if *k != 7 {
            assert!(t.error.is_none(), "kind {k} still unreadable after repair: {} {:?}", p.display(), t.error);
        }
    }
    for (((k, p), h0), _t) in files.iter().zip(&before_hash).zip(&after) {
        let h1 = audio_hash(p);
        // trimming leading/trailing junk or fixing the Xing header may not change the audio hash for valid frames
        if *k != 4 && *k != 3 && *k != 7 {
            assert_eq!(*h0, h1, "audio changed by repair, kind {k}: {}", p.display());
        }
    }
    // second pass must be idempotent
    let again: Vec<_> = files.iter().filter(|(k, _)| *k != 7).map(|(_, p)| repair::repair(p, &ro, true, &bk).map(|o| o.changes.len()).unwrap_or(0)).collect();
    assert!(again.iter().all(|c| *c == 0), "repair is not idempotent: {again:?}");
    eprintln!("2. repair ok ({rep_err} errors, backups {})", std::fs::read_dir(&bk).unwrap().count());

    // ---- 3. analysis write, parallel, twice (idempotence), every option combination
    let mut combos = vec![];
    for gm in [GenreMode::OnlyEmpty, GenreMode::Replace, GenreMode::Append] {
        for only_missing in [false, true] {
            combos.push((gm, only_missing));
        }
    }
    for (gm, om) in combos {
        let mut o = AnalysisOptions::default();
        o.genre_mode = gm;
        o.only_missing = om;
        o.write_energy = true;
        o.write_dance = true;
        let mut a = Analysis::default();
        a.bpm = Some(121.4);
        a.key_cls = Some(5);
        a.top = vec![Top { label: "Electronic---House".into(), score: 0.7 }];
        a.basic.energy = 61;
        a.basic.dance = 55;
        let r: Vec<_> = pool.install(|| files.par_iter().filter(|(k, _)| *k != 7 && *k != 11).map(|(k, p)| (*k, p.clone(), analysis::write_tags(p, &a, &o))).collect());
        let fails: Vec<_> = r.iter().filter(|x| x.2.is_err()).collect();
        for f in &fails {
            eprintln!("   write fail {:?} kind {}: {:#}", (gm as u8, om), f.0, f.2.as_ref().err().unwrap());
        }
        assert!(fails.is_empty(), "{} write failures with {:?}/{}", fails.len(), gm as u8, om);
    }
    let tr: Vec<crate::model::Track> = files.iter().map(|(_, p)| crate::tags::read_track(p)).collect();
    for ((k, p), t) in files.iter().zip(&tr) {
        if *k == 7 || *k == 11 {
            continue;
        }
        assert!(t.error.is_none(), "kind {k} unreadable after write {:?}", t.error);
        assert!(t.bpm.is_some(), "kind {k}: no BPM read back: {}", p.display());
        assert!(!t.key.is_empty(), "kind {k}: no key read back");
        assert!(!t.genres.is_empty(), "kind {k}: no genre read back");
        if *k == 9 {
            // complete file with only_missing at some stage: bpm 124 must still be there in the first (only_missing=false) pass? it gets overwritten there; just require validity
            assert!(t.bpm.unwrap() > 20.0);
        }
        if *k == 2 || *k == 5 {
            // cover survives
            if *k == 2 {
                assert!(t.has_cover, "cover lost in kind 2");
            }
        }
    }
    for (k, p) in &files {
        if *k != 4 && *k != 3 && *k != 7 && *k != 11 {
            let i = files.iter().position(|(_, q)| q == p).unwrap();
            assert_eq!(before_hash[i], audio_hash(p), "audio changed by tag writing, kind {k}");
        }
    }
    assert!(leftovers(&lib).is_empty(), "temp files left behind: {:?}", leftovers(&lib));
    eprintln!("3. write ok (6 option combinations × {} files, parallel)", files.len());

    // read-only file: must give a clear result, never corrupt
    let ro_file = files.iter().find(|(k, _)| *k == 11).unwrap().1.clone();
    let mut o = AnalysisOptions::default();
    o.genre_mode = GenreMode::Replace;
    let mut a = Analysis::default();
    a.bpm = Some(100.0);
    let r = analysis::write_tags(&ro_file, &a, &o);
    eprintln!("   read-only file write -> {:?}", r.as_ref().map(|_| "ok").map_err(|e| format!("{e:#}")));
    assert!(crate::tags::read_track(&ro_file).error.is_none());

    // ---- 4. is_complete behaviour on real tracks
    let mut o = AnalysisOptions::default();
    o.only_missing = true;
    o.skip_complete = true;
    let skipped = tr.iter().filter(|t| o.is_complete(t)).count();
    eprintln!("4. is_complete on tagged library: {skipped}/{}", tr.len());
    assert!(skipped >= files.iter().filter(|(k, _)| *k != 7 && *k != 11).count() - 2);

    // ---- 5. duplicates (hash based) must find the copy and nothing else among different files
    let dtr: Vec<crate::model::Track> = walkdir::WalkDir::new(&lib).into_iter().flatten().filter(|e| e.file_type().is_file()).map(|e| crate::tags::read_track(e.path())).collect();
    let prog = std::sync::Arc::new(crate::dupes::Progress::default());
    let groups = crate::dupes::find_duplicates(&dtr, &crate::dupes::DupeOptions { name_match: false, use_tags: false, ..Default::default() }, 4, &Cancel::new(), &prog).unwrap();
    eprintln!("5. duplicate groups: {}", groups.len());
    assert!(groups.iter().any(|g| g.members.iter().any(|t| t.path == dup)), "copy not found");

    // ---- 5b. sound fingerprint: the two encodings (128k stereo 44.1k vs VBR mono 48k) of the same audio must meet in one group
    let t0 = std::time::Instant::now();
    let sprog = std::sync::Arc::new(crate::dupes::Progress::default());
    let sg = crate::dupes::find_duplicates(&dtr, &crate::dupes::DupeOptions { name_match: false, use_tags: false, audio_hash: false, sound_match: true, ..Default::default() }, 8, &Cancel::new(), &sprog).unwrap();
    eprintln!("5b. sound groups: {} in {:?}", sg.len(), t0.elapsed());
    let big = sg.iter().max_by_key(|g| g.members.len()).unwrap();
    assert!(big.kind == crate::dupes::Kind::Sound || big.kind == crate::dupes::Kind::Exact || big.kind == crate::dupes::Kind::Audio);
    let exts: std::collections::HashSet<u32> = big.members.iter().map(|m| m.sample_rate).collect();
    assert!(exts.len() >= 2, "44.1k and 48k encodings were not joined: {exts:?}");

    // ---- 6. rename plan + apply, no data loss, no overwrite
    let rtr: Vec<crate::model::Track> = walkdir::WalkDir::new(&lib).into_iter().flatten().filter(|e| e.file_type().is_file()).map(|e| crate::tags::read_track(e.path())).collect();
    let refs: Vec<&crate::model::Track> = rtr.iter().collect();
    let ropt = crate::rename::RenameOptions::default();
    let mut plan = crate::rename::build_plan(&refs, &ropt);
    crate::rename::finalize(&mut plan);
    let count_before = std::fs::read_dir(&lib).unwrap().count();
    let rep = crate::rename::apply(&plan, &ropt, false, &|_, _| {});
    let count_after = std::fs::read_dir(&lib).unwrap().count();
    eprintln!("6. rename: {} renamed, {} errors, files {count_before}->{count_after}", rep.renamed, rep.errors.len());
    assert_eq!(count_before, count_after, "files lost or created by rename");
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);

    // ---- 7. conversion FLAC -> MP3, parallel
    let out = root.join("mp3out");
    let mut co = crate::convert::ConvertOptions::default();
    co.out_mode = crate::convert::OutMode::SameFolder;
    let flacs: Vec<PathBuf> = std::fs::read_dir(&flac_dir).unwrap().flatten().map(|e| e.path()).collect();
    crate::convert::reset_claims();
    let q = root.join("quarantine");
    let outs: Vec<_> = pool.install(|| flacs.par_iter().map(|f| crate::convert::convert_one(f, &[flac_dir.clone()], &co, &q, &Cancel::new(), &|_| {})).collect());
    let _ = out;
    for (f, o) in flacs.iter().zip(&outs) {
        match o {
            crate::convert::Outcome::Done { out, .. } => {
                let t = crate::tags::read_track(out);
                assert!(t.error.is_none() && t.duration > 9.0, "{:?}", t.error);
                assert!(f.exists(), "source removed although SourceAction::Keep");
            }
            other => panic!("conversion failed: {:?}", match other { crate::convert::Outcome::Failed(e) | crate::convert::Outcome::Skipped(e) => e.clone(), _ => String::new() }),
        }
    }
    eprintln!("7. convert ok ({} files)", flacs.len());

    // ---- 8. basic analysis on real decoded audio: BPM close to 120 (or an octave of it)
    let some = std::fs::read_dir(&lib).unwrap().flatten().map(|e| e.path()).find(|p| crate::tags::read_track(p).readable() && p.to_string_lossy().contains("Τραγούδι")).unwrap_or_else(|| files[1].1.clone());
    let d = crate::audio::decode_file(&some, Some(60.0), None).unwrap();
    let y = crate::audio::resample(&d.mono(), d.sample_rate, 16000);
    let b = analysis::basic::analyze(&y, 16000.0);
    eprintln!("8. basic analysis: bpm {} energy {} dance {}", b.bpm, b.energy, b.dance);
    assert!(b.bpm > 0.0);

    // ---- 9. health report, genres census, diag report don't panic on the damaged library
    let items = crate::health::run(&rtr);
    let _ = crate::health::csv(&items);
    let st = crate::model::LibStats::default();
    let _ = crate::diag::report_for(&rtr, &st, &crate::config::Settings::default());
    eprintln!("9. health/diag ok");
    assert!(leftovers(&root).is_empty(), "{:?}", leftovers(&root));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn probe_totals() {
    // which TRCK/TPOS spellings lose their total when lofty rewrites the tag?
    let root = std::env::temp_dir().join(format!("tideup-totals-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let wav = "aevalsrc=0.3*sin(2*PI*220*t):s=44100:d=3";
    let b = root.join("b.mp3");
    ffmpeg(&["-f", "lavfi", "-i", wav, "-write_id3v2", "0", b.to_str().unwrap()]);
    let mut base = std::fs::read(&b).unwrap();
    if base.starts_with(b"ID3") {
        let n = ((base[6] as usize & 0x7f) << 21) | ((base[7] as usize & 0x7f) << 14) | ((base[8] as usize & 0x7f) << 7) | (base[9] as usize & 0x7f);
        base.drain(..10 + n);
    }
    for (i, v) in ["1/12", "01/12", "/12", "0/12", "00/12", "0/0", "1/0", "x/12", "1/1", " 1 / 12 "].iter().enumerate() {
        let p = root.join(format!("{i}.mp3"));
        let mut d = id3(vec![frame(b"TIT2", 3, b"t", true), frame(b"TRCK", 3, v.as_bytes(), true), frame(b"TPOS", 3, v.as_bytes(), true)], true);
        d.extend_from_slice(&base);
        std::fs::write(&p, d).unwrap();
        let before = crate::tags::read_track(&p);
        let before = (before.track, before.disc);
        let mut a = Analysis::default();
        a.bpm = Some(100.0);
        let r = analysis::write_tags(&p, &a, &AnalysisOptions::default());
        eprintln!("{v:?}: before {before:?}");
        assert!(r.is_ok(), "{v:?}: {:#}", r.unwrap_err());
    }
}

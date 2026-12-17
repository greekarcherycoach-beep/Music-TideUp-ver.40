//! Diagnostics: a rolling event log (analysis results, tag-write attempts, errors) and a one-file report
//! the user can send for troubleshooting. Contains file names but never API keys.
use crate::model::{LibStats, Track};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::sync::Mutex;

const MEM_LINES: usize = 4000;
const FILE_MAX: u64 = 3_000_000;

static LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

fn log_path() -> std::path::PathBuf {
    crate::util::app_dir().join("diag.log")
}

/// Records one event (kept in memory and appended to `diag.log`, which is trimmed when it grows too big).
pub fn log(kind: &str, msg: impl AsRef<str>) {
    let line = format!("{} [{}] {}", crate::util::now_human(), kind, msg.as_ref().replace('\n', " ⏎ "));
    if let Ok(mut q) = LOG.lock() {
        if q.len() >= MEM_LINES {
            q.pop_front();
        }
        q.push_back(line.clone());
    }
    let p = log_path();
    if std::fs::metadata(&p).map(|m| m.len() > FILE_MAX).unwrap_or(false) {
        if let Ok(s) = std::fs::read_to_string(&p) {
            let keep: Vec<&str> = s.lines().rev().take(6000).collect::<Vec<_>>().into_iter().rev().collect();
            let _ = std::fs::write(&p, keep.join("\n") + "\n");
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{line}");
    }
}

fn tail_of_file(p: &std::path::Path, n: usize) -> Vec<String> {
    std::fs::read_to_string(p).map(|s| s.lines().rev().take(n).map(String::from).collect::<Vec<_>>().into_iter().rev().collect()).unwrap_or_default()
}

pub fn key_class(k: &str) -> &'static str {
    let k = k.trim();
    if k.is_empty() {
        return "κενό";
    }
    let b = k.as_bytes();
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if (1..=2).contains(&digits) && b.len() == digits + 1 {
        return match b[digits].to_ascii_lowercase() {
            b'a' | b'b' => "Camelot (8A)",
            b'm' | b'd' => "Open Key (1m)",
            _ => "άλλο",
        };
    }
    let first = b[0].to_ascii_uppercase();
    if (b'A'..=b'G').contains(&first) {
        return "Standard (Am)";
    }
    "άλλο"
}

pub fn genre_class(g: &[String]) -> &'static str {
    if g.is_empty() {
        "κενό"
    } else if g.iter().any(|x| x.contains(" - ")) {
        "genre - style"
    } else if g.iter().any(|x| x.contains(" / ")) {
        "genre / style"
    } else {
        "απλό (μόνο όνομα)"
    }
}

fn day(mtime: i64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(mtime, 0).single().map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_else(|| "?".into())
}

fn count_by<'a, I: Iterator<Item = String>>(it: I) -> Vec<(String, usize)> {
    let mut m: BTreeMap<String, usize> = BTreeMap::new();
    for k in it {
        *m.entry(k).or_default() += 1;
    }
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

/// The text report. Everything is derived from the arguments plus the files in the settings folder.
pub fn build_report(tracks: &[Track], st: &LibStats, settings_json: &str, journal_tail: &[String], extra_log: &[String]) -> String {
    let mut s = String::new();
    let mut h = |t: &str, s: &mut String| s.push_str(&format!("\n===== {t} =====\n"));
    s.push_str(&format!("Music Library Tide Up — διαγνωστικό\nΗμερομηνία: {}\nΈκδοση: {}\nΛειτουργικό: {} {}\nΦάκελος ρυθμίσεων: {}\n", crate::util::now_human(), env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH, crate::util::app_dir().display()));

    h("Βιβλιοθήκη", &mut s);
    s.push_str(&format!("αρχεία {} · ανάγνωση με πρόβλημα {} (δεν διαβάζονται καθόλου {}) · χωρίς εξώφυλλο {} · χωρίς genre {} · χωρίς BPM {} · χωρίς Key {}\n", st.n, st.bad, st.unreadable, st.no_cover, st.no_genre, st.no_bpm, st.no_key));
    s.push_str(&format!("μορφές: {}\n", st.fmts.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ")));

    h("Μορφή Key στα tags", &mut s);
    for (k, n) in count_by(tracks.iter().map(|t| key_class(&t.key).to_string())) {
        s.push_str(&format!("{n:>7}  {k}\n"));
    }
    h("Μορφή Genre στα tags", &mut s);
    for (k, n) in count_by(tracks.iter().map(|t| genre_class(&t.genres).to_string())) {
        s.push_str(&format!("{n:>7}  {k}\n"));
    }
    h("Παρτίδες: ημέρα τελευταίας αλλαγής αρχείου × μορφή Key (μόνο αρχεία με Key)", &mut s);
    let mut grid: BTreeMap<String, BTreeMap<&'static str, usize>> = BTreeMap::new();
    for t in tracks.iter().filter(|t| !t.key.trim().is_empty()) {
        *grid.entry(day(t.mtime)).or_default().entry(key_class(&t.key)).or_default() += 1;
    }
    for (d, m) in grid.iter().rev().take(25) {
        s.push_str(&format!("{d}: {}\n", m.iter().map(|(k, n)| format!("{k}={n}")).collect::<Vec<_>>().join(", ")));
    }
    h("Παρτίδες: ημέρα τελευταίας αλλαγής × αρχεία με / χωρίς BPM", &mut s);
    let mut g2: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for t in tracks.iter().filter(|t| t.readable()) {
        let e = g2.entry(day(t.mtime)).or_default();
        if t.bpm.is_some() {
            e.0 += 1
        } else {
            e.1 += 1
        }
    }
    for (d, (a, b)) in g2.iter().rev().take(25) {
        s.push_str(&format!("{d}: με BPM {a}, χωρίς BPM {b}\n"));
    }

    h("Σφάλματα ανάγνωσης (ομαδοποιημένα)", &mut s);
    let errs = count_by(tracks.iter().filter_map(|t| t.error.as_ref()).map(|e| e.split(':').last().unwrap_or(e).trim().to_string()));
    for (e, n) in errs.iter().take(20) {
        let ex = tracks.iter().find(|t| t.error.as_deref().map(|x| x.contains(e.as_str())).unwrap_or(false)).map(|t| t.path.display().to_string()).unwrap_or_default();
        s.push_str(&format!("{n:>7}  {e}\n         π.χ. {ex}\n"));
    }
    if errs.is_empty() {
        s.push_str("κανένα\n");
    }

    h("Δείγμα αρχείων (έως 40: με πρόβλημα ή ασυνέπεια)", &mut s);
    let mut shown = 0;
    for t in tracks {
        let odd = t.error.is_some() || (!t.key.trim().is_empty() && key_class(&t.key) != "Camelot (8A)");
        if odd && shown < 40 {
            shown += 1;
            s.push_str(&format!("{} | key={:?} bpm={:?} genre={:?} cover={} mtime={} err={:?}\n", t.path.display(), t.key, t.bpm, t.genres, t.has_cover, day(t.mtime), t.error));
        }
    }

    h("Ρυθμίσεις (χωρίς κλειδιά API)", &mut s);
    s.push_str(settings_json);
    s.push('\n');

    h("Τελευταία γεγονότα ανάλυσης / εγγραφής (diag.log)", &mut s);
    for l in extra_log {
        s.push_str(l);
        s.push('\n');
    }
    h("Ιστορικό ενεργειών (τελευταίες)", &mut s);
    for l in journal_tail {
        s.push_str(l);
        s.push('\n');
    }
    h("crash.log (τέλος)", &mut s);
    let cl = tail_of_file(&crate::util::app_dir().join("crash.log"), 60);
    if cl.is_empty() {
        s.push_str("κανένα\n");
    }
    for l in cl {
        s.push_str(&l);
        s.push('\n');
    }
    s
}

/// Collects everything from the running app and builds the report text.
pub fn report_for(tracks: &[Track], st: &LibStats, settings: &crate::config::Settings) -> String {
    let settings_json = crate::config::export_session(settings, false, false, false).unwrap_or_default();
    let jr: Vec<String> = crate::journal::load().iter().rev().take(25).map(|b| format!("{} · {} · {} ενέργειες", b.time, b.name, b.ops.len())).collect();
    let log = tail_of_file(&log_path(), 600);
    build_report(tracks, st, &settings_json, &jr, &log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_classes() {
        assert_eq!(key_class("8A"), "Camelot (8A)");
        assert_eq!(key_class("12B"), "Camelot (8A)");
        assert_eq!(key_class("1m"), "Open Key (1m)");
        assert_eq!(key_class("Dm"), "Standard (Am)");
        assert_eq!(key_class("F#m"), "Standard (Am)");
        assert_eq!(key_class(""), "κενό");
    }

    #[test]
    fn report_has_sections_and_no_secrets() {
        let mut t = Track { path: "/x/a.mp3".into(), ext: "mp3".into(), key: "Dm".into(), mtime: 1_800_000_000, duration: 100.0, ..Default::default() };
        t.genres = vec!["Rock - Punk".into()];
        let b = Track { path: "/x/b.mp3".into(), ext: "mp3".into(), key: "8A".into(), error: Some("ανάγνωση: Text decoding: UTF-16 string has an invalid byte order mark".into()), ..Default::default() };
        let tr = vec![t, b];
        let st = LibStats::of(&tr);
        let mut set = crate::config::Settings::default();
        set.discogs_token = "SECRETTOKEN".into();
        let r = report_for(&tr, &st, &set);
        assert!(r.contains("Μορφή Key στα tags") && r.contains("Standard (Am)") && r.contains("Camelot (8A)"));
        assert!(r.contains("invalid byte order mark"));
        assert!(!r.contains("SECRETTOKEN"));
        assert!(!r.contains(crate::config::DEFAULT_ACOUSTID_KEY));
        if let Ok(o) = std::env::var("TIDEUP_REPORT_OUT") {
            std::fs::write(o, &r).unwrap();
        }
    }
}

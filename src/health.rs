//! Library health check: everything that is missing or suspicious, computed from the scanned tags (no file access).
use crate::model::Track;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sev {
    Bad,
    Warn,
    Info,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: &'static str,
    pub title: &'static str,
    pub hint: &'static str,
    pub sev: Sev,
    pub paths: Vec<PathBuf>,
    /// tab to open for fixing it
    pub goto: &'static str,
}

fn alnum(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

fn filename_mismatch(t: &Track) -> bool {
    if t.artist.trim().is_empty() || t.title.trim().is_empty() {
        return false;
    }
    let stem = crate::textfix::strip_leading_numbering(&t.stem());
    if alnum(&stem).contains(&alnum(&t.title)) {
        return false;
    }
    let a = crate::covers::similarity(&stem, &format!("{} - {}", t.artist, t.title));
    let b = crate::covers::similarity(&stem, &format!("{} - {}", t.title, t.artist));
    a < 0.6 && b < 0.6
}

fn bad_text(s: &str) -> bool {
    !s.is_ascii() && (crate::repair::fix_cp1253(s).is_some() || crate::textfix::fix_mojibake(s) != s)
}

fn messy(s: &str) -> bool {
    let t = s.trim();
    (!t.is_empty() && (s != t || s.contains("  ") || s.contains('_')))
        || (t.chars().filter(|c| c.is_alphabetic()).count() >= 4 && t.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_uppercase()))
}

pub fn run(tracks: &[Track]) -> Vec<Item> {
    let pick = |f: &dyn Fn(&Track) -> bool| -> Vec<PathBuf> { tracks.iter().filter(|t| t.error.is_none() && f(t)).map(|t| t.path.clone()).collect() };
    let mut dup: HashMap<String, Vec<&Track>> = HashMap::new();
    for t in tracks {
        let k = format!("{}|{}", crate::edit::artist_key(&t.artist), alnum(&crate::textfix::fix_spaces(&t.title, false)));
        if !t.artist.is_empty() && !t.title.is_empty() {
            dup.entry(k).or_default().push(t);
        }
    }
    let dup_paths: Vec<PathBuf> = dup.values().filter(|g| g.len() > 1).flat_map(|g| g.iter().skip(1).map(|t| t.path.clone())).collect();
    let mk = |id, title, hint, sev, paths, goto| Item { id, title, hint, sev, paths, goto };
    vec![
        mk("errors", "Αρχεία που δεν διαβάζονται", "κατεστραμμένα ή άγνωστη μορφή", Sev::Bad, tracks.iter().filter(|t| t.error.is_some()).map(|t| t.path.clone()).collect(), "repair"),
        mk("mojibake", "Λάθος κωδικοποίηση χαρακτήρων (ελληνικά/mojibake)", "Επισκευή MP3 → «ελληνικά / κωδικοποίηση»", Sev::Bad, pick(&|t| bad_text(&t.title) || bad_text(&t.artist) || bad_text(&t.album)), "repair"),
        mk("no_artist", "Χωρίς καλλιτέχνη", "Επεξεργασία tags → Tags από όνομα αρχείου", Sev::Bad, pick(&|t| t.artist.trim().is_empty()), "edit"),
        mk("no_title", "Χωρίς τίτλο", "Επεξεργασία tags → Tags από όνομα αρχείου", Sev::Bad, pick(&|t| t.title.trim().is_empty()), "edit"),
        mk("name_mismatch", "Το όνομα αρχείου δεν ταιριάζει με τα tags", "Μετονομασία από tags ή tags από όνομα", Sev::Warn, pick(&filename_mismatch), "edit"),
        mk("messy", "Βρώμικο κείμενο στα tags (κενά, _, ΟΛΑ ΚΕΦΑΛΑΙΑ)", "Επεξεργασία tags → Κεφαλαία / καθαρισμός", Sev::Warn, pick(&|t| messy(&t.title) || messy(&t.artist) || messy(&t.album)), "edit"),
        mk("dups", "Πιθανά διπλότυπα (ίδιος καλλιτέχνης + τίτλος)", "Διπλότυπα", Sev::Warn, dup_paths, "dupes"),
        mk("no_cover", "Χωρίς εξώφυλλο", "Εξώφυλλα", Sev::Warn, pick(&|t| t.readable() && !t.has_cover), "covers"),
        mk("no_genre", "Χωρίς genre", "Ανάλυση ήχου (genre MAEST)", Sev::Warn, pick(&|t| t.readable() && t.genres.is_empty()), "analysis"),
        mk("no_bpm", "Χωρίς BPM", "Ανάλυση ήχου (DeepRhythm)", Sev::Warn, pick(&|t| t.readable() && t.bpm.is_none()), "analysis"),
        mk("no_key", "Χωρίς Key", "Ανάλυση ήχου (OpenKeyScan)", Sev::Warn, pick(&|t| t.readable() && t.key.trim().is_empty()), "analysis"),
        mk("no_album", "Χωρίς άλμπουμ", "Επεξεργασία tags → Συμπλήρωση από internet", Sev::Info, pick(&|t| t.album.trim().is_empty()), "edit"),
        mk("no_year", "Χωρίς έτος", "Επεξεργασία tags → Συμπλήρωση από internet", Sev::Info, pick(&|t| t.year.is_none()), "edit"),
        mk("low_bitrate", "Χαμηλό bitrate MP3 (< 192 kbps)", "Έλεγχος ήχου / αντικατάσταση με καλύτερη πηγή", Sev::Info, pick(&|t| t.ext == "mp3" && t.bitrate > 0 && t.bitrate < 192), "audio"),
        mk("tiny", "Ύποπτα μικρά αρχεία (< 30 s ή < 200 KB)", "Έλεγχος ήχου", Sev::Info, pick(&|t| t.size < 200_000 || (t.duration > 0.0 && t.duration < 30.0)), "audio"),
        mk("not_mp3", "Αρχεία που δεν είναι MP3 (για μετατροπή)", "Μετατροπή MP3 320", Sev::Info, pick(&|t| matches!(t.ext.as_str(), "flac" | "wav" | "m4a" | "ogg" | "aiff" | "aif" | "wv")), "convert"),
    ]
}

/// 0–100: share of files without any Bad/Warn finding.
pub fn score(items: &[Item], total: usize) -> u32 {
    if total == 0 {
        return 100;
    }
    let mut bad: std::collections::HashSet<&PathBuf> = Default::default();
    for it in items.iter().filter(|i| i.sev != Sev::Info) {
        bad.extend(it.paths.iter());
    }
    (100 - (bad.len() * 100 / total).min(100)) as u32
}

pub fn csv(items: &[Item]) -> String {
    let mut s = String::from("\u{feff}Πρόβλημα;Αρχείο\r\n");
    for it in items {
        for p in &it.paths {
            s.push_str(&format!("\"{}\";\"{}\"\r\n", it.title.replace('"', "\"\""), p.display().to_string().replace('"', "\"\"")));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(path: &str) -> Track {
        Track { path: PathBuf::from(path), ext: "mp3".into(), size: 5_000_000, duration: 200.0, bitrate: 320, ..Default::default() }
    }

    #[test]
    fn finds_problems() {
        let mut good = t("/m/Daft Punk - One More Time.mp3");
        good.artist = "Daft Punk".into();
        good.title = "One More Time".into();
        good.has_cover = true;
        let mut bad = t("/m/track01.mp3");
        bad.artist = "DAFT PUNK".into();
        bad.title = "ONE MORE TIME".into();
        let mut empty = t("/m/x.mp3");
        empty.bitrate = 96;
        let items = run(&[good, bad, empty]);
        let get = |id: &str| items.iter().find(|i| i.id == id).unwrap().paths.len();
        assert_eq!(get("no_cover"), 2);
        assert_eq!(get("no_artist"), 1);
        assert_eq!(get("messy"), 1);
        assert_eq!(get("dups"), 1);
        assert_eq!(get("name_mismatch"), 1);
        assert_eq!(get("low_bitrate"), 1);
        assert!(score(&items, 3) < 50);
    }
}

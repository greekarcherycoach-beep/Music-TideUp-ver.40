//! Bulk tag tools (like Music Tag Studio): set / find-replace / case / key format / tags from file name /
//! file name from tags. Everything is computed as a preview first (`compute`), nothing is written here.
use crate::model::Track;
use crate::textfix;
use lofty::tag::ItemKey;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Field {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Year,
    Track,
    Disc,
    Bpm,
    Key,
}

impl Field {
    pub const ALL: [Field; 10] = [Field::Title, Field::Artist, Field::Album, Field::AlbumArtist, Field::Genre, Field::Year, Field::Track, Field::Disc, Field::Bpm, Field::Key];
    pub fn label(self) -> &'static str {
        match self {
            Field::Title => "Τίτλος",
            Field::Artist => "Καλλιτέχνης",
            Field::Album => "Άλμπουμ",
            Field::AlbumArtist => "Καλλ. άλμπουμ",
            Field::Genre => "Genre",
            Field::Year => "Έτος",
            Field::Track => "Track",
            Field::Disc => "Disc",
            Field::Bpm => "BPM",
            Field::Key => "Key",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Field::Title => "title",
            Field::Artist => "artist",
            Field::Album => "album",
            Field::AlbumArtist => "albumartist",
            Field::Genre => "genre",
            Field::Year => "year",
            Field::Track => "track",
            Field::Disc => "disc",
            Field::Bpm => "bpm",
            Field::Key => "key",
        }
    }
    pub fn from_name(n: &str) -> Option<Field> {
        Field::ALL.into_iter().find(|f| f.name() == n.to_lowercase())
    }
    pub fn item_key(self) -> ItemKey {
        match self {
            Field::Title => ItemKey::TrackTitle,
            Field::Artist => ItemKey::TrackArtist,
            Field::Album => ItemKey::AlbumTitle,
            Field::AlbumArtist => ItemKey::AlbumArtist,
            Field::Genre => ItemKey::Genre,
            Field::Year => ItemKey::RecordingDate,
            Field::Track => ItemKey::TrackNumber,
            Field::Disc => ItemKey::DiscNumber,
            Field::Bpm => ItemKey::IntegerBpm,
            Field::Key => ItemKey::InitialKey,
        }
    }
    pub fn get(self, t: &Track) -> String {
        match self {
            Field::Title => t.title.clone(),
            Field::Artist => t.artist.clone(),
            Field::Album => t.album.clone(),
            Field::AlbumArtist => t.albumartist.clone(),
            Field::Genre => t.genre_string(),
            Field::Year => t.year.map(|v| v.to_string()).unwrap_or_default(),
            Field::Track => t.track.map(|v| v.to_string()).unwrap_or_default(),
            Field::Disc => t.disc.map(|v| v.to_string()).unwrap_or_default(),
            Field::Bpm => t.bpm.map(|v| format!("{}", v.round() as i64)).unwrap_or_default(),
            Field::Key => t.key.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ToolKind {
    Set,
    Replace,
    Case,
    KeyFormat,
    FromFilename,
    RenameFromTags,
    ArtistMerge,
    Online,
    FindArtist,
    Fingerprint,
}

impl ToolKind {
    pub const ALL: [ToolKind; 10] = [ToolKind::FromFilename, ToolKind::RenameFromTags, ToolKind::ArtistMerge, ToolKind::Fingerprint, ToolKind::FindArtist, ToolKind::Online, ToolKind::Set, ToolKind::Replace, ToolKind::Case, ToolKind::KeyFormat];
    pub fn label(self) -> &'static str {
        match self {
            ToolKind::Set => "Ορισμός τιμής πεδίου",
            ToolKind::Replace => "Εύρεση / αντικατάσταση",
            ToolKind::Case => "Κεφαλαία / καθαρισμός κενών",
            ToolKind::KeyFormat => "Μορφή Key (Camelot / Open Key / Standard)",
            ToolKind::FromFilename => "Tags από όνομα αρχείου",
            ToolKind::RenameFromTags => "Όνομα αρχείου από tags",
            ToolKind::Online => "Συμπλήρωση από internet (MusicBrainz): άλμπουμ / έτος / track",
            ToolKind::Fingerprint => "Αναγνώριση από τον ήχο (AcoustID fingerprint)",
            ToolKind::FindArtist => "Βρες τον πραγματικό καλλιτέχνη (όταν γράφει «Various Artists»)",
            ToolKind::ArtistMerge => "Ορθογραφία καλλιτεχνών (συγχώνευση παραλλαγών)",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum CaseTool {
    Title,
    Sentence,
    Upper,
    Lower,
    Trim,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum KeyFmt {
    Camelot,
    OpenKey,
    Standard,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolSpec {
    pub kind: ToolKind,
    pub field: Field,
    pub value: String,
    pub find: String,
    pub repl: String,
    pub regex: bool,
    pub case: CaseTool,
    pub key_fmt: KeyFmt,
    pub pattern: String,
    pub only_empty: bool,
}

impl Default for ToolSpec {
    fn default() -> Self {
        ToolSpec { kind: ToolKind::FromFilename, field: Field::Genre, value: String::new(), find: String::new(), repl: String::new(), regex: false, case: CaseTool::Title, key_fmt: KeyFmt::Camelot, pattern: "{artist} - {title}".into(), only_empty: true }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Change {
    pub fields: Vec<(Field, String, String)>, // field, old, new
    pub rename: Option<String>,               // new file name (with extension)
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.rename.is_none()
    }
    pub fn describe(&self, old_name: &str) -> String {
        let mut v: Vec<String> = self.fields.iter().map(|(f, o, n)| format!("{}: «{}» → «{}»", f.label(), o, n)).collect();
        if let Some(r) = &self.rename {
            v.push(format!("αρχείο: {} → {}", old_name, r));
        }
        v.join("  ·  ")
    }
}

// ---------------------------------------------------------------------------
// key conversion (port of Music Tag Studio)
// ---------------------------------------------------------------------------
const SH: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
const MAJ: [i32; 12] = [8, 3, 10, 5, 12, 7, 2, 9, 4, 11, 6, 1];

fn note_index(n: &str) -> Option<usize> {
    match n {
        "C#" => Some(1),
        "D#" => Some(3),
        "Gb" => Some(6),
        "G#" => Some(8),
        "A#" => Some(10),
        _ => SH.iter().position(|x| *x == n),
    }
}

/// -> (pitch class, minor)
pub fn parse_key(s: &str) -> Option<(usize, bool)> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_lowercase();
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() && digits.len() <= 2 && s.len() == digits.len() + 1 {
        let n: i32 = digits.parse().ok()?;
        let last = lower.chars().last()?;
        if (1..=12).contains(&n) {
            match last {
                'a' | 'b' => {
                    let minor = last == 'a';
                    return (0..12).find(|&p| (if minor { MAJ[(p + 3) % 12] } else { MAJ[p] }) == n).map(|p| (p, minor));
                }
                'd' | 'm' => {
                    let cam = (n + 6) % 12 + 1;
                    let minor = last == 'm';
                    return (0..12).find(|&p| (if minor { MAJ[(p + 3) % 12] } else { MAJ[p] }) == cam).map(|p| (p, minor));
                }
                _ => {}
            }
        }
        return None;
    }
    let mut ch = s.chars();
    let first = ch.next()?.to_ascii_uppercase();
    if !('A'..='G').contains(&first) {
        return None;
    }
    let mut rest: String = ch.collect();
    let mut name = first.to_string();
    if let Some(c) = rest.chars().next() {
        if matches!(c, '#' | 'b' | '♯' | '♭') {
            name.push(match c {
                '♯' => '#',
                '♭' => 'b',
                x => x,
            });
            rest = rest[c.len_utf8()..].to_string();
        }
    }
    let rest = rest.trim().to_lowercase();
    let minor = match rest.as_str() {
        "" | "maj" | "major" | "dur" => false,
        "m" | "min" | "minor" | "moll" => true,
        _ => return None,
    };
    note_index(&name).map(|p| (p, minor))
}

pub fn format_key(k: (usize, bool), f: KeyFmt) -> String {
    let (p, minor) = k;
    let cam = if minor { MAJ[(p + 3) % 12] } else { MAJ[p] };
    match f {
        KeyFmt::Camelot => format!("{}{}", cam, if minor { 'A' } else { 'B' }),
        KeyFmt::OpenKey => format!("{}{}", (cam - 8 + 12) % 12 + 1, if minor { 'm' } else { 'd' }),
        KeyFmt::Standard => format!("{}{}", SH[p], if minor { "m" } else { "" }),
    }
}

// ---------------------------------------------------------------------------
fn fill(pattern: &str, t: &Track) -> String {
    let stem = t.stem();
    let re = regex::Regex::new(r"\{(\w+)\}").unwrap();
    re.replace_all(pattern, |c: &regex::Captures| {
        let k = c[1].to_lowercase();
        match k.as_str() {
            "filename" | "stem" => stem.clone(),
            "track" => t.track.map(|n| format!("{:02}", n)).unwrap_or_default(),
            _ => Field::from_name(&k).map(|f| f.get(t)).unwrap_or_default(),
        }
    })
    .into_owned()
}

fn case_apply(s: &str, c: CaseTool) -> String {
    let s = textfix::collapse_spaces(s).trim().to_string();
    let mut o = textfix::CleanOpts::default();
    match c {
        CaseTool::Trim => s,
        CaseTool::Upper => s.to_uppercase(),
        CaseTool::Lower => s.to_lowercase(),
        CaseTool::Title => textfix::title_case(&s, &o),
        CaseTool::Sentence => {
            o.case_mode = textfix::CaseMode::Sentence;
            textfix::sentence_case(&s, &o)
        }
    }
}

/// `{artist} - {title}` → regex with one capture per placeholder.
fn pattern_regex(p: &str) -> Option<(regex::Regex, Vec<String>)> {
    let ph = regex::Regex::new(r"\{(\w+)\}").ok()?;
    let mut names = vec![];
    let mut out = String::from("^");
    let mut last = 0;
    for m in ph.captures_iter(p) {
        let g = m.get(0)?;
        out.push_str(&regex::escape(&p[last..g.start()]));
        out.push_str("(.+?)");
        names.push(m[1].to_lowercase());
        last = g.end();
    }
    out.push_str(&regex::escape(&p[last..]));
    out.push('$');
    Some((regex::Regex::new(&out).ok()?, names))
}

pub fn compute(t: &Track, spec: &ToolSpec) -> Change {
    let mut ch = Change::default();
    let mut push = |f: Field, new: String, ch: &mut Change| {
        let old = f.get(t);
        let new = new.trim().to_string();
        if new != old && !(f == Field::Bpm && new.is_empty()) {
            ch.fields.push((f, old, new));
        }
    };
    match spec.kind {
        ToolKind::Set => {
            let v = fill(&spec.value, t);
            if !spec.only_empty || spec.field.get(t).is_empty() {
                push(spec.field, v, &mut ch);
            }
        }
        ToolKind::Replace => {
            if spec.find.is_empty() {
                return ch;
            }
            let old = spec.field.get(t);
            let re = if spec.regex { regex::RegexBuilder::new(&spec.find).case_insensitive(true).build() } else { regex::RegexBuilder::new(&regex::escape(&spec.find)).case_insensitive(true).build() };
            if let Ok(re) = re {
                let new = re.replace_all(&old, spec.repl.as_str()).into_owned();
                push(spec.field, new, &mut ch);
            }
        }
        ToolKind::Case => {
            let old = spec.field.get(t);
            if spec.field == Field::Genre {
                let v: Vec<String> = t.genres.iter().map(|g| case_apply(g, spec.case)).collect();
                push(spec.field, v.join("; "), &mut ch);
            } else {
                push(spec.field, case_apply(&old, spec.case), &mut ch);
            }
        }
        ToolKind::KeyFormat => {
            if let Some(k) = parse_key(&t.key) {
                push(Field::Key, format_key(k, spec.key_fmt), &mut ch);
            }
        }
        ToolKind::FromFilename => {
            if let Some((re, names)) = pattern_regex(&spec.pattern) {
                if let Some(c) = re.captures(&t.stem()) {
                    for (i, n) in names.iter().enumerate() {
                        if let Some(f) = Field::from_name(n) {
                            let v = c[i + 1].trim().to_string();
                            let v = if matches!(f, Field::Track | Field::Disc | Field::Year | Field::Bpm) { v.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().trim_start_matches('0').to_string() } else { v };
                            let v = if f == Field::Track && v.is_empty() { continue } else { v };
                            if v.is_empty() || (spec.only_empty && !f.get(t).is_empty()) {
                                continue;
                            }
                            push(f, v, &mut ch);
                        }
                    }
                }
            }
        }
        ToolKind::ArtistMerge | ToolKind::Online | ToolKind::FindArtist | ToolKind::Fingerprint => {}
        ToolKind::RenameFromTags => {
            let stem = fill(&spec.pattern, t);
            let stem = textfix::sanitize_stem(stem.trim_matches(|c: char| c == ' ' || c == '-' || c == '.'));
            if !stem.is_empty() && !fill_has_gap(&spec.pattern, t) {
                let name = format!("{}.{}", stem, t.ext);
                if name != t.file_name() {
                    ch.rename = Some(name);
                }
            }
        }
    }
    ch
}

/// Normalised comparison key for an artist name: no case, accents, leading "the", punctuation or "&"/"and".
pub fn artist_key(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let base: String = s.nfkd().filter(|c| !('\u{300}'..='\u{36f}').contains(c)).collect::<String>().to_lowercase();
    let base = base.trim().trim_start_matches("the ").replace(" and ", " ").replace('&', " ");
    base.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// old spelling → most common spelling, for every artist that has several spellings.
pub fn artist_map(tracks: &[&Track]) -> std::collections::HashMap<String, String> {
    use std::collections::HashMap;
    let mut groups: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for t in tracks {
        for a in [&t.artist, &t.albumartist] {
            let a = a.trim();
            if a.is_empty() {
                continue;
            }
            let k = artist_key(a);
            if !k.is_empty() {
                *groups.entry(k).or_default().entry(a.to_string()).or_default() += 1;
            }
        }
    }
    let mut out = HashMap::new();
    for (_, g) in groups {
        if g.len() < 2 {
            continue;
        }
        let mut v: Vec<(&String, &usize)> = g.iter().collect();
        // most frequent; ties: the one with capitals mixed (not all lower/upper), then longest
        v.sort_by(|a, b| b.1.cmp(a.1).then_with(|| mixed(b.0).cmp(&mixed(a.0))).then_with(|| b.0.len().cmp(&a.0.len())).then_with(|| a.0.cmp(b.0)));
        let best = v[0].0.clone();
        for (name, _) in v.into_iter().skip(1) {
            out.insert(name.clone(), best.clone());
        }
    }
    out
}

fn mixed(s: &str) -> bool {
    s.chars().any(|c| c.is_uppercase()) && s.chars().any(|c| c.is_lowercase())
}

/// Computes the changes for every track (index into `tracks`).
pub fn compute_all(tracks: &[&Track], spec: &ToolSpec) -> Vec<(usize, Change)> {
    if spec.kind == ToolKind::ArtistMerge {
        let map = artist_map(tracks);
        return tracks
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let mut ch = Change::default();
                for f in [Field::Artist, Field::AlbumArtist] {
                    let old = f.get(t);
                    if let Some(n) = map.get(old.trim()) {
                        ch.fields.push((f, old.clone(), n.clone()));
                    }
                }
                if ch.is_empty() { None } else { Some((i, ch)) }
            })
            .collect();
    }
    tracks.iter().enumerate().filter_map(|(i, t)| {
        let c = compute(t, spec);
        if c.is_empty() { None } else { Some((i, c)) }
    }).collect()
}

/// A placeholder that resolves to nothing would produce names like " - .mp3" – skip those files.
fn fill_has_gap(pattern: &str, t: &Track) -> bool {
    let re = regex::Regex::new(r"\{(\w+)\}").unwrap();
    let r = re.captures_iter(pattern).any(|c| {
        let k = c[1].to_lowercase();
        k != "filename" && k != "stem" && Field::from_name(&k).map(|f| f.get(t).is_empty()).unwrap_or(true)
    });
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tr(stem: &str) -> Track {
        Track { path: PathBuf::from(format!("/m/{stem}.mp3")), ext: "mp3".into(), ..Default::default() }
    }

    #[test]
    fn keys_roundtrip() {
        assert_eq!(parse_key("8A"), Some((9, true))); // A minor
        assert_eq!(format_key(parse_key("Am").unwrap(), KeyFmt::Camelot), "8A");
        assert_eq!(format_key(parse_key("8A").unwrap(), KeyFmt::Standard), "Am");
        assert_eq!(format_key(parse_key("C").unwrap(), KeyFmt::Camelot), "8B");
        assert_eq!(format_key(parse_key("C").unwrap(), KeyFmt::OpenKey), "1d");
        assert_eq!(format_key(parse_key("Am").unwrap(), KeyFmt::OpenKey), "1m");
        assert_eq!(parse_key("1m"), Some((9, true)));
        assert_eq!(parse_key("F# minor"), Some((6, true)));
        assert_eq!(parse_key("hello"), None);
    }

    #[test]
    fn from_filename_fills_empty_only() {
        let mut t = tr("03 - Daft Punk - One More Time");
        let spec = ToolSpec { kind: ToolKind::FromFilename, pattern: "{track} - {artist} - {title}".into(), ..Default::default() };
        let c = compute(&t, &spec);
        assert_eq!(c.fields.len(), 3);
        assert!(c.fields.iter().any(|(f, _, n)| *f == Field::Track && n == "3"));
        assert!(c.fields.iter().any(|(f, _, n)| *f == Field::Artist && n == "Daft Punk"));
        t.artist = "Existing".into();
        assert!(!compute(&t, &spec).fields.iter().any(|(f, ..)| *f == Field::Artist));
    }

    #[test]
    fn rename_from_tags() {
        let mut t = tr("junk");
        t.artist = "A".into();
        t.title = "B: C".into();
        let spec = ToolSpec { kind: ToolKind::RenameFromTags, pattern: "{artist} - {title}".into(), ..Default::default() };
        assert_eq!(compute(&t, &spec).rename.as_deref(), Some("A - B - C.mp3"));
        t.title.clear();
        assert!(compute(&t, &spec).rename.is_none());
    }

    #[test]
    fn artist_variants_merge() {
        let mk = |a: &str| Track { artist: a.into(), ..tr("x") };
        let ts = vec![mk("The Beatles"), mk("The Beatles"), mk("Beatles"), mk("BEATLES"), mk("Björk"), mk("Bjork")];
        let refs: Vec<&Track> = ts.iter().collect();
        let m = artist_map(&refs);
        assert_eq!(m.get("Beatles").map(String::as_str), Some("The Beatles"));
        assert_eq!(m.get("BEATLES").map(String::as_str), Some("The Beatles"));
        assert!(m.contains_key("Bjork") || m.contains_key("Björk"));
        assert!(!m.contains_key("The Beatles"));
    }

    #[test]
    fn replace_and_case() {
        let mut t = tr("x");
        t.artist = "the  BEATLES".into();
        let c = compute(&t, &ToolSpec { kind: ToolKind::Case, field: Field::Artist, case: CaseTool::Title, ..Default::default() });
        assert_eq!(c.fields[0].2, "The Beatles");
        let c = compute(&t, &ToolSpec { kind: ToolKind::Replace, field: Field::Artist, find: "the ".into(), repl: "".into(), ..Default::default() });
        assert_eq!(c.fields[0].2, "BEATLES");
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    #[test]
    fn standard_to_camelot_and_back() {
        let c = |s: &str| parse_key(s).map(|k| format_key(k, KeyFmt::Camelot));
        assert_eq!(c("Am").as_deref(), Some("8A"));
        assert_eq!(c("Bbm").as_deref(), Some("3A"));
        assert_eq!(c("A#m").as_deref(), Some("3A"));
        assert_eq!(c("Gm").as_deref(), Some("6A"));
        assert_eq!(c("Dm").as_deref(), Some("7A"));
        assert_eq!(c("Fm").as_deref(), Some("4A"));
        assert_eq!(c("Cm").as_deref(), Some("5A"));
        assert_eq!(c("Em").as_deref(), Some("9A"));
        assert_eq!(c("B").as_deref(), Some("1B"));
        assert_eq!(c("C").as_deref(), Some("8B"));
        assert_eq!(c("F#m").as_deref(), Some("11A"));
        assert_eq!(c("8A").as_deref(), Some("8A")); // already Camelot: unchanged
        assert_eq!(c("Am (Camelot)"), None);
        for p in 0..12 {
            for m in [false, true] {
                let s = format_key((p, m), KeyFmt::Standard);
                assert_eq!(parse_key(&s), Some((p, m)), "{s}");
                let cs = format_key((p, m), KeyFmt::Camelot);
                assert_eq!(parse_key(&cs), Some((p, m)), "{cs}");
            }
        }
    }
}

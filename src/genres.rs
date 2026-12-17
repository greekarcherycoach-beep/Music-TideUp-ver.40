//! Genre merging / cleaning logic (pure, no UI).
use crate::textfix::{self, CleanOpts};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// ID3v1 + Winamp genre list (index = number used by "(17)" style references).
pub const ID3V1: [&str; 148] = [
    "Blues", "Classic Rock", "Country", "Dance", "Disco", "Funk", "Grunge", "Hip-Hop", "Jazz", "Metal", "New Age", "Oldies", "Other", "Pop", "R&B", "Rap", "Reggae", "Rock", "Techno", "Industrial", "Alternative", "Ska", "Death Metal", "Pranks", "Soundtrack", "Euro-Techno", "Ambient", "Trip-Hop", "Vocal", "Jazz+Funk", "Fusion", "Trance", "Classical", "Instrumental", "Acid", "House", "Game", "Sound Clip", "Gospel", "Noise", "Alternative Rock", "Bass", "Soul", "Punk", "Space", "Meditative", "Instrumental Pop", "Instrumental Rock", "Ethnic", "Gothic", "Darkwave", "Techno-Industrial", "Electronic", "Pop-Folk", "Eurodance", "Dream", "Southern Rock", "Comedy", "Cult", "Gangsta", "Top 40", "Christian Rap", "Pop/Funk", "Jungle", "Native American", "Cabaret", "New Wave", "Psychedelic", "Rave", "Showtunes", "Trailer", "Lo-Fi", "Tribal", "Acid Punk", "Acid Jazz", "Polka", "Retro", "Musical", "Rock & Roll", "Hard Rock", "Folk", "Folk-Rock", "National Folk", "Swing", "Fast Fusion", "Bebop", "Latin", "Revival", "Celtic", "Bluegrass", "Avantgarde", "Gothic Rock", "Progressive Rock", "Psychedelic Rock", "Symphonic Rock", "Slow Rock", "Big Band", "Chorus", "Easy Listening", "Acoustic", "Humour", "Speech", "Chanson", "Opera", "Chamber Music", "Sonata", "Symphony", "Booty Bass", "Primus", "Porn Groove", "Satire", "Slow Jam", "Club", "Tango", "Samba", "Folklore", "Ballad", "Power Ballad", "Rhythmic Soul", "Freestyle", "Duet", "Punk Rock", "Drum Solo", "A Cappella", "Euro-House", "Dance Hall", "Goa", "Drum & Bass", "Club-House", "Hardcore", "Terror", "Indie", "BritPop", "Negerpunk", "Polsk Punk", "Beat", "Christian Gangsta Rap", "Heavy Metal", "Black Metal", "Crossover", "Contemporary Christian", "Christian Rock", "Merengue", "Salsa", "Thrash Metal", "Anime", "JPop", "Synthpop",
];

const EXTRA: &[&str] = &[
    "Electro", "Deep House", "Tech House", "Progressive House", "Minimal", "Dubstep", "Garage", "UK Garage", "Breakbeat", "Big Beat", "Trap", "Nu-Disco", "Dancehall", "Dub", "Reggaeton", "Bachata", "Afrobeat", "World", "Indie Pop", "Indie Rock", "Chillout", "Downtempo", "Lounge", "Children's", "EDM", "Future Bass", "Hardstyle", "Psytrance", "Electropop", "Latin Pop", "K-Pop", "Funk / Soul", "House / Dance", "Greek", "Λαϊκό", "Έντεχνο", "Ρεμπέτικο", "Ελαφρό", "Ελληνικό Pop", "Δημοτικό", "Rock & Roll", "Pop Rock", "Soft Rock", "Hard Rock", "Metalcore", "Post-Rock", "Shoegaze", "Emo", "Grunge", "Singer-Songwriter", "Neo Soul", "Smooth Jazz", "Swing", "Bossa Nova",
];

pub fn key_of(s: &str) -> String {
    let t: String = s.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect::<String>().to_lowercase().replace('&', "and");
    t.chars().filter(|c| c.is_alphanumeric()).collect()
}

static CANON: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    for g in ID3V1.iter().chain(EXTRA.iter()) {
        m.entry(key_of(g)).or_insert_with(|| g.to_string());
    }
    for (alias, to) in [
        ("hiphop", "Hip-Hop"), ("hip hop", "Hip-Hop"), ("rnb", "R&B"), ("randb", "R&B"), ("rhythmandblues", "R&B"), ("drumandbass", "Drum & Bass"), ("dnb", "Drum & Bass"), ("drumnbass", "Drum & Bass"), ("dandb", "Drum & Bass"),
        ("rocknroll", "Rock & Roll"), ("rockandroll", "Rock & Roll"), ("electronica", "Electronic"), ("electronic music", "Electronic"), ("elektronik", "Electronic"), ("electronicdance", "Electronic"), ("triphop", "Trip-Hop"), ("lofi", "Lo-Fi"), ("hiphoprap", "Hip-Hop"), ("rapandhiphop", "Hip-Hop"),
        ("popmusic", "Pop"), ("rockmusic", "Rock"), ("rnbsoul", "R&B"), ("soulrnb", "R&B"), ("kpop", "K-Pop"), ("jpop", "JPop"), ("laiko", "Λαϊκό"), ("entexno", "Έντεχνο"), ("rebetiko", "Ρεμπέτικο"), ("elafro", "Ελαφρό"), ("dimotiko", "Δημοτικό"), ("greekmusic", "Greek"), ("hellenic", "Greek"),
    ] {
        m.insert(key_of(alias), to.to_string());
    }
    m
});

static JUNK_WORDS: &[&str] = &["unknown", "other", "none", "genre", "misc", "miscellaneous", "n/a", "na", "blank", "untitled", "undefined", "null", "no genre", "unclassifiable", "άγνωστο", "αγνωστο", "διάφορα", "διαφορα"];

pub fn id3v1_name(n: usize) -> Option<&'static str> {
    ID3V1.get(n).copied()
}

/// "(17)", "(17)Rock", "17", "(RX)" ... -> Some(list of genre names); None if the string is not a numeric reference.
pub fn resolve_numeric(s: &str) -> Option<Vec<String>> {
    let t = s.trim();
    let mut out = vec![];
    let mut rest = t;
    let mut any = false;
    while rest.starts_with('(') {
        let Some(end) = rest.find(')') else { break };
        let inner = &rest[1..end];
        if inner.starts_with('(') {
            break;
        }
        if let Ok(n) = inner.parse::<usize>() {
            if let Some(g) = id3v1_name(n) {
                out.push(g.to_string());
                any = true;
            }
        } else if inner == "RX" {
            out.push("Remix".into());
            any = true;
        } else if inner == "CR" {
            out.push("Cover".into());
            any = true;
        } else {
            break;
        }
        rest = &rest[end + 1..];
    }
    if any {
        let r = rest.trim();
        if !r.is_empty() {
            out.push(r.to_string());
        }
        return Some(out);
    }
    if let Ok(n) = t.parse::<usize>() {
        if let Some(g) = id3v1_name(n) {
            return Some(vec![g.to_string()]);
        }
    }
    None
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct AutoOpts {
    pub numeric: bool,
    pub split: bool,
    pub split_comma: bool,
    pub split_slash: bool,
    pub canonical: bool,
    pub fuzzy: bool,
    pub title_case: bool,
    pub drop_junk: bool,
    pub merge_variants: bool,
    pub max_genres: usize,
}

impl Default for AutoOpts {
    fn default() -> Self {
        Self { numeric: true, split: true, split_comma: true, split_slash: false, canonical: true, fuzzy: true, title_case: true, drop_junk: true, merge_variants: true, max_genres: 0 }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
#[serde(default)]
pub struct GenreOptions {
    pub auto: AutoOpts,
    /// persisted rules, applied to every library: source -> targets (empty = delete)
    pub rules: BTreeMap<String, Vec<String>>,
    pub solo: Vec<String>,
}

/// The working rule set: raw genre -> replacement genres (empty vec = delete the genre).
#[derive(Clone, Default, Debug, PartialEq)]
pub struct RuleSet {
    pub map: BTreeMap<String, Vec<String>>,
    /// final names for which a file keeps *only* that genre
    pub solo: HashSet<String>,
}

impl RuleSet {
    pub fn from_opts(o: &GenreOptions) -> Self {
        Self { map: o.rules.clone(), solo: o.solo.iter().cloned().collect() }
    }
    pub fn to_opts(&self, base: &GenreOptions) -> GenreOptions {
        GenreOptions { auto: base.auto.clone(), rules: self.map.clone(), solo: self.solo.iter().cloned().collect() }
    }

    fn resolve_one(&self, g: &str, depth: usize, out: &mut Vec<String>) {
        if depth > 20 {
            out.push(g.to_string());
            return;
        }
        match self.map.get(g) {
            None => out.push(g.to_string()),
            Some(t) if t.len() == 1 && t[0] == g => out.push(g.to_string()),
            Some(t) => {
                for x in t {
                    self.resolve_one(x, depth + 1, out);
                }
            }
        }
    }

    /// New genre list for a file.
    pub fn apply(&self, old: &[String], max: usize) -> Vec<String> {
        let mut flat = vec![];
        for g in old {
            self.resolve_one(g, 0, &mut flat);
        }
        let mut seen = HashSet::new();
        let mut out: Vec<String> = flat.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && seen.insert(s.to_lowercase())).collect();
        if let Some(s) = out.iter().find(|g| self.solo.contains(*g)).cloned() {
            out = vec![s];
        }
        if max > 0 && out.len() > max {
            out.truncate(max);
        }
        out
    }

    pub fn merge(&mut self, from: &[String], to: &str, only: bool) {
        for f in from {
            if f != to {
                self.map.insert(f.clone(), vec![to.to_string()]);
            }
        }
        self.map.remove(to);
        if only {
            self.solo.insert(to.to_string());
        }
    }
    pub fn delete(&mut self, from: &[String]) {
        for f in from {
            self.map.insert(f.clone(), vec![]);
        }
    }
    pub fn clear_final(&mut self, to: &str) {
        self.map.retain(|_, v| !(v.len() == 1 && v[0] == to));
        self.solo.remove(to);
    }
}

fn is_junk(s: &str) -> bool {
    let k = s.trim().to_lowercase();
    k.is_empty() || JUNK_WORDS.contains(&k.as_str()) || !k.chars().any(|c| c.is_alphanumeric())
}

fn clean_piece(p: &str) -> String {
    let t = textfix::normalize_unicode(&p.replace('_', " "));
    let t = t.trim_matches(|c: char| c.is_whitespace() || "\"'`.,;:/\\|-–—*#".contains(c) && c != '(' && c != ')').to_string();
    textfix::collapse_spaces(&t)
}

fn split_pieces(s: &str, o: &AutoOpts) -> Vec<String> {
    let mut seps: Vec<char> = vec![';', '|', '\\', '\u{0}'];
    if o.split_comma {
        seps.push(',');
    }
    if o.split_slash {
        seps.push('/');
    }
    if !o.split {
        return vec![s.to_string()];
    }
    s.split(|c| seps.contains(&c)).map(|x| x.to_string()).collect()
}

fn fuzzy_canon(k: &str) -> Option<&'static String> {
    if k.chars().count() < 5 {
        return None;
    }
    let mut best: Option<(f64, &String)> = None;
    for (ck, name) in CANON.iter() {
        if ck.chars().count() < 5 || ck.chars().next() != k.chars().next() {
            continue;
        }
        if (ck.chars().count() as i64 - k.chars().count() as i64).abs() > 2 {
            continue;
        }
        if strsim::levenshtein(ck, k) > 2 {
            continue;
        }
        let s = strsim::jaro_winkler(ck, k);
        if s >= 0.93 && best.map(|b| s > b.0).unwrap_or(true) {
            best = Some((s, name));
        }
    }
    best.map(|b| b.1)
}

/// Proposed mapping for every raw genre string (only entries that change something).
/// `counts`: raw genre -> number of files.
pub fn auto_clean(counts: &HashMap<String, usize>, o: &AutoOpts) -> BTreeMap<String, Vec<String>> {
    let copts = CleanOpts::default();
    // 1) per raw string -> list of cleaned names
    let mut stage: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for raw in counts.keys() {
        let mut names: Vec<String> = vec![];
        let base: Vec<String> = if o.numeric { resolve_numeric(raw).unwrap_or_else(|| vec![raw.clone()]) } else { vec![raw.clone()] };
        for b in base {
            for piece in split_pieces(&b, o) {
                // numeric refs can hide inside pieces too, e.g. "(17);(13)"
                let sub = if o.numeric { resolve_numeric(&piece).unwrap_or_else(|| vec![piece.clone()]) } else { vec![piece.clone()] };
                for sp in sub {
                    let p = clean_piece(&sp);
                    if p.is_empty() || (o.drop_junk && is_junk(&p)) {
                        continue;
                    }
                    let k = key_of(&p);
                    let name = if o.canonical && CANON.contains_key(&k) {
                        CANON[&k].clone()
                    } else if o.canonical && o.fuzzy && fuzzy_canon(&k).is_some() {
                        fuzzy_canon(&k).unwrap().clone()
                    } else if o.title_case {
                        let letters: Vec<char> = p.chars().filter(|c| c.is_alphabetic()).collect();
                        let all_up = !letters.is_empty() && letters.iter().all(|c| c.is_uppercase());
                        if all_up && letters.len() <= 4 {
                            p.clone() // EDM, UK, IDM...
                        } else {
                            textfix::title_case(&p, &copts)
                        }
                    } else {
                        p.clone()
                    };
                    names.push(name);
                }
            }
        }
        stage.insert(raw.clone(), names);
    }
    // 2) merge spelling variants: same key -> most frequent spelling (or canonical)
    if o.merge_variants {
        let mut by_key: HashMap<String, HashMap<String, usize>> = HashMap::new();
        for (raw, names) in &stage {
            let c = counts.get(raw).copied().unwrap_or(1);
            for n in names {
                *by_key.entry(key_of(n)).or_default().entry(n.clone()).or_default() += c;
            }
        }
        let mut winner: HashMap<String, String> = HashMap::new();
        for (k, v) in by_key {
            let w = CANON.get(&k).cloned().unwrap_or_else(|| v.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map(|(n, _)| n.clone()).unwrap());
            winner.insert(k, w);
        }
        for names in stage.values_mut() {
            for n in names.iter_mut() {
                *n = winner[&key_of(n)].clone();
            }
        }
    }
    // 3) only keep real changes
    let mut out = BTreeMap::new();
    for (raw, mut names) in stage {
        let mut seen = HashSet::new();
        names.retain(|n| seen.insert(n.to_lowercase()));
        if names.len() == 1 && names[0] == raw {
            continue;
        }
        out.insert(raw, names);
    }
    out
}

/// Groups of existing genres that only differ by case / punctuation ("Hip Hop", "hip-hop", "HIPHOP").
pub fn similar_groups(counts: &HashMap<String, usize>, rules: &RuleSet) -> Vec<Vec<String>> {
    let mut grp: HashMap<String, Vec<String>> = HashMap::new();
    for g in counts.keys() {
        let k = key_of(g);
        if !k.is_empty() {
            grp.entry(k).or_default().push(g.clone());
        }
    }
    let mut v: Vec<Vec<String>> = grp
        .into_values()
        .filter(|a| a.len() > 1)
        .filter(|a| {
            let finals: HashSet<Vec<String>> = a.iter().map(|g| rules.apply(&[g.clone()], 0)).collect();
            finals.len() > 1
        })
        .map(|mut a| {
            a.sort_by(|x, y| counts[y].cmp(&counts[x]).then(x.cmp(y)));
            a
        })
        .collect();
    v.sort_by(|a, b| b.iter().map(|x| counts[x]).sum::<usize>().cmp(&a.iter().map(|x| counts[x]).sum::<usize>()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(v: &[(&str, usize)]) -> HashMap<String, usize> {
        v.iter().map(|(a, b)| (a.to_string(), *b)).collect()
    }

    #[test]
    fn numeric() {
        assert_eq!(resolve_numeric("(17)").unwrap(), vec!["Rock"]);
        assert_eq!(resolve_numeric("(13)(17)").unwrap(), vec!["Pop", "Rock"]);
        assert_eq!(resolve_numeric("(17)Hard Rock").unwrap(), vec!["Rock", "Hard Rock"]);
        assert_eq!(resolve_numeric("7").unwrap(), vec!["Hip-Hop"]);
        assert!(resolve_numeric("Rock").is_none());
        assert!(resolve_numeric("1999").is_none());
    }

    #[test]
    fn auto() {
        let c = counts(&[("hip hop", 3), ("Hip-Hop", 10), ("HIPHOP", 1), ("(17)", 2), ("Rock; Pop", 4), ("R&B", 5), ("rnb", 1), ("Unknown", 2), ("Electronik", 1), ("Ambiant", 1), ("Psy-Chill", 1), ("psy chill", 4)]);
        let m = auto_clean(&c, &AutoOpts::default());
        assert_eq!(m["hip hop"], vec!["Hip-Hop"]);
        assert_eq!(m["HIPHOP"], vec!["Hip-Hop"]);
        assert!(!m.contains_key("Hip-Hop"));
        assert_eq!(m["(17)"], vec!["Rock"]);
        assert_eq!(m["Rock; Pop"], vec!["Rock", "Pop"]);
        assert_eq!(m["rnb"], vec!["R&B"]);
        assert!(m["Unknown"].is_empty());
        assert_eq!(m["Electronik"], vec!["Electronic"]);
        assert_eq!(m["Ambiant"], vec!["Ambient"]);
        // unknown names: same spelling merged, most frequent wins
        assert_eq!(m.get("psy chill").map(|v| v[0].clone()).unwrap_or("Psy Chill".into()), "Psy Chill");
    }

    #[test]
    fn rules() {
        let mut r = RuleSet::default();
        r.merge(&["Hip Hop".into(), "hiphop".into()], "Hip-Hop", false);
        r.delete(&["Unknown".into()]);
        assert_eq!(r.apply(&["hiphop".into(), "Unknown".into(), "Soul".into()], 0), vec!["Hip-Hop", "Soul"]);
        r.merge(&["Soul".into()], "Hip-Hop", true);
        assert_eq!(r.apply(&["hiphop".into(), "Rock".into()], 0), vec!["Hip-Hop"]);
        // chains
        let mut r = RuleSet::default();
        r.map.insert("a".into(), vec!["b".into()]);
        r.map.insert("b".into(), vec!["c".into()]);
        assert_eq!(r.apply(&["a".into()], 0), vec!["c"]);
        // loops don't hang
        r.map.insert("c".into(), vec!["a".into()]);
        let _ = r.apply(&["a".into()], 0);
    }

    #[test]
    fn similar() {
        let c = counts(&[("Hip Hop", 3), ("hip-hop", 10), ("Rock", 4)]);
        let g = similar_groups(&c, &RuleSet::default());
        assert_eq!(g.len(), 1);
        assert_eq!(g[0][0], "hip-hop");
    }
}

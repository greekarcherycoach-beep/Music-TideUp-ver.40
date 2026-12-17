//! Text normalisation helpers for file / tag names (pure functions, no I/O).
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaseMode {
    Keep,
    Title,
    Sentence,
    Lower,
    Upper,
}

impl CaseMode {
    pub const ALL: [CaseMode; 5] = [CaseMode::Keep, CaseMode::Title, CaseMode::Sentence, CaseMode::Lower, CaseMode::Upper];
    pub fn label(self) -> &'static str {
        match self {
            CaseMode::Keep => "Χωρίς αλλαγή",
            CaseMode::Title => "Κάθε Λέξη Με Κεφαλαίο",
            CaseMode::Sentence => "Μόνο το πρώτο γράμμα κεφαλαίο",
            CaseMode::Lower => "όλα πεζά",
            CaseMode::Upper => "ΟΛΑ ΚΕΦΑΛΑΙΑ",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct CleanOpts {
    pub case_mode: CaseMode,
    pub small_words: bool,
    pub acronyms: String,
    pub strip_numbering: bool,
    pub strip_copy: bool,
    pub unicode_fix: bool,
    pub underscores: bool,
    pub fix_spaces: bool,
    pub fix_punct: bool,
    pub remove_urls: bool,
    pub remove_junk: bool,
    pub remove_original_mix: bool,
    pub remove_remastered: bool,
    pub remove_emoji: bool,
    pub normalize_feat: bool,
    pub balance_parens: bool,
    pub custom_regex: Vec<String>,
}

impl Default for CleanOpts {
    fn default() -> Self {
        CleanOpts {
            case_mode: CaseMode::Title,
            small_words: true,
            acronyms: "DJ, MC, UK, USA, US, UFO, OST, DNB, EDM, TV, NYC, LA, DC, BBC, AC/DC, R&B, D&B, ID, EP, LP, VIP, XXX, OMG, KC, MJ, JJ, TLC, NWA, ABBA, REM".into(),
            strip_numbering: true,
            strip_copy: true,
            unicode_fix: true,
            underscores: true,
            fix_spaces: true,
            fix_punct: true,
            remove_urls: true,
            remove_junk: true,
            remove_original_mix: false,
            remove_remastered: false,
            remove_emoji: true,
            normalize_feat: true,
            balance_parens: true,
            custom_regex: vec![],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Title,
    Artist,
    Album,
}

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

// ---------------------------------------------------------------------------
// Unicode
// ---------------------------------------------------------------------------
fn cp1252_byte(c: char) -> Option<u8> {
    let u = c as u32;
    if u < 0x80 || (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    Some(match u {
        0x20AC => 0x80,
        0x201A => 0x82,
        0x0192 => 0x83,
        0x201E => 0x84,
        0x2026 => 0x85,
        0x2020 => 0x86,
        0x2021 => 0x87,
        0x02C6 => 0x88,
        0x2030 => 0x89,
        0x0160 => 0x8A,
        0x2039 => 0x8B,
        0x0152 => 0x8C,
        0x017D => 0x8E,
        0x2018 => 0x91,
        0x2019 => 0x92,
        0x201C => 0x93,
        0x201D => 0x94,
        0x2022 => 0x95,
        0x2013 => 0x96,
        0x2014 => 0x97,
        0x02DC => 0x98,
        0x2122 => 0x99,
        0x0161 => 0x9A,
        0x203A => 0x9B,
        0x0153 => 0x9C,
        0x017E => 0x9E,
        0x0178 => 0x9F,
        _ => return None,
    })
}

/// Best-effort repair of UTF-8 text that was decoded as Windows-1252 ("Ã©" → "é", "Î±" → "α").
pub fn fix_mojibake(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let suspicious = chars.windows(2).any(|w| {
        matches!(w[0], 'Ã' | 'Â' | 'Î' | 'Ï' | 'Ð' | 'Ñ' | 'Å' | 'Ä') && (w[1] as u32 >= 0x80 && (w[1] as u32) < 0xC0 || cp1252_byte(w[1]).map(|b| b >= 0x80).unwrap_or(false) && (w[1] as u32) > 0xFF)
    });
    if !suspicious {
        return s.to_string();
    }
    let mut bytes = Vec::with_capacity(chars.len());
    for c in &chars {
        match cp1252_byte(*c) {
            Some(b) => bytes.push(b),
            None => return s.to_string(),
        }
    }
    match String::from_utf8(bytes) {
        Ok(r) if r.chars().count() < chars.len() && !r.contains('\u{FFFD}') => r,
        _ => s.to_string(),
    }
}

pub fn normalize_unicode(s: &str) -> String {
    let s = fix_mojibake(s);
    let mut out = String::with_capacity(s.len());
    for c in s.nfc() {
        let u = c as u32;
        match c {
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{00AD}' | '\u{200E}' | '\u{200F}' => {}
            '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\t' => out.push(' '),
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' | '\u{00B4}' | '\u{0060}' => out.push('\''),
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' => out.push('"'),
            '\u{FF01}'..='\u{FF5E}' => out.push(char::from_u32(u - 0xFEE0).unwrap_or(c)),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

pub fn strip_emoji(s: &str) -> String {
    s.chars()
        .filter(|c| {
            let u = *c as u32;
            !((0x1F000..=0x1FAFF).contains(&u) || (0x2600..=0x27BF).contains(&u) || (0x2B00..=0x2BFF).contains(&u) || u == 0xFE0F || u == 0x200D || (0x2300..=0x23FF).contains(&u))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Numbering / copy suffixes
// ---------------------------------------------------------------------------
re!(RE_TRACKWORD, r"(?i)^\s*(?:track|trk|κομμάτι)\s*(\d{1,3})\b\s*[\.\-_:\)]?\s*(\S.*)$");
re!(RE_NUM_DELIM, r"^\s*\(?(\d{1,3})(\s*)([\.\-_\)\]])(\s*)(\S.*)$");
re!(RE_NUM_ZERO, r"^\s*(0\d{1,2})\s+(\S.*)$");

/// "01. Title", "01 - Title", "1) Title", "Track 05 Title", "01 Title" (zero padded) → (1, "Title").
/// A title that merely starts with a number ("99 Problems", "1999") is left alone.
pub fn split_leading_number(s: &str) -> Option<(u32, String)> {
    if let Some(c) = RE_TRACKWORD.captures(s) {
        return Some((c[1].parse().ok()?, c[2].trim().to_string()));
    }
    if let Some(c) = RE_NUM_DELIM.captures(s) {
        let rest = c[5].trim();
        let first = rest.chars().next()?;
        let delim = &c[3];
        let spaced = !c[2].is_empty() || !c[4].is_empty();
        // "3.5 stars", "1-800-xxx": a digit right after the delimiter means it is not numbering
        if !(first.is_ascii_digit() && (delim == "." || delim == "-") && !spaced) {
            return Some((c[1].parse().ok()?, rest.to_string()));
        }
    }
    if let Some(c) = RE_NUM_ZERO.captures(s) {
        let rest = c[2].trim();
        if !rest.starts_with(|ch: char| "-–—.".contains(ch)) {
            return Some((c[1].parse().ok()?, rest.to_string()));
        }
    }
    None
}

pub fn strip_leading_numbering(s: &str) -> String {
    let mut cur = s.to_string();
    for _ in 0..2 {
        match split_leading_number(&cur) {
            Some((_, rest)) if !rest.trim().is_empty() => cur = rest,
            _ => break,
        }
    }
    cur
}

re!(RE_COPY_SUFFIX, r"(?i)(?:\s*[\(\[]\s*\d{1,3}\s*[\)\]]|[\s_\-]*(?:copy|αντίγραφο|αντιγραφο)(?:\s*[\(\[]?\d{1,3}[\)\]]?)?)\s*$");
re!(RE_COPY_PREFIX, r"(?i)^\s*(?:copy of|αντίγραφο του|αντιγραφο του)\s+");

pub fn strip_copy_markers(s: &str) -> String {
    let mut t = s.to_string();
    for _ in 0..3 {
        let a = RE_COPY_PREFIX.replace(&t, "").to_string();
        let b = RE_COPY_SUFFIX.replace(&a, "").to_string();
        if b == t || b.trim().is_empty() {
            if !b.trim().is_empty() {
                t = b;
            }
            break;
        }
        t = b;
    }
    t
}

// ---------------------------------------------------------------------------
// Junk removal
// ---------------------------------------------------------------------------
re!(RE_URL, r"(?i)(?:https?://[^\s\]\)\}]+|\bwww\.[a-z0-9\-]+(?:\.[a-z0-9\-]+)+[^\s\]\)\}]*|\b[a-z0-9][a-z0-9\-]*\.(?:com|net|org|info|biz|ru|gr|eu|co\.uk|ws|tk|su|xyz|pl|ua)\b)");
re!(RE_EMPTY_BRACKETS, r"[\(\[\{]\s*[\)\]\}]");

const JUNK_PHRASES: &[&str] = &[
    r"official(?:\s+(?:hd\s+)?(?:music\s+|lyrics?\s+)?(?:video|audio|visuali[sz]er|clip|track|release|version))?",
    r"(?:official\s+)?(?:music|lyrics?|lyric)\s+video",
    r"lyrics?(?:\s+video)?",
    r"with\s+lyrics",
    r"visuali[sz]er",
    r"video(?:\s*clip)?",
    r"videoclip",
    r"audio",
    r"full\s+hd",
    r"hd(?:\s+video)?",
    r"hq",
    r"high\s+quality",
    r"4k",
    r"1080p",
    r"720p",
    r"\d{2,3}\s*kbps",
    r"mp3",
    r"free\s+download",
    r"free\s+dl",
    r"download",
    r"explicit(?:\s+version)?",
    r"clean(?:\s+version)?",
    r"out\s+now",
    r"new",
    r"[a-z0-9\-\.]*(?:soundcloud|youtube|youtu\.be|spotify|mp3skull|zippyshare)[a-z0-9\-\.]*",
];

static RE_JUNK_BRACKET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)[\(\[\{{]\s*(?:{})\s*[\)\]\}}]", JUNK_PHRASES.join("|"))).unwrap());
re!(RE_JUNK_TRAIL, r"(?i)\s*-\s*(?:official\s+(?:music\s+)?(?:video|audio)|lyrics?(?:\s+video)?|hd|hq|free\s+download)\s*$");
re!(RE_ORIG_MIX, r"(?i)[\(\[\{]\s*original\s+(?:mix|version)\s*[\)\]\}]");
re!(RE_REMASTER, r"(?i)[\(\[\{]\s*(?:\d{4}\s+)?remaster(?:ed)?(?:\s+(?:version|edition))?(?:\s+\d{4})?\s*[\)\]\}]");
re!(RE_REMASTER_TRAIL, r"(?i)\s*-\s*(?:\d{4}\s+)?remaster(?:ed)?(?:\s+(?:version|edition))?(?:\s+\d{4})?\s*$");

pub fn remove_urls(s: &str) -> String {
    RE_URL.replace_all(s, "").to_string()
}

pub fn remove_empty_brackets(s: &str) -> String {
    let mut t = s.to_string();
    for _ in 0..3 {
        let n = RE_EMPTY_BRACKETS.replace_all(&t, "").to_string();
        if n == t {
            break;
        }
        t = n;
    }
    t
}

pub fn remove_junk(s: &str, o: &CleanOpts) -> String {
    let mut t = RE_JUNK_BRACKET.replace_all(s, "").to_string();
    t = RE_JUNK_TRAIL.replace(&t, "").to_string();
    if o.remove_original_mix {
        t = RE_ORIG_MIX.replace_all(&t, "").to_string();
    }
    if o.remove_remastered {
        t = RE_REMASTER.replace_all(&t, "").to_string();
        t = RE_REMASTER_TRAIL.replace(&t, "").to_string();
    }
    t
}

// ---------------------------------------------------------------------------
// Spaces & punctuation
// ---------------------------------------------------------------------------
re!(RE_DASH_LONG, r"\s*[\u{2010}\u{2012}-\u{2015}\u{2212}]\s*");
re!(RE_DASH_SPACED, r"\s+-\s*|\s*-\s+");
re!(RE_SPACE_BEFORE_P, r"\s+([,;:!?])");
re!(RE_SPACE_BEFORE_DOT, r"\s+\.(\s|$)");
re!(RE_NOSPACE_AFTER, r"([,;])(\p{L})");
re!(RE_COLON_AFTER, r"(\p{L}):(\p{L}{2,})");
re!(RE_OPEN_SPACE, r"([\(\[\{])\s+");
re!(RE_CLOSE_SPACE, r"\s+([\)\]\}])");
re!(RE_BEFORE_OPEN, r"([\p{L}\d])([\(\[])");
re!(RE_AFTER_CLOSE, r"([\)\]])([\p{L}\d])");
re!(RE_AMP, r"(\p{L}+)\s*&\s*(\p{L}+)");
re!(RE_AMP2, r"\s*&\s*");
re!(RE_ELLIPSIS, r"\.{4,}");
re!(RE_MULTI_SPACE, r"\s+");
re!(RE_MULTI_DASH, r"(\s*-\s*){2,}");

pub fn collapse_spaces(s: &str) -> String {
    RE_MULTI_SPACE.replace_all(s, " ").trim().to_string()
}

pub fn fix_spaces(s: &str, punct: bool) -> String {
    let mut t = s.replace('…', "...");
    t = RE_ELLIPSIS.replace_all(&t, "...").to_string();
    t = RE_DASH_LONG.replace_all(&t, " - ").to_string();
    t = RE_DASH_SPACED.replace_all(&t, " - ").to_string();
    t = collapse_spaces(&t);
    t = RE_MULTI_DASH.replace_all(&t, " - ").to_string();
    if punct {
        t = RE_SPACE_BEFORE_P.replace_all(&t, "$1").to_string();
        t = RE_SPACE_BEFORE_DOT.replace_all(&t, ".$1").to_string();
        t = RE_NOSPACE_AFTER.replace_all(&t, "$1 $2").to_string();
        t = RE_COLON_AFTER.replace_all(&t, "$1: $2").to_string();
        t = RE_OPEN_SPACE.replace_all(&t, "$1").to_string();
        t = RE_CLOSE_SPACE.replace_all(&t, "$1").to_string();
        t = RE_BEFORE_OPEN.replace_all(&t, "$1 $2").to_string();
        t = RE_AFTER_CLOSE.replace_all(&t, "$1 $2").to_string();
        t = RE_AMP
            .replace_all(&t, |c: &regex::Captures| {
                if c[1].chars().count() == 1 && c[2].chars().count() == 1 {
                    format!("{}&{}", &c[1], &c[2])
                } else {
                    format!("{} & {}", &c[1], &c[2])
                }
            })
            .to_string();
        t = RE_AMP2
            .replace_all(&t, |c: &regex::Captures| {
                let _ = c;
                " & ".to_string()
            })
            .to_string();
        // restore R&B style that the generic pass may have spaced again
        t = Regex::new(r"\b(\p{L}) & (\p{L})\b").unwrap().replace_all(&t, "$1&$2").to_string();
    }
    let t = collapse_spaces(&t);
    t.trim_matches(|c: char| c == '-' || c == ' ').to_string()
}

re!(RE_FEAT, r"(?i)\b(?:featuring|feat|ft)\b\.?");
re!(RE_VS, r"(?i)\b(?:versus|vs)\b\.?");

pub fn normalize_feat(s: &str) -> String {
    let t = RE_FEAT.replace_all(s, "feat.").to_string();
    RE_VS.replace_all(&t, "vs.").to_string()
}

/// Remove stray closing brackets and close the open ones at the end.
pub fn balance_brackets(s: &str) -> String {
    let mut stack: Vec<char> = Vec::new();
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '(' | '[' | '{' => {
                stack.push(c);
                out.push(c);
            }
            ')' | ']' | '}' => {
                let want = match c {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if stack.last() == Some(&want) {
                    stack.pop();
                    out.push(c);
                } // else: stray closer dropped
            }
            _ => out.push(c),
        }
    }
    while let Some(o) = stack.pop() {
        out = out.trim_end().to_string();
        out.push(match o {
            '(' => ')',
            '[' => ']',
            _ => '}',
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Casing
// ---------------------------------------------------------------------------
const SMALL_WORDS: &[&str] = &[
    "a", "an", "the", "and", "but", "or", "nor", "for", "so", "yet", "of", "in", "on", "at", "to", "by", "up", "as", "vs", "vs.", "feat", "feat.", "ft", "via", "with", "from", "into", "off", "per", "de", "la", "le", "el", "y", "e",
];
const ROMAN: &[&str] = &["II", "III", "IV", "VI", "VII", "VIII", "IX", "XI", "XII", "XIII", "XIV", "XV", "XVI", "XVII", "XVIII", "XIX", "XX"];

fn acronym_set(list: &str) -> HashSet<String> {
    list.split(',').map(|x| x.trim().to_uppercase()).filter(|x| !x.is_empty()).collect()
}

fn is_apos(c: char) -> bool {
    c == '\'' || c == '’'
}

#[derive(Clone, Copy, PartialEq)]
enum Recase {
    Title,
    Sentence,
}

fn recase(s: &str, o: &CleanOpts, mode: Recase) -> String {
    let acr = acronym_set(&o.acronyms);
    recase_with(s, o, mode, &acr)
}

fn recase_with(s: &str, o: &CleanOpts, mode: Recase, acr: &HashSet<String>) -> String {
    let has_lower = s.chars().any(|c| c.is_lowercase());
    let has_upper = s.chars().any(|c| c.is_uppercase());
    let all_upper = has_upper && !has_lower;
    let all_lower = has_lower && !has_upper;
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(s.len());
    let mut cap_next = true; // start of a segment: capitalise whatever it is
    let mut sent_start = true;
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if c.is_alphanumeric() {
            let mut j = i;
            while j < n && (chars[j].is_alphanumeric() || (is_apos(chars[j]) && j > i && j + 1 < n && chars[j + 1].is_alphabetic() && chars[j - 1].is_alphanumeric())) {
                j += 1;
            }
            let tok: String = chars[i..j].iter().collect();
            let up = tok.to_uppercase();
            let low = tok.to_lowercase();
            let alpha_n = tok.chars().filter(|c| c.is_alphabetic()).count();
            let tok_all_upper = tok == up && alpha_n > 0;
            let small = SMALL_WORDS.contains(&low.as_str());
            let has_inner_upper = tok.chars().skip(1).any(|c| c.is_uppercase()) && tok.chars().any(|c| c.is_lowercase());
            let res = if acr.contains(&up) {
                up
            } else if tok_all_upper && alpha_n >= 2 && ROMAN.contains(&up.as_str()) && !all_upper {
                up
            } else if !all_upper && !all_lower && tok_all_upper && (2..=3).contains(&alpha_n) && tok.chars().all(|c| c.is_ascii_alphabetic()) && !small {
                tok.clone()
            } else if !all_upper && !all_lower && has_inner_upper {
                tok.clone()
            } else {
                let capitalise = match mode {
                    Recase::Title => !(o.small_words && !cap_next && small),
                    Recase::Sentence => sent_start,
                };
                if capitalise {
                    let mut it = low.chars();
                    let first: String = it.next().map(|f| f.to_uppercase().collect()).unwrap_or_default();
                    first + it.as_str()
                } else {
                    low
                }
            };
            out.push_str(&res);
            cap_next = false;
            sent_start = false;
            i = j;
        } else {
            out.push(c);
            if "([{-:/&.!?\"".contains(c) {
                cap_next = true;
            }
            if matches!(c, '.' | '!' | '?') {
                sent_start = true;
            }
            i += 1;
        }
    }
    out
}

pub fn title_case(s: &str, o: &CleanOpts) -> String {
    recase(s, o, Recase::Title)
}

pub fn sentence_case(s: &str, o: &CleanOpts) -> String {
    recase(s, o, Recase::Sentence)
}

pub fn apply_case(s: &str, o: &CleanOpts) -> String {
    match o.case_mode {
        CaseMode::Keep => s.to_string(),
        CaseMode::Title => title_case(s, o),
        CaseMode::Sentence => sentence_case(s, o),
        CaseMode::Lower => s.to_lowercase(),
        CaseMode::Upper => s.to_uppercase(),
    }
}

// ---------------------------------------------------------------------------
// Cleaner = options + compiled custom regexes
// ---------------------------------------------------------------------------
pub struct Cleaner {
    pub o: CleanOpts,
    custom: Vec<Regex>,
    acr: HashSet<String>,
}

pub fn validate_regex(p: &str) -> Result<(), String> {
    Regex::new(p).map(|_| ()).map_err(|e| e.to_string().lines().last().unwrap_or("").to_string())
}

impl Cleaner {
    pub fn new(o: &CleanOpts) -> Self {
        let custom = o.custom_regex.iter().filter_map(|p| Regex::new(p).ok()).collect();
        Cleaner { o: o.clone(), custom, acr: acronym_set(&o.acronyms) }
    }

    pub fn clean(&self, s: &str, field: Field) -> String {
        let o = &self.o;
        let mut t = s.to_string();
        if o.unicode_fix {
            t = normalize_unicode(&t);
        }
        if o.underscores {
            t = t.replace('_', " ");
        }
        if o.remove_emoji {
            t = strip_emoji(&t);
        }
        if o.remove_urls {
            t = remove_urls(&t);
        }
        if o.remove_junk || o.remove_original_mix || o.remove_remastered {
            t = remove_junk(&t, o);
        }
        for r in &self.custom {
            t = r.replace_all(&t, "").to_string();
        }
        t = remove_empty_brackets(&t);
        if o.strip_numbering && field != Field::Album {
            t = strip_leading_numbering(&collapse_spaces(&t));
        }
        if o.strip_copy {
            t = strip_copy_markers(&t);
        }
        if o.normalize_feat {
            t = normalize_feat(&t);
        }
        if o.fix_spaces {
            t = fix_spaces(&t, o.fix_punct);
        } else {
            t = collapse_spaces(&t);
        }
        t = match o.case_mode {
            CaseMode::Title => recase_with(&t, o, Recase::Title, &self.acr),
            CaseMode::Sentence => recase_with(&t, o, Recase::Sentence, &self.acr),
            _ => apply_case(&t, o),
        };
        if o.balance_parens {
            t = balance_brackets(&t);
        }
        collapse_spaces(&t)
    }
}

pub fn clean_text(s: &str, o: &CleanOpts, field: Field) -> String {
    Cleaner::new(o).clean(s, field)
}

// ---------------------------------------------------------------------------
// Windows file names
// ---------------------------------------------------------------------------
const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];

/// Make a file *stem* valid on Windows (keeps it readable).
pub fn sanitize_stem(stem: &str) -> String {
    let chars: Vec<char> = stem.chars().collect();
    let mut s = String::with_capacity(stem.len());
    for (i, &c) in chars.iter().enumerate() {
        match c {
            ':' => {
                let prev = if i > 0 { chars[i - 1] } else { ' ' };
                let next = chars.get(i + 1).copied().unwrap_or(' ');
                if prev.is_ascii_digit() && next.is_ascii_digit() {
                    s.push('.');
                } else {
                    s.push_str(" - ");
                }
            }
            '"' => s.push('\''),
            '/' | '\\' | '|' => s.push('-'),
            '<' | '>' | '?' | '*' => {}
            c if c.is_control() => {}
            c => s.push(c),
        }
    }
    let s = collapse_spaces(&s);
    let s = RE_MULTI_DASH.replace_all(&s, " - ").to_string();
    let s = s.trim_matches(|c: char| c == ' ' || c == '.' || c == '-').to_string();
    let first = s.split('.').next().unwrap_or("").trim().to_uppercase();
    if RESERVED.contains(&first.as_str()) {
        format!("{}_", s)
    } else {
        s
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Truncate `stem` at a char boundary so that `stem + ext` fits `max_units` UTF-16 units.
pub fn truncate_stem(stem: &str, ext: &str, max_units: usize) -> String {
    let budget = max_units.saturating_sub(utf16_len(ext));
    if utf16_len(stem) <= budget {
        return stem.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in stem.chars() {
        let l = c.len_utf16();
        if used + l > budget {
            break;
        }
        used += l;
        out.push(c);
    }
    out.trim_end_matches(|c: char| c == ' ' || c == '.').to_string()
}

/// Maximum number of UTF-16 units for the whole file name inside a directory of `dir_len` chars.
pub fn max_name_units(dir_len: usize) -> usize {
    255usize.min(258usize.saturating_sub(dir_len + 1)).max(40)
}

// ---------------------------------------------------------------------------
// File name parsing
// ---------------------------------------------------------------------------
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Parsed {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub track: Option<u32>,
}

re!(RE_LEAD_URL_BRACKET, r"(?i)^\s*[\[\(\{]\s*(?:https?://)?(?:www\.)?[^\]\)\}\s]+\.[a-z]{2,6}[^\]\)\}]*[\]\)\}]\s*[-–—:]?\s*");
re!(RE_LEAD_URL_PLAIN, r"(?i)^\s*(?:https?://)?(?:www\.)?[a-z0-9\-]+\.(?:com|net|org|info|biz|ru|gr|eu|co\.uk|ws|tk|su|xyz|pl|ua)\s*[-–—:]\s*");
re!(RE_PARSE_SEP, r"\s*[\u{2013}\u{2014}\u{2015}\u{2212}]\s*|\s+-\s*|\s*-\s+");
re!(RE_ONLY_NUM, r"^\d{1,3}$");

/// Guess artist / album / title / track from names like "Artist - Album - 05 Title", "01. Title", "Artist_-_Title".
pub fn parse_filename(stem: &str) -> Parsed {
    let mut s = stem.replace('_', " ");
    s = RE_LEAD_URL_BRACKET.replace(&s, "").to_string();
    s = RE_LEAD_URL_PLAIN.replace(&s, "").to_string();
    s = strip_copy_markers(&s);
    s = normalize_unicode(&s);
    let s = RE_PARSE_SEP.replace_all(&s, " - ").to_string();
    let mut parts: Vec<String> = s.split(" - ").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    let mut out = Parsed::default();
    if parts.is_empty() {
        return out;
    }
    let is_num = |p: &str| RE_ONLY_NUM.is_match(p);
    if parts.len() >= 2 && is_num(&parts[0]) {
        out.track = parts[0].parse().ok();
        parts.remove(0);
    } else if parts.len() >= 3 && is_num(&parts[1]) {
        out.track = parts[1].parse().ok();
        parts.remove(1);
    } else if parts.len() >= 4 && is_num(&parts[2]) {
        out.track = parts[2].parse().ok();
        parts.remove(2);
    }
    let last = parts.len() - 1;
    if out.track.is_none() {
        if let Some((n, rest)) = split_leading_number(&parts[last]) {
            if !rest.is_empty() {
                out.track = Some(n);
                parts[last] = rest;
            }
        }
    }
    match parts.len() {
        1 => out.title = parts[0].clone(),
        2 => {
            out.artist = parts[0].clone();
            out.title = parts[1].clone();
        }
        3 => {
            out.artist = parts[0].clone();
            out.album = parts[1].clone();
            out.title = parts[2].clone();
        }
        _ => {
            out.artist = parts[0].clone();
            out.album = parts[1].clone();
            out.title = parts[2..].join(" - ");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o() -> CleanOpts {
        CleanOpts::default()
    }
    fn c(s: &str) -> String {
        clean_text(s, &o(), Field::Title)
    }

    #[test]
    fn title_case_english() {
        assert_eq!(title_case("the lord of the rings", &o()), "The Lord of the Rings");
        assert_eq!(title_case("DON'T STOP BELIEVIN'", &o()), "Don't Stop Believin'");
        assert_eq!(title_case("don't stop", &o()), "Don't Stop");
        assert_eq!(title_case("hip-hop beats", &o()), "Hip-Hop Beats");
        assert_eq!(title_case("one (radio edit)", &o()), "One (Radio Edit)");
        assert_eq!(title_case("one [extended mix]", &o()), "One [Extended Mix]");
        assert_eq!(title_case("dj snake - turn down for what", &o()), "DJ Snake - Turn Down for What");
        assert_eq!(title_case("rocky ii", &o()), "Rocky Ii"); // lower-case roman numerals are ambiguous
        assert_eq!(title_case("Rocky II", &o()), "Rocky II");
        assert_eq!(title_case("a day in the life", &o()), "A Day in the Life");
        assert_eq!(title_case("McDonald and iPhone", &o()), "McDonald and iPhone");
    }

    #[test]
    fn title_case_greek() {
        assert_eq!(title_case("ΑΓΑΠΗ ΜΟΥ ΜΟΝΗ", &o()), "Αγαπη Μου Μονη");
        assert_eq!(title_case("σε θέλω πάντα", &o()), "Σε Θέλω Πάντα");
        assert_eq!(title_case("ΤΟ ΤΡΑΓΟΥΔΙ ΤΟΥ ΑΝΕΜΟΥ", &o()), "Το Τραγουδι Του Ανεμου");
        // final sigma
        assert_eq!(title_case("ΚΟΣΜΟΣ", &o()), "Κοσμος");
        assert_eq!(title_case("άλμπουμ ΓΙΑ ΠΑΝΤΑ", &o()), "Άλμπουμ Για Παντα");
    }

    #[test]
    fn sentence_and_other_cases() {
        assert_eq!(sentence_case("HELLO WORLD. HOW ARE YOU", &o()), "Hello world. How are you");
        let mut x = o();
        x.case_mode = CaseMode::Upper;
        assert_eq!(apply_case("abc δεφ", &x), "ABC ΔΕΦ");
        x.case_mode = CaseMode::Lower;
        assert_eq!(apply_case("ABC ΔΕΦΣ", &x), "abc δεφς");
    }

    #[test]
    fn numbering() {
        assert_eq!(strip_leading_numbering("01. Song"), "Song");
        assert_eq!(strip_leading_numbering("01 - Song"), "Song");
        assert_eq!(strip_leading_numbering("1) Song"), "Song");
        assert_eq!(strip_leading_numbering("Track 05 Song"), "Song");
        assert_eq!(strip_leading_numbering("01 Song"), "Song");
        assert_eq!(strip_leading_numbering("01 - 02 - Song"), "Song");
        assert_eq!(strip_leading_numbering("99 Problems"), "99 Problems");
        assert_eq!(strip_leading_numbering("1999"), "1999");
        assert_eq!(strip_leading_numbering("7 Nation Army"), "7 Nation Army");
        assert_eq!(strip_leading_numbering("3.5 Stars"), "3.5 Stars");
        assert_eq!(strip_leading_numbering("01"), "01");
    }

    #[test]
    fn copy_markers() {
        assert_eq!(strip_copy_markers("Song (1)"), "Song");
        assert_eq!(strip_copy_markers("Song - Copy"), "Song");
        assert_eq!(strip_copy_markers("Song copy 2"), "Song");
        assert_eq!(strip_copy_markers("Song - αντίγραφο"), "Song");
        assert_eq!(strip_copy_markers("Copy of Song"), "Song");
        assert_eq!(strip_copy_markers("Song"), "Song");
    }

    #[test]
    fn spaces_and_dashes() {
        assert_eq!(fix_spaces("Artist  -   Title", true), "Artist - Title");
        assert_eq!(fix_spaces("Artist–Title", true), "Artist - Title");
        assert_eq!(fix_spaces("Artist — Title", true), "Artist - Title");
        assert_eq!(fix_spaces("Artist -Title", true), "Artist - Title");
        assert_eq!(fix_spaces("Hip-Hop Mix", true), "Hip-Hop Mix");
        assert_eq!(fix_spaces("Hello ,world !", true), "Hello, world!");
        assert_eq!(fix_spaces("Song ( Remix )", true), "Song (Remix)");
        assert_eq!(fix_spaces("Song(Remix)", true), "Song (Remix)");
        assert_eq!(fix_spaces("Song (Remix)Live", true), "Song (Remix) Live");
        assert_eq!(fix_spaces("Tom&Jerry", true), "Tom & Jerry");
        assert_eq!(fix_spaces("R & B", true), "R&B");
        assert_eq!(fix_spaces("Wait…", true), "Wait...");
        assert_eq!(fix_spaces("Wait.....", true), "Wait...");
        assert_eq!(fix_spaces("- Title -", true), "Title");
    }

    #[test]
    fn junk_removal() {
        assert_eq!(c("Artist - Song (Official Video)"), "Artist - Song");
        assert_eq!(c("Song [HD]"), "Song");
        assert_eq!(c("Song (320kbps) [Free Download]"), "Song");
        assert_eq!(c("[www.mp3site.com] Song"), "Song");
        assert_eq!(c("Song www.example.com"), "Song");
        assert_eq!(c("Song - Official Audio"), "Song");
        assert_eq!(c("Song (Original Mix)"), "Song (Original Mix)");
        let mut x = o();
        x.remove_original_mix = true;
        assert_eq!(clean_text("Song (Original Mix)", &x, Field::Title), "Song");
        x.remove_remastered = true;
        assert_eq!(clean_text("Song (2011 Remastered)", &x, Field::Title), "Song");
        assert_eq!(clean_text("Song - Remastered 2009", &x, Field::Title), "Song");
        assert_eq!(c("Song 🔥🎵"), "Song");
    }

    #[test]
    fn custom_regex_and_validation() {
        let mut x = o();
        x.custom_regex = vec![r"(?i)\s*\(bonus track\)".into(), "(".into()];
        assert_eq!(clean_text("Song (Bonus Track)", &x, Field::Title), "Song");
        assert!(validate_regex("(").is_err());
        assert!(validate_regex("abc").is_ok());
    }

    #[test]
    fn feat_and_balance() {
        assert_eq!(c("song ft. other"), "Song feat. Other");
        assert_eq!(c("song featuring other"), "Song feat. Other");
        assert_eq!(c("a vs b"), "A vs. B");
        assert_eq!(balance_brackets("Song (Remix"), "Song (Remix)");
        assert_eq!(balance_brackets("Song Remix)"), "Song Remix");
        assert_eq!(balance_brackets("A [b (c)]"), "A [b (c)]");
    }

    #[test]
    fn unicode_fixes() {
        assert_eq!(normalize_unicode("Caf\u{e9}"), "Caf\u{e9}");
        assert_eq!(normalize_unicode("e\u{301}"), "\u{e9}");
        assert_eq!(normalize_unicode("ＡＢＣ　１２３"), "ABC 123");
        assert_eq!(normalize_unicode("it’s “x”"), "it's \"x\"");
        assert_eq!(normalize_unicode("a\u{200B}b\u{00A0}c"), "ab c");
        assert_eq!(fix_mojibake("CafÃ©"), "Café");
        assert_eq!(fix_mojibake("Î‘Î³Î¬Ï€Î·"), "Αγάπη");
        assert_eq!(fix_mojibake("Ñandú"), "Ñandú");
        assert_eq!(fix_mojibake("Normal text"), "Normal text");
    }

    #[test]
    fn full_pipeline() {
        assert_eq!(c("01. the  weeknd  -  blinding lights (official video)"), "The Weeknd - Blinding Lights");
        assert_eq!(c("  _song_name_  "), "Song Name");
        assert_eq!(clean_text("01 - Artist", &o(), Field::Artist), "Artist");
        assert_eq!(clean_text("01 Album", &o(), Field::Album), "01 Album");
    }

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_stem("AC/DC: Back In Black?"), "AC-DC - Back In Black");
        assert_eq!(sanitize_stem("Song..."), "Song");
        assert_eq!(sanitize_stem("12:30 Song"), "12.30 Song");
        assert_eq!(sanitize_stem("He said \"hi\""), "He said 'hi'");
        assert_eq!(sanitize_stem("CON"), "CON_");
        assert_eq!(sanitize_stem("aux.remix"), "aux.remix_");
        assert_eq!(sanitize_stem("COM1"), "COM1_");
        assert_eq!(sanitize_stem("Normal"), "Normal");
        assert_eq!(sanitize_stem("<>?*"), "");
    }

    #[test]
    fn truncation() {
        let long = "α".repeat(300);
        let t = truncate_stem(&long, ".mp3", 255);
        assert!(t.encode_utf16().count() + 4 <= 255);
        assert_eq!(truncate_stem("short", ".mp3", 255), "short");
        assert_eq!(max_name_units(10), 247);
        assert!(max_name_units(300) >= 40);
    }

    #[test]
    fn parse_variants() {
        let p = parse_filename("01. Title");
        assert_eq!((p.track, p.title.as_str(), p.artist.as_str()), (Some(1), "Title", ""));
        let p = parse_filename("01 - Artist - Title");
        assert_eq!((p.track, p.artist.as_str(), p.title.as_str()), (Some(1), "Artist", "Title"));
        let p = parse_filename("Artist - Title (Official Video)");
        assert_eq!((p.artist.as_str(), p.title.as_str()), ("Artist", "Title (Official Video)"));
        let p = parse_filename("Artist_-_Title");
        assert_eq!((p.artist.as_str(), p.title.as_str()), ("Artist", "Title"));
        let p = parse_filename("[www.site.com] Artist - Title");
        assert_eq!((p.artist.as_str(), p.title.as_str()), ("Artist", "Title"));
        let p = parse_filename("Artist - Album - 05 Title");
        assert_eq!((p.artist.as_str(), p.album.as_str(), p.track, p.title.as_str()), ("Artist", "Album", Some(5), "Title"));
        let p = parse_filename("Artist - 05 - Title");
        assert_eq!((p.artist.as_str(), p.track, p.title.as_str()), ("Artist", Some(5), "Title"));
        let p = parse_filename("Artist - Album - 05 - Title");
        assert_eq!((p.artist.as_str(), p.album.as_str(), p.track, p.title.as_str()), ("Artist", "Album", Some(5), "Title"));
        let p = parse_filename("Track 07");
        assert!(p.title.contains("07") || p.track == Some(7));
        let p = parse_filename("Song (1)");
        assert_eq!(p.title, "Song");
        let p = parse_filename("Song - Copy");
        assert_eq!(p.title, "Song");
        let p = parse_filename("Artist–Title");
        assert_eq!((p.artist.as_str(), p.title.as_str()), ("Artist", "Title"));
        let p = parse_filename("99 Problems");
        assert_eq!((p.track, p.title.as_str()), (None, "99 Problems"));
    }
}

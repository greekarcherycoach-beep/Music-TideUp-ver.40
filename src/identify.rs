//! Online identification (MusicBrainz text search): fills album / year / track number where they are missing.
//! (No audio fingerprinting: the match is by artist + title, accepted only when both are very similar.)
use crate::covers::{enc, get_json, similarity};
use crate::edit::{Change, Field};
use crate::model::Track;
use anyhow::Result;
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub album: String,
    pub year: Option<u32>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
}

fn sv(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn credit(r: &Value) -> String {
    r["artist-credit"].as_array().map(|a| a.iter().map(|c| format!("{}{}", c["name"].as_str().unwrap_or(""), c["joinphrase"].as_str().unwrap_or(""))).collect::<String>()).unwrap_or_default()
}

fn year_of(d: &str) -> Option<u32> {
    d.get(0..4).and_then(|y| y.parse().ok())
}

/// Chooses the best recording and release from a MusicBrainz recording-search response.
pub fn pick(j: &Value, artist: &str, title: &str, album_hint: &str) -> Option<Found> {
    let mut best: Option<(f32, &Value)> = None;
    for r in j["recordings"].as_array()? {
        let score = r["score"].as_i64().unwrap_or(0) as f32 / 100.0;
        let sim = 0.6 * similarity(title, &sv(r, "title")) + 0.4 * similarity(artist, &credit(r));
        let total = sim * 0.8 + score * 0.2;
        if sim >= 0.85 && best.map(|b| total > b.0).unwrap_or(true) {
            best = Some((total, r));
        }
    }
    let rec = best?.1;
    let mut rels: Vec<&Value> = rec["releases"].as_array()?.iter().filter(|r| !sv(r, "title").is_empty()).collect();
    if rels.is_empty() {
        return None;
    }
    // preference: matches the existing album tag > official album > has a date > earliest
    rels.sort_by(|a, b| {
        let key = |r: &Value| {
            let hint = if album_hint.is_empty() { 0 } else { (similarity(album_hint, &sv(r, "title")) > 0.85) as i32 };
            let official = (sv(r, "status") == "Official") as i32;
            let album = (r["release-group"]["primary-type"].as_str() == Some("Album")) as i32;
            let dated = year_of(&sv(r, "date")).is_some() as i32;
            (-hint, -official, -album, -dated, year_of(&sv(r, "date")).unwrap_or(9999))
        };
        key(a).cmp(&key(b))
    });
    let rel = rels[0];
    let mut f = Found { album: sv(rel, "title"), year: year_of(&sv(rel, "date")), ..Default::default() };
    if let Some(m) = rel["media"].as_array().and_then(|m| m.first()) {
        f.disc = m["position"].as_u64().map(|v| v as u32);
        if let Some(tr) = m["track"].as_array().and_then(|t| t.first()) {
            f.track = tr["number"].as_str().and_then(|n| n.trim().parse().ok());
        }
    }
    Some(f)
}

pub fn lookup(t: &Track) -> Result<Option<Found>> {
    let q = |s: &str| s.replace('"', " ");
    let query = format!("recording:\"{}\" AND artist:\"{}\"", q(&t.title), q(&t.artist));
    let j = get_json(&format!("https://musicbrainz.org/ws/2/recording/?query={}&fmt=json&limit=6", enc(&query)), &[])?;
    Ok(pick(&j, &t.artist, &t.title, &t.album))
}

/// A compilation tag instead of a real artist.
pub fn is_various(a: &str) -> bool {
    let l = a.trim().to_lowercase().replace('.', "");
    l.is_empty() || l == "va" || l.starts_with("various") || l == "διάφοροι" || l == "διάφοροι καλλιτέχνες" || l == "unknown" || l == "unknown artist"
}

/// Files whose artist is «Various Artists» (or empty) but which have a title and an album to search with.
pub fn needs_artist(t: &Track) -> bool {
    is_various(&t.artist) && !t.title.trim().is_empty() && !t.album.trim().is_empty()
}

/// Finds the real artist of a track on a compilation: the recording must match the title and appear on a release whose
/// name matches the album tag. Ambiguous results (different artists) give `None`.
pub fn pick_artist(j: &Value, title: &str, album: &str) -> Option<String> {
    let mut found: Vec<(f32, String)> = vec![];
    for r in j["recordings"].as_array()? {
        if similarity(title, &sv(r, "title")) < 0.9 {
            continue;
        }
        let on_album = r["releases"].as_array().map(|rs| rs.iter().any(|x| similarity(album, &sv(x, "title")) >= 0.85)).unwrap_or(false);
        let who = credit(r);
        if on_album && !is_various(&who) {
            found.push((r["score"].as_i64().unwrap_or(0) as f32, who));
        }
    }
    found.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let best = found.first()?.1.clone();
    if found.iter().any(|(_, a)| similarity(a, &best) < 0.9) {
        return None;
    }
    Some(best)
}

/// Tracks worth fingerprinting: artist missing / «Various Artists» or title missing (or every track when overwriting).
pub fn needs_audio(t: &Track, only_missing: bool) -> bool {
    !only_missing || is_various(&t.artist) || t.title.trim().is_empty()
}

/// Identifies the track from its sound and returns the proposed tag change.
pub fn lookup_audio(t: &Track, key: &str, only_missing: bool) -> Result<Option<Change>> {
    let Some(m) = crate::fingerprint::identify(&t.path, key, t.duration, &t.title)? else { return Ok(None) };
    let mut ch = Change::default();
    if (!only_missing || is_various(&t.artist)) && m.artist != t.artist {
        ch.fields.push((Field::Artist, t.artist.clone(), m.artist.clone()));
    }
    if (!only_missing || t.title.trim().is_empty()) && m.title != t.title {
        ch.fields.push((Field::Title, t.title.clone(), m.title.clone()));
    }
    if t.album.trim().is_empty() {
        if let Some(a) = &m.album {
            ch.fields.push((Field::Album, String::new(), a.clone()));
        }
    }
    Ok(if ch.is_empty() { None } else { Some(ch) })
}

pub fn lookup_artist(t: &Track) -> Result<Option<String>> {
    let q = |s: &str| s.replace('"', " ");
    let query = format!("recording:\"{}\" AND release:\"{}\"", q(&t.title), q(&t.album));
    let j = get_json(&format!("https://musicbrainz.org/ws/2/recording/?query={}&fmt=json&limit=10", enc(&query)), &[])?;
    Ok(pick_artist(&j, &t.title, &t.album))
}

pub fn artist_change(t: &Track, artist: &str) -> Change {
    let mut ch = Change::default();
    ch.fields.push((Field::Artist, t.artist.clone(), artist.to_string()));
    ch
}

/// Only missing fields are proposed (existing tags are never overwritten).
pub fn to_change(t: &Track, f: &Found) -> Change {
    let mut ch = Change::default();
    let mut add = |field: Field, new: String| {
        if !new.is_empty() && field.get(t).is_empty() {
            ch.fields.push((field, String::new(), new));
        }
    };
    add(Field::Album, f.album.clone());
    if let Some(y) = f.year {
        add(Field::Year, y.to_string());
    }
    if let Some(n) = f.track {
        add(Field::Track, n.to_string());
    }
    if let Some(d) = f.disc {
        if d > 1 {
            add(Field::Disc, d.to_string());
        }
    }
    ch
}

pub fn needs_lookup(t: &Track) -> bool {
    !t.artist.trim().is_empty() && !t.title.trim().is_empty() && (t.album.trim().is_empty() || t.year.is_none() || t.track.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_artist_on_compilation() {
        let j = json!({"recordings":[
          {"score":100,"title":"Ball of Fire","artist-credit":[{"name":"Various Artists"}],"releases":[{"title":"Studio One"}]},
          {"score":98,"title":"Ball of Fire","artist-credit":[{"name":"Dennis Alcapone"}],"releases":[{"title":"Soul Jazz Records Presents Studio One"}]},
          {"score":90,"title":"Fire Down Below","artist-credit":[{"name":"Other"}],"releases":[{"title":"Soul Jazz Records Presents Studio One"}]}
        ]});
        assert_eq!(pick_artist(&j, "Ball of Fire", "Soul Jazz Records Presents Studio One").as_deref(), Some("Dennis Alcapone"));
        assert_eq!(pick_artist(&j, "Ball of Fire", "Something else"), None);
        assert!(is_various("Various Artists") && is_various("V.A.") && !is_various("Prince"));
    }

    #[test]
    fn picks_official_album_release() {
        let j = json!({"recordings":[
          {"score":100,"title":"One More Time","artist-credit":[{"name":"Daft Punk"}],"releases":[
            {"title":"One More Time (single)","status":"Official","date":"2000-11-13","release-group":{"primary-type":"Single"},"media":[{"position":1,"track":[{"number":"1"}]}]},
            {"title":"Discovery","status":"Official","date":"2001-03-12","release-group":{"primary-type":"Album"},"media":[{"position":1,"track":[{"number":"2"}]}]},
            {"title":"Bootleg","status":"Bootleg","date":"1999","release-group":{"primary-type":"Album"},"media":[]}
          ]},
          {"score":60,"title":"Something Else","artist-credit":[{"name":"Other"}],"releases":[]}
        ]});
        let f = pick(&j, "Daft Punk", "One More Time", "").unwrap();
        assert_eq!(f, Found { album: "Discovery".into(), year: Some(2001), track: Some(2), disc: Some(1) });
        // an existing album tag steers the choice
        let g = pick(&j, "Daft Punk", "One More Time", "One More Time (single)").unwrap();
        assert_eq!(g.album, "One More Time (single)");
        // poor match is rejected
        assert!(pick(&j, "Someone", "Unrelated song", "").is_none());
    }

    #[test]
    fn only_fills_gaps() {
        let t = Track { artist: "A".into(), title: "B".into(), album: "Mine".into(), ..Default::default() };
        let f = Found { album: "Other".into(), year: Some(2001), track: Some(3), disc: Some(1) };
        let c = to_change(&t, &f);
        assert_eq!(c.fields.len(), 2); // year + track, album untouched
        assert!(needs_lookup(&t));
    }
}

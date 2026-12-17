//! Read-only viewer of ALL tags of every file (like Tag Viewer): dynamic columns, multi-sort, filter, CSV.
use super::widgets::{card, progress, section};
use super::TabCtx;
use crate::tags;
use crate::theme;
use crate::util;
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{ItemKey, ItemValue};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

const ALIASES: &[(&str, &str)] = &[
    ("tit2", "title"), ("tpe1", "artist"), ("talb", "album"), ("tpe2", "albumartist"), ("tcon", "genre"), ("tdrc", "date"), ("tyer", "date"),
    ("trck", "tracknumber"), ("tpos", "discnumber"), ("tbpm", "bpm"), ("tkey", "initialkey"), ("tcom", "composer"), ("tpub", "label"),
    ("tsrc", "isrc"), ("tit3", "subtitle"), ("tcop", "copyright"), ("tenc", "encodedby"), ("tlen", "length_ms"), ("tmed", "media"),
    ("©nam", "title"), ("©art", "artist"), ("©alb", "album"), ("aart", "albumartist"), ("©gen", "genre"), ("©day", "date"), ("trkn", "tracknumber"),
    ("disk", "discnumber"), ("tmpo", "bpm"), ("©wrt", "composer"), ("©cmt", "comment"), ("cprt", "copyright"), ("key", "initialkey"),
    ("year", "date"), ("band", "albumartist"), ("comm", "comment"), ("uslt", "lyrics"),
];
const PRIORITY: &[&str] = &["title", "artist", "album", "albumartist", "genre", "bpm", "initialkey", "date", "tracknumber", "discnumber", "composer"];

fn label(k: &str) -> String {
    match k {
        "_rel" => "Αρχείο",
        "_fmt" => "Μορφή",
        "_br" => "kbps",
        "_len" => "sec",
        "_sr" => "Hz",
        "_ch" => "Κανάλια",
        "_bits" => "Bit",
        "_size" => "Μέγεθος",
        "_cover" => "Εξώφυλλο",
        "title" => "Όνομα",
        "artist" => "Καλλιτέχνης",
        "album" => "Άλμπουμ",
        "albumartist" => "Καλλ. άλμπουμ",
        "genre" => "Genre",
        "bpm" => "BPM",
        "initialkey" => "Key (Camelot)",
        "date" => "Έτος",
        "tracknumber" => "Track",
        "discnumber" => "Disc",
        "composer" => "Συνθέτης",
        "comment" => "Σχόλιο",
        o => o,
    }
    .to_string()
}

#[derive(Clone, Default)]
struct Row {
    path: PathBuf,
    rel: String,
    size: u64,
    fmt: String,
    br: u32,
    len: u32,
    sr: u32,
    ch: u8,
    bits: u8,
    cover: bool,
    /// canonical (unified) name -> value
    tags: BTreeMap<String, String>,
    /// native name (e.g. "TIT2", "TITLE") -> value
    raw: BTreeMap<String, String>,
    err: Option<String>,
}

fn item_text(v: &ItemValue) -> String {
    match v {
        ItemValue::Text(s) | ItemValue::Locator(s) => s.trim().to_string(),
        ItemValue::Binary(b) => format!("[δυαδικά δεδομένα {} bytes]", b.len()),
    }
}

fn read_row(path: &Path, root_of: &dyn Fn(&Path) -> PathBuf) -> Row {
    let mut r = Row { path: path.to_path_buf(), size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0), ..Default::default() };
    r.rel = path.strip_prefix(root_of(path)).unwrap_or(path).display().to_string();
    match tags::read_tagged(path) {
        Err(e) => r.err = Some(format!("{e:#}")),
        Ok(tf) => {
            r.fmt = format!("{:?}", tf.file_type());
            let p = tf.properties();
            r.br = p.audio_bitrate().unwrap_or(0);
            r.len = p.duration().as_secs() as u32;
            r.sr = p.sample_rate().unwrap_or(0);
            r.ch = p.channels().unwrap_or(0);
            r.bits = p.bit_depth().unwrap_or(0);
            for tag in tf.tags() {
                if !tag.pictures().is_empty() {
                    r.cover = true;
                }
                for it in tag.items() {
                    let native = it.key().map_key(tag.tag_type(), true).map(|s| s.to_string()).unwrap_or_else(|| match it.key() {
                        ItemKey::Unknown(s) => s.clone(),
                        k => format!("{k:?}"),
                    });
                    let val = item_text(it.value());
                    if val.is_empty() {
                        continue;
                    }
                    let low = native.to_lowercase();
                    let canon = ALIASES.iter().find(|(a, _)| *a == low).map(|(_, c)| c.to_string()).unwrap_or(low);
                    for (map, key) in [(&mut r.tags, canon), (&mut r.raw, native)] {
                        map.entry(key).and_modify(|e| {
                            if !e.split(" | ").any(|x| x == val) {
                                e.push_str(" | ");
                                e.push_str(&val);
                            }
                        }).or_insert_with(|| val.clone());
                    }
                }
            }
        }
    }
    r
}

enum Msg {
    Rows(Vec<Row>),
    Done,
}

pub struct TagsTab {
    rows: Vec<Row>,
    cols: Vec<String>,
    show: HashSet<String>,
    counts: HashMap<String, usize>,
    sorts: Vec<(String, bool)>,
    view: Vec<usize>,
    dirty: bool,
    filter: String,
    unify: bool,
    selected: Option<usize>,
    job: Option<(Receiver<Msg>, usize)>,
    cols_window: bool,
    last_len: usize,
    scanned_unify: bool,
}

impl Default for TagsTab {
    fn default() -> Self {
        Self {
            rows: vec![],
            cols: vec![],
            show: HashSet::new(),
            counts: HashMap::new(),
            sorts: vec![("_rel".into(), true)],
            view: vec![],
            dirty: true,
            filter: String::new(),
            unify: true,
            selected: None,
            job: None,
            cols_window: false,
            last_len: usize::MAX,
            scanned_unify: true,
        }
    }
}

impl TagsTab {
    pub fn on_refresh(&mut self, removed: &[PathBuf], changed: &[PathBuf]) {
        let stale: HashSet<&PathBuf> = removed.iter().chain(changed.iter()).collect();
        if stale.is_empty() {
            return;
        }
        let before = self.rows.len();
        self.rows.retain(|r| !stale.contains(&r.path));
        if before != self.rows.len() || !changed.is_empty() {
            self.selected = None;
            self.view.clear();
            self.dirty = true;
            self.rebuild_cols(false);
        }
    }

    fn rebuild_cols(&mut self, reset_show: bool) {
        self.counts.clear();
        for r in &self.rows {
            for k in self.tag_map(r).keys() {
                *self.counts.entry(k.clone()).or_default() += 1;
            }
        }
        let mut extra: Vec<String> = self.counts.keys().filter(|k| !PRIORITY.contains(&k.as_str())).cloned().collect();
        extra.sort_by(|a, b| self.counts[b].cmp(&self.counts[a]).then(a.cmp(b)));
        let mut cols: Vec<String> = vec!["_rel".into()];
        cols.extend(PRIORITY.iter().map(|s| s.to_string()));
        cols.extend(["_cover", "_fmt", "_br", "_len", "_sr", "_ch", "_bits", "_size"].map(String::from));
        cols.extend(extra);
        self.cols = cols;
        if reset_show || self.show.is_empty() {
            self.show = ["_rel", "title", "artist", "album", "albumartist", "genre", "bpm", "initialkey", "date", "tracknumber", "_cover", "_fmt", "_br", "_len"].iter().map(|s| s.to_string()).collect();
        }
    }

    fn tag_map<'a>(&self, r: &'a Row) -> &'a BTreeMap<String, String> {
        if self.scanned_unify {
            &r.tags
        } else {
            &r.raw
        }
    }

    fn value(&self, r: &Row, k: &str) -> String {
        match k {
            "_rel" => r.rel.clone(),
            "_fmt" => r.fmt.clone(),
            "_br" => if r.br > 0 { r.br.to_string() } else { String::new() },
            "_len" => r.len.to_string(),
            "_sr" => if r.sr > 0 { r.sr.to_string() } else { String::new() },
            "_ch" => if r.ch > 0 { r.ch.to_string() } else { String::new() },
            "_bits" => if r.bits > 0 { r.bits.to_string() } else { String::new() },
            "_size" => util::human_size(r.size),
            "_cover" => if r.cover { "🖼".into() } else { String::new() },
            _ => {
                let v = self.tag_map(r).get(k).cloned().unwrap_or_default();
                if k == "date" && v.len() >= 4 && v[..4].chars().all(|c| c.is_ascii_digit()) {
                    v[..4].to_string()
                } else {
                    v
                }
            }
        }
    }

    fn sort_key(&self, r: &Row, k: &str) -> (bool, f64, String) {
        let v = match k {
            "_size" => return (false, r.size as f64, String::new()),
            "_br" => return (r.br == 0, r.br as f64, String::new()),
            "_len" => return (false, r.len as f64, String::new()),
            "_sr" => return (r.sr == 0, r.sr as f64, String::new()),
            _ => self.value(r, k),
        };
        if v.is_empty() {
            return (true, 0.0, String::new());
        }
        match v.trim().parse::<f64>() {
            Ok(n) => (false, n, String::new()),
            Err(_) => (false, f64::NAN, v.to_lowercase()),
        }
    }

    fn rebuild_view(&mut self) {
        let q = self.filter.to_lowercase();
        let cols: Vec<String> = self.cols.iter().filter(|c| self.show.contains(*c)).cloned().collect();
        let mut view: Vec<usize> = (0..self.rows.len())
            .filter(|&i| q.is_empty() || cols.iter().any(|c| self.value(&self.rows[i], c).to_lowercase().contains(&q)))
            .collect();
        let sorts = self.sorts.clone();
        view.sort_by(|&a, &b| {
            for (k, asc) in &sorts {
                let (ea, na, sa) = self.sort_key(&self.rows[a], k);
                let (eb, nb, sb) = self.sort_key(&self.rows[b], k);
                if ea != eb {
                    return ea.cmp(&eb); // empty values always last
                }
                if ea {
                    continue;
                }
                let o = if !na.is_nan() && !nb.is_nan() {
                    na.partial_cmp(&nb).unwrap()
                } else if na.is_nan() && nb.is_nan() {
                    sa.cmp(&sb)
                } else if na.is_nan() {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                };
                if o != std::cmp::Ordering::Equal {
                    return if *asc { o } else { o.reverse() };
                }
            }
            std::cmp::Ordering::Equal
        });
        self.view = view;
        self.dirty = false;
    }

    fn scan(&mut self, cx: &mut TabCtx) {
        let paths: Vec<PathBuf> = cx.lib.tracks.iter().map(|t| t.path.clone()).collect();
        let roots = cx.settings.folders.clone();
        let (tx, rx) = channel();
        let (ctx, total) = (cx.egui.clone(), paths.len());
        self.rows.clear();
        self.view.clear();
        self.dirty = true;
        self.selected = None;
        self.scanned_unify = self.unify;
        std::thread::spawn(move || {
            let root_of = move |p: &Path| roots.iter().filter(|r| p.starts_with(r)).max_by_key(|r| r.as_os_str().len()).and_then(|r| r.parent().map(|x| x.to_path_buf())).unwrap_or_default();
            for chunk in paths.chunks(200) {
                let rows: Vec<Row> = chunk.par_iter().map(|p| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_row(p, &root_of))).unwrap_or_else(|_| Row { path: p.clone(), rel: p.display().to_string(), err: Some("εσωτερικό σφάλμα ανάγνωσης".into()), ..Default::default() })).collect();
                let _ = tx.send(Msg::Rows(rows));
                ctx.request_repaint();
            }
            let _ = tx.send(Msg::Done);
            ctx.request_repaint();
        });
        self.job = Some((rx, total));
    }

    fn export_csv(&self, cx: &mut TabCtx) {
        let Some(dest) = rfd::FileDialog::new().set_file_name("tags.csv").add_filter("CSV", &["csv"]).save_file() else { return };
        let cols: Vec<&String> = self.cols.iter().filter(|c| self.show.contains(*c)).collect();
        let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let mut s = String::from("\u{feff}");
        s.push_str(&cols.iter().map(|c| q(&label(c))).collect::<Vec<_>>().join(";"));
        s.push_str("\r\n");
        for &i in &self.view {
            s.push_str(&cols.iter().map(|c| q(&self.value(&self.rows[i], c))).collect::<Vec<_>>().join(";"));
            s.push_str("\r\n");
        }
        match std::fs::write(&dest, s) {
            Ok(()) => cx.toast(format!("Αποθηκεύτηκε: {} ({} γραμμές)", dest.display(), self.view.len())),
            Err(e) => cx.toast(format!("Αποτυχία αποθήκευσης: {e}")),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        // incoming rows
        let mut done = false;
        if let Some((rx, _)) = &self.job {
            while let Ok(m) = rx.try_recv() {
                match m {
                    Msg::Rows(mut r) => {
                        self.rows.append(&mut r);
                        self.dirty = true;
                    }
                    Msg::Done => done = true,
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if done {
            self.job = None;
            self.rows.sort_by(|a, b| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()));
            self.rebuild_cols(true);
            let bad = self.rows.iter().filter(|r| r.err.is_some()).count();
            cx.toast(format!("Διαβάστηκαν tags από {} αρχεία ({} πεδία){}", self.rows.len(), self.counts.len(), if bad > 0 { format!(" · {bad} με σφάλμα ανάγνωσης") } else { String::new() }));
        }
        if self.last_len != cx.lib.len() {
            self.last_len = cx.lib.len();
            if self.job.is_none() && cx.lib.len() > 0 {
                self.scan(cx);
            }
        }
        if self.dirty && self.job.is_none() {
            self.rebuild_view();
        }

        crate::ui::widgets::settings_card(ui, "tags", |ui| {
            section(ui, "🔎", "Προβολή όλων των tags (μόνο ανάγνωση — δεν αλλάζει κανένα αρχείο)", theme::CYAN);
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(self.job.is_none() && cx.lib.len() > 0, theme::primary_btn("↻ Ανάγνωση tags")).clicked() {
                    self.scan(cx);
                }
                if ui.checkbox(&mut self.unify, "ενοποίηση ονομάτων (TIT2 / TITLE / ©nam → title)").on_hover_text("Αλλάζει με την επόμενη ανάγνωση").changed() && self.job.is_none() && cx.lib.len() > 0 {
                    self.scan(cx);
                }
                let resp = ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 φίλτρο σε όλες τις ορατές στήλες…").desired_width(260.0));
                if resp.changed() {
                    self.dirty = true;
                }
                if ui.button("🗂 Στήλες…").clicked() {
                    self.cols_window = !self.cols_window;
                }
                if ui.add_enabled(!self.view.is_empty(), egui::Button::new("⬇ Εξαγωγή CSV")).clicked() {
                    self.export_csv(cx);
                }
            });
            if let Some((_, total)) = &self.job {
                progress(ui, self.rows.len(), *total, "Ανάγνωση tags");
            } else {
                theme::muted(ui, &format!("{}/{} αρχεία · {}/{} στήλες · κλικ σε επικεφαλίδα = ταξινόμηση, Shift+κλικ = δευτερεύουσα ταξινόμηση · κλικ σε γραμμή = λεπτομέρειες", self.view.len(), self.rows.len(), self.show.len(), self.cols.len()));
            }
        });
        ui.add_space(4.0);

        // columns chooser
        if self.cols_window {
            let mut open = true;
            let mut changed = false;
            egui::Window::new("Στήλες (πλήθος αρχείων που έχουν το πεδίο)").open(&mut open).default_width(520.0).show(cx.egui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Όλες").clicked() {
                        self.show = self.cols.iter().cloned().collect();
                        changed = true;
                    }
                    if ui.button("Βασικές").clicked() {
                        self.rebuild_cols(true);
                        changed = true;
                    }
                });
                egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for c in self.cols.clone() {
                            let n = self.counts.get(&c).map(|n| format!("  ({n})")).unwrap_or_default();
                            let mut on = self.show.contains(&c);
                            if ui.checkbox(&mut on, format!("{}{}", label(&c), n)).changed() {
                                if on {
                                    self.show.insert(c.clone());
                                } else {
                                    self.show.remove(&c);
                                }
                                changed = true;
                            }
                        }
                    });
                });
            });
            self.cols_window = open;
            if changed {
                self.dirty = true;
            }
        }

        // detail panel
        if let Some(i) = self.selected.filter(|&i| i < self.rows.len()) {
            let r = &self.rows[i];
            egui::SidePanel::right("tag_detail").resizable(true).default_width(340.0).show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).strong().color(theme::CYAN));
                });
                ui.label(RichText::new(format!("{} · {} kbps · {}s · {} Hz · {} ch · {}", r.fmt, r.br, r.len, r.sr, r.ch, util::human_size(r.size))).color(theme::TEXT_SOFT));
                if let Some(e) = &r.err {
                    ui.label(RichText::new(format!("✘ {e}")).color(theme::DANGER));
                }
                if r.cover {
                    ui.label("🖼 έχει εξώφυλλο");
                }
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    egui::Grid::new("tagkv").num_columns(2).striped(true).show(ui, |ui| {
                        for (k, v) in &r.raw {
                            ui.label(RichText::new(k).color(theme::MUTED));
                            ui.add(egui::Label::new(v).wrap());
                            ui.end_row();
                        }
                    });
                });
            });
        }

        let cols: Vec<String> = self.cols.iter().filter(|c| self.show.contains(*c)).cloned().collect();
        if cols.is_empty() {
            return;
        }
        let shift = ui.input(|i| i.modifiers.shift);
        let mut sort_click: Option<String> = None;
        let mut sel_click: Option<usize> = None;
        egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
            let h = (ui.available_height() - 6.0).max(160.0);
            let mut tb = TableBuilder::new(ui).striped(true).resizable(true).sense(egui::Sense::click()).max_scroll_height(h);
            for c in &cols {
                tb = tb.column(match c.as_str() {
                    "_rel" => Column::initial(300.0).at_least(120.0).clip(true),
                    "_cover" | "_ch" | "_bits" => Column::initial(86.0).at_least(44.0).clip(true),
                    "_br" | "_len" | "_sr" | "_fmt" | "bpm" | "tracknumber" | "discnumber" | "date" => Column::initial(86.0).at_least(60.0).clip(true),
                    _ => Column::initial(190.0).at_least(70.0).clip(true),
                });
            }
            tb.header(30.0, |mut h| {
                for c in &cols {
                    h.col(|ui| {
                        let pos = self.sorts.iter().position(|(k, _)| k == c);
                        let arrow = pos.map(|p| format!(" {}{}", if self.sorts[p].1 { "▲" } else { "▼" }, if self.sorts.len() > 1 { (p + 1).to_string() } else { String::new() })).unwrap_or_default();
                        let r = ui.add(egui::Label::new(RichText::new(format!("{}{}", label(c), arrow)).strong().color(if pos.is_some() { theme::CYAN } else { theme::TEXT })).sense(egui::Sense::click()));
                        if r.clicked() {
                            sort_click = Some(c.clone());
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(30.0, self.view.len(), |mut row| {
                    let Some(&i) = self.view.get(row.index()) else { return };
                    let Some(r) = self.rows.get(i) else { return };
                    row.set_selected(self.selected == Some(i));
                    for c in &cols {
                        row.col(|ui| {
                            let v = self.value(r, c);
                            if r.err.is_some() && c == "_rel" {
                                ui.label(RichText::new(format!("⚠ {v}")).color(theme::DANGER)).on_hover_text(r.err.clone().unwrap_or_default());
                            } else if v.is_empty() {
                                ui.label(RichText::new("—").color(theme::DIM));
                            } else {
                                ui.label(&v).on_hover_text(&v);
                            }
                        });
                    }
                    if row.response().clicked() {
                        sel_click = Some(i);
                    }
                
                    crate::ui::widgets::file_menu(&row.response(), &r.path, &[], cx.actions);
});
            });
        });
        if let Some(c) = sort_click {
            match self.sorts.iter().position(|(k, _)| *k == c) {
                Some(p) if shift => self.sorts[p].1 = !self.sorts[p].1,
                Some(p) if p == 0 => self.sorts[0].1 = !self.sorts[0].1,
                _ if shift => self.sorts.push((c, true)),
                _ => self.sorts = vec![(c, true)],
            }
            self.dirty = true;
        }
        if let Some(i) = sel_click {
            self.selected = Some(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::config::WriteOptions;
    use lofty::tag::{Accessor, Tag, TagExt, TagType};

    #[test]
    fn reads_all_tags_and_unifies_names() {
        let d = std::env::temp_dir().join(format!("tideup-tv-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("t.mp3");
        // minimal valid-ish MP3: silence frames are not needed for tag reading, but lofty wants an audio frame
        let frame: Vec<u8> = [vec![0xFF, 0xFB, 0x90, 0x00], vec![0u8; 413]].concat();
        let mut data = vec![];
        for _ in 0..8 {
            data.extend_from_slice(&frame);
        }
        std::fs::write(&p, data).unwrap();
        let mut t = Tag::new(TagType::Id3v2);
        t.set_title("Song".into());
        t.set_artist("Band".into());
        t.insert_text(ItemKey::InitialKey, "8A".into());
        t.save_to_path(&p, WriteOptions::default()).unwrap();
        let k = ItemKey::Unknown("MYFIELD".into());
        crate::tags::safe_edit(&p, &crate::tags::EditSpec::keys(&[k.clone()]), |tf| {
            crate::tags::set_text(tf, k.clone(), "xyz");
            Ok(())
        })
        .unwrap();
        let r = read_row(&p, &|_| d.clone());
        assert!(r.err.is_none(), "{:?}", r.err);
        assert_eq!(r.tags.get("title").map(String::as_str), Some("Song"));
        assert_eq!(r.tags.get("artist").map(String::as_str), Some("Band"));
        assert_eq!(r.tags.get("initialkey").map(String::as_str), Some("8A"));
        assert!(r.raw.contains_key("TIT2"));
        assert!(r.tags.keys().any(|k| k.contains("myfield")), "{:?} RAW {:?}", r.tags, r.raw);
        let _ = std::fs::remove_dir_all(&d);
    }
}

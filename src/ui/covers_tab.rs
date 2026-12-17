use super::widgets::{card, progress};
use super::TabCtx;
use crate::covers::{self, Candidate, Keys, Sources};
use crate::journal::{self, Op};
use crate::theme;
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

/// Search text from tags: "11.Bonanza ska." -> "Bonanza ska", "Carlos Malcolm." -> "Carlos Malcolm"
fn search_clean(s: &str) -> String {
    let t = crate::textfix::strip_leading_numbering(s.trim());
    t.trim().trim_matches(|c: char| c == '.' || c == '-' || c == '_' || c.is_whitespace()).to_string()
}

#[derive(Clone)]
struct Group {
    dir: PathBuf,
    artist: String,
    album: String,
    title: String,
    /// current file name (what the file is called now, as opposed to the tag text above)
    file: String,
    paths: Vec<PathBuf>,
    with_cover: usize,
    checked: bool,
}

enum AutoMsg {
    One(usize, String, bool, Vec<PathBuf>),
    Done,
}

struct AutoJob {
    rx: Receiver<AutoMsg>,
    done: usize,
    total: usize,
    ops: Vec<Op>,
    changed: Vec<PathBuf>,
}

enum PMsg {
    Cands(Vec<Candidate>, Vec<String>),
    Thumb(usize, [usize; 2], Vec<u8>),
    Full(Result<Vec<u8>, String>, String),
    Applied(Vec<PathBuf>, Vec<String>),
}

struct Picker {
    group: usize,
    artist: String,
    album: String,
    /// the song's album, searched as well (second chance)
    alt_album: String,
    cands: Vec<Candidate>,
    thumbs: HashMap<usize, egui::TextureHandle>,
    tx: Sender<PMsg>,
    rx: Receiver<PMsg>,
    searching: bool,
    loading: bool,
    errs: Vec<String>,
    chosen: Option<(Vec<u8>, egui::TextureHandle, String)>,
    url: String,
    replace: bool,
    status: String,
    applying: bool,
}

#[derive(Default)]
pub struct CoversTab {
    sort: crate::ui::widgets::Sort,
    groups: Vec<Group>,
    status: HashMap<usize, (String, bool)>,
    lib_len: usize,
    dirty: bool,
    only_missing: bool,
    filter: String,
    job: Option<AutoJob>,
    picker: Option<Picker>,
    started: bool,
    summary: String,
}

fn keys(cx: &TabCtx) -> Keys {
    Keys { discogs: cx.settings.discogs_token.clone(), lastfm: cx.settings.lastfm_key.clone() }
}

fn most_common(v: impl Iterator<Item = String>) -> String {
    let mut m: HashMap<String, usize> = HashMap::new();
    for s in v.filter(|s| !s.trim().is_empty()) {
        *m.entry(s).or_default() += 1;
    }
    m.into_iter().max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0))).map(|x| x.0).unwrap_or_default()
}

impl CoversTab {
    pub fn on_refresh(&mut self, _r: &[PathBuf], _c: &[PathBuf]) {
        self.dirty = true;
    }

    /// Covers belong to songs: one row per file (albums are only a search hint).
    fn rebuild(&mut self, cx: &TabCtx) {
        let mut gs: Vec<Group> = cx
            .lib
            .tracks
            .iter()
            .filter(|t| t.readable())
            .map(|t| Group {
                dir: t.dir().to_path_buf(),
                artist: if t.artist.trim().is_empty() { t.albumartist.clone() } else { t.artist.clone() },
                album: t.album.clone(),
                title: if t.title.trim().is_empty() { t.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() } else { t.title.clone() },
                file: t.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                paths: vec![t.path.clone()],
                with_cover: t.has_cover as usize,
                checked: true,
            })
            .collect();
        gs.sort_by(|a, b| a.dir.cmp(&b.dir).then(a.title.to_lowercase().cmp(&b.title.to_lowercase())));
        self.groups = gs;
        self.status.clear();
        self.dirty = false;
        self.lib_len = cx.lib.len();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        if !self.started {
            self.started = true;
            self.only_missing = true;
            self.dirty = true;
        }
        if self.dirty || self.lib_len != cx.lib.len() {
            self.rebuild(cx);
        }
        self.poll_auto(cx);
        self.options_ui(ui, cx);
        ui.add_space(6.0);
        let missing = self.groups.iter().filter(|g| g.with_cover < g.paths.len()).count();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} τραγούδια · {} χωρίς εξώφυλλο", self.groups.len(), missing));
            ui.checkbox(&mut self.only_missing, "μόνο όσα λείπουν");
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 φίλτρο…").desired_width(180.0));
            if ui.button("Όλα").clicked() {
                self.groups.iter_mut().for_each(|g| g.checked = true);
            }
            if ui.button("Κανένα").clicked() {
                self.groups.iter_mut().for_each(|g| g.checked = false);
            }
            let n = self.groups.iter().filter(|g| g.checked && (g.with_cover < g.paths.len() || cx.settings.covers.replace)).count();
            if ui.add_enabled(self.job.is_none() && n > 0, theme::go_btn(format!("▶ Αυτόματη προσθήκη ({n})"))).clicked() {
                self.start_auto(cx);
            }
        });
        if let Some(j) = &self.job {
            progress(ui, j.done, j.total, "Αναζήτηση & ενσωμάτωση");
        } else if !self.summary.is_empty() {
            theme::muted(ui, &self.summary.clone());
        }
        theme::muted(ui, "Σειρά: εικόνα στον φάκελο → Deezer → iTunes → Discogs → MusicBrainz/CAA (→ Last.fm). Αν δεν βρεθεί, πάτα «🔎 Χειροκίνητα» για να διαλέξεις με drag & drop.");
        ui.add_space(4.0);

        let f = self.filter.to_lowercase();
        let rep = cx.settings.covers.replace;
        let mut view: Vec<usize> = (0..self.groups.len())
            .filter(|&i| {
                let g = &self.groups[i];
                (!self.only_missing || g.with_cover < g.paths.len() || rep) && (f.is_empty() || format!("{} {} {}", g.artist, g.album, g.dir.display()).to_lowercase().contains(&f))
            })
            .collect();
        self.sort.apply(&mut view, |i, c| {
            let g = &self.groups[i];
            match c {
                1 => crate::ui::widgets::Key::s(&g.artist),
                2 => crate::ui::widgets::Key::s(&g.title),
                3 => crate::ui::widgets::Key::s(&g.dir.display().to_string()),
                4 => crate::ui::widgets::Key::n(Some(g.with_cover as f64 / g.paths.len().max(1) as f64)),
                5 => crate::ui::widgets::Key::s(self.status.get(&i).map(|x| x.0.as_str()).unwrap_or("")),
                _ => crate::ui::widgets::Key::N(0.0),
            }
        });
        let mut open: Option<usize> = None;
        let h = ui.available_height().max(180.0);
        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .max_scroll_height(h)
            .column(Column::exact(28.0))
            .column(Column::initial(180.0).at_least(44.0).clip(true))
            .column(Column::initial(200.0).at_least(44.0).clip(true))
            .column(Column::remainder().at_least(160.0).clip(true))
            .column(Column::initial(80.0).at_least(44.0).clip(true))
            .column(Column::initial(220.0).at_least(44.0).clip(true))
            .column(Column::initial(110.0).at_least(44.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["", "Καλλιτέχνης", "Τραγούδι", "Φάκελος", "Εξώφυλλο", "Κατάσταση", ""].into_iter().enumerate() {
 h.col(|ui| {
 self.sort.header(ui, ci, t);
 });
 }
            })
            .body(|body| {
                body.rows(30.0, view.len(), |mut row| {
                    let i = view[row.index()];
                    let g = &mut self.groups[i];
                    row.col(|ui| {
                        ui.checkbox(&mut g.checked, "");
                    });
                    row.col(|ui| {
                        ui.label(&g.artist);
                    });
                    row.col(|ui| {
                        ui.label(g.title.as_str()).on_hover_text(format!("Όνομα αρχείου: {}\n(η λίστα δείχνει τα tags· αν διαφέρουν από το όνομα αρχείου, διόρθωσέ τα από «Επεξεργασία tags → από όνομα αρχείου» ή τσέκαρε «γράψε και τα καθαρισμένα…» στη Μετονομασία)", g.file));
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(g.dir.display().to_string()).color(theme::MUTED));
                    });
                    row.col(|ui| {
                        let c = if g.with_cover == g.paths.len() { theme::OK } else if g.with_cover == 0 { theme::DANGER } else { theme::WARN };
                        ui.label(RichText::new(if g.with_cover > 0 { "✔" } else { "✘" }).color(c));
                    });
                    row.col(|ui| {
                        if let Some((s, ok)) = self.status.get(&i) {
                            ui.label(RichText::new(s).color(if *ok { theme::OK } else { theme::WARN }));
                        }
                    });
                    row.col(|ui| {
                        if ui.small_button("🔎 Χειροκίνητα").clicked() {
                            open = Some(i);
                        }
                    });
                });
            });
        if let Some(i) = open {
            self.open_picker(i);
        }
        self.picker_ui(cx);
    }

    fn options_ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        crate::ui::widgets::settings_card(ui, "covers", |ui| {
            let o = &mut cx.settings.covers;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Πηγές:").strong());
                ui.checkbox(&mut o.folder, "εικόνα φακέλου");
                ui.checkbox(&mut o.deezer, "Deezer");
                ui.checkbox(&mut o.itunes, "iTunes");
                ui.checkbox(&mut o.discogs, "Discogs");
                ui.checkbox(&mut o.musicbrainz, "MusicBrainz / Cover Art Archive");
                ui.checkbox(&mut o.lastfm, "Last.fm (χρειάζεται κλειδί στις Ρυθμίσεις)");
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.track_fallback, "ψάξε πρώτα με τον τίτλο του τραγουδιού (μετά με το άλμπουμ)");
                ui.checkbox(&mut o.replace, "αντικατάσταση υπάρχοντος εξώφυλλου");
                ui.label("μέγ. διάσταση:");
                ui.add(egui::DragValue::new(&mut o.max_px).range(0..=4000).suffix(" px"));
                ui.label("ελάχ.:");
                ui.add(egui::DragValue::new(&mut o.min_px).range(0..=2000).suffix(" px"));
                ui.label("ομοιότητα ≥");
                ui.add(egui::Slider::new(&mut o.threshold, 0.5..=1.0));
            });
        });
    }

    fn start_auto(&mut self, cx: &mut TabCtx) {
        let o = cx.settings.covers.clone();
        let k = keys(cx);
        let keep_bak = cx.settings.keep_bak;
        let todo: Vec<(usize, Group)> = self.groups.iter().cloned().enumerate().filter(|(_, g)| g.checked && (g.with_cover < g.paths.len() || o.replace)).collect();
        // need to know which paths lack a cover
        let have: std::collections::HashSet<PathBuf> = cx.lib.tracks.iter().filter(|t| t.has_cover).map(|t| t.path.clone()).collect();
        let (tx, rx) = channel();
        let ctx = cx.egui.clone();
        let total = todo.len();
        self.status.clear();
        self.summary.clear();
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(3).build().unwrap();
            pool.install(|| {
                todo.par_iter().for_each_with(tx.clone(), |tx, (i, g)| {
                    crate::jobs::wait();
                    let targets: Vec<PathBuf> = g.paths.iter().filter(|p| o.replace || !have.contains(*p)).cloned().collect();
                    let r = (|| -> anyhow::Result<(String, Vec<PathBuf>)> {
                        let mut label = String::new();
                        let mut data: Option<Vec<u8>> = None;
                        if o.folder {
                            if let Some(img) = covers::folder_image(&g.dir) {
                                if let Ok(b) = std::fs::read(&img) {
                                    if covers::normalize_image(&b, o.max_px, o.jpeg_quality).is_ok() {
                                        label = "φάκελος".into();
                                        data = Some(b);
                                    }
                                }
                            }
                        }
                        if data.is_none() {
                            match covers::find_best(&search_clean(&g.artist), &search_clean(&g.album), &search_clean(&g.title), &o, &k)? {
                                Some((b, src)) => {
                                    label = src;
                                    data = Some(b);
                                }
                                None => anyhow::bail!("δεν βρέθηκε"),
                            }
                        }
                        let img = covers::normalize_image(&data.unwrap(), o.max_px, o.jpeg_quality)?;
                        let mut done = vec![];
                        let mut errs = vec![];
                        for p in &targets {
                            match covers::embed(p, &img, keep_bak) {
                                Ok(()) => done.push(p.clone()),
                                Err(e) => errs.push(format!("{e:#}")),
                            }
                        }
                        if done.is_empty() && !errs.is_empty() {
                            anyhow::bail!("{}", errs[0]);
                        }
                        Ok((format!("✔ {} ({} αρχεία){}", label, done.len(), if errs.is_empty() { String::new() } else { format!(" · {} σφάλματα", errs.len()) }), done))
                    })();
                    let _ = match r {
                        Ok((s, done)) => tx.send(AutoMsg::One(*i, s, true, done)),
                        Err(e) => tx.send(AutoMsg::One(*i, format!("✘ {e:#}"), false, vec![])),
                    };
                    ctx.request_repaint();
                });
            });
            let _ = tx.send(AutoMsg::Done);
            ctx.request_repaint();
        });
        self.job = Some(AutoJob { rx, done: 0, total, ops: vec![], changed: vec![] });
    }

    fn poll_auto(&mut self, cx: &mut TabCtx) {
        let mut finished = false;
        if let Some(j) = &mut self.job {
            while let Ok(m) = j.rx.try_recv() {
                match m {
                    AutoMsg::One(i, s, ok, done) => {
                        j.done += 1;
                        for p in &done {
                            j.ops.push(Op::Note { text: format!("εξώφυλλο προστέθηκε: {}", p.display()) });
                        }
                        j.changed.extend(done);
                        self.status.insert(i, (s, ok));
                    }
                    AutoMsg::Done => finished = true,
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if finished {
            let j = self.job.take().unwrap();
            let ok = self.status.values().filter(|s| s.1).count();
            let miss = self.status.values().filter(|s| !s.1).count();
            self.summary = format!("Ολοκληρώθηκε: {ok} άλμπουμ ΟΚ · {miss} δεν βρέθηκαν/σφάλματα — χρησιμοποίησε «🔎 Χειροκίνητα» στα κόκκινα.");
            journal::record("Προσθήκη εξωφύλλων", j.ops);
            cx.toast(self.summary.clone());
            cx.refresh(vec![], j.changed);
            // keep statuses (groups are rebuilt on refresh, so remember them by index of the old list)
            self.lib_len = usize::MAX;
            let st = std::mem::take(&mut self.status);
            self.dirty = true;
            self.status = st;
        }
    }

    fn open_picker(&mut self, gi: usize) {
        let g = &self.groups[gi];
        let (tx, rx) = channel();
        let artist = if covers::is_various(&g.artist) { String::new() } else { search_clean(&g.artist) };
        let album = search_clean(&g.title);
        let alt_album = search_clean(&g.album);
        self.picker = Some(Picker { group: gi, artist, album, alt_album, cands: vec![], thumbs: HashMap::new(), tx, rx, searching: false, loading: false, errs: vec![], chosen: None, url: String::new(), replace: false, status: String::new(), applying: false });
        let p = self.picker.as_mut().unwrap();
        p.searching = false;
    }

    fn picker_ui(&mut self, cx: &mut TabCtx) {
        let Some(p) = &mut self.picker else { return };
        let ctx = cx.egui.clone();
        let k = keys(cx);
        let srcs = Sources::from(&cx.settings.covers);
        let o = cx.settings.covers.clone();
        let keep_bak = cx.settings.keep_bak;
        let g = self.groups.get(p.group).cloned();
        let Some(g) = g else {
            self.picker = None;
            return;
        };
        // incoming messages
        let mut applied: Option<(Vec<PathBuf>, Vec<String>)> = None;
        while let Ok(m) = p.rx.try_recv() {
            match m {
                PMsg::Cands(c, e) => {
                    p.searching = false;
                    p.errs = e;
                    p.cands = c;
                    p.thumbs.clear();
                    // thumbnails sequentially in a worker
                    let urls: Vec<(usize, String)> = p.cands.iter().enumerate().map(|(i, c)| (i, if c.thumb_url.is_empty() { c.full_url.clone() } else { c.thumb_url.clone() })).collect();
                    let (tx, kk, cc) = (p.tx.clone(), Keys { discogs: k.discogs.clone(), lastfm: k.lastfm.clone() }, ctx.clone());
                    std::thread::spawn(move || {
                        urls.par_iter().for_each(|(i, u)| {
                            if let Ok(b) = covers::download(u, &kk) {
                                if let Ok(img) = image::load_from_memory(&b) {
                                    let t = img.thumbnail(220, 220).to_rgba8();
                                    let _ = tx.send(PMsg::Thumb(*i, [t.width() as usize, t.height() as usize], t.into_raw()));
                                    cc.request_repaint();
                                }
                            }
                        });
                    });
                }
                PMsg::Thumb(i, sz, rgba) => {
                    let tex = ctx.load_texture(format!("thumb{i}"), egui::ColorImage::from_rgba_unmultiplied(sz, &rgba), Default::default());
                    p.thumbs.insert(i, tex);
                }
                PMsg::Full(r, label) => {
                    p.loading = false;
                    match r {
                        Ok(b) => match image::load_from_memory(&b) {
                            Ok(img) => {
                                let t = img.thumbnail(320, 320).to_rgba8();
                                let tex = ctx.load_texture("chosen", egui::ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw()), Default::default());
                                p.status = format!("{label} · {}×{}", img.width(), img.height());
                                p.chosen = Some((b, tex, label));
                            }
                            Err(e) => p.status = format!("Μη έγκυρη εικόνα: {e}"),
                        },
                        Err(e) => p.status = format!("Αποτυχία λήψης: {e}"),
                    }
                }
                PMsg::Applied(done, errs) => {
                    p.applying = false;
                    applied = Some((done, errs));
                }
            }
        }
        // dropped OS files
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for f in dropped {
            let bytes = if let Some(b) = &f.bytes { Some(b.to_vec()) } else { f.path.as_ref().and_then(|p| std::fs::read(p).ok()) };
            if let Some(b) = bytes {
                let _ = p.tx.send(PMsg::Full(Ok(b), f.path.as_ref().map(|p| format!("αρχείο: {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())).unwrap_or_else(|| "αρχείο".into())));
            }
        }

        let mut close = false;
        let mut do_search = false;
        let mut pick_full: Option<usize> = None;
        let mut apply_now = false;
        let mut url_go = false;
        let sr = ctx.screen_rect();
        let max_h = (sr.height() - 90.0).max(260.0);
        let max_w = (sr.width() - 30.0).max(420.0);
        let mut open = true;
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        egui::Window::new("Επιλογή εξώφυλλου").open(&mut open).default_size([860.0f32.min(max_w), 620.0f32.min(max_h)]).max_size([max_w, max_h]).constrain(true).resizable(true).collapsible(false).default_pos([10.0, 10.0]).show(&ctx, |ui| {
            // never let the content make the window wider than the screen
            ui.set_max_width((max_w - 24.0).max(300.0));
            ui.horizontal(|ui| {
                if ui.add(theme::danger_btn("✕ Κλείσιμο (Esc)")).clicked() {
                    close = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Καλλιτέχνης:");
                ui.add(egui::TextEdit::singleline(&mut p.artist).desired_width(180.0));
                ui.label("Τραγούδι / άλμπουμ:");
                let r = ui.add(egui::TextEdit::singleline(&mut p.album).desired_width(240.0));
                if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.add_enabled(!p.searching, theme::primary_btn("🔍 Αναζήτηση")).clicked() {
                    do_search = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("ή επικόλληση URL εικόνας:");
                ui.add(egui::TextEdit::singleline(&mut p.url).desired_width(360.0));
                if ui.button("Λήψη").clicked() && !p.url.trim().is_empty() {
                    url_go = true;
                }
                if ui.button("📋 Από clipboard").on_hover_text("Επικολλά εικόνα που αντέγραψες από τον browser (δεξί κλικ → Αντιγραφή εικόνας) ή διεύθυνση εικόνας").clicked() {
                    match clipboard_image() {
                        Some(Ok(b)) => {
                            let _ = p.tx.send(PMsg::Full(Ok(b), "clipboard".into()));
                        }
                        Some(Err(u)) => {
                            p.url = u;
                            url_go = true;
                        }
                        None => p.errs.push("Το clipboard δεν έχει εικόνα ή διεύθυνση εικόνας.".into()),
                    }
                }
                if ui.button("📂 Αρχείο…").clicked() {
                    let dlg = rfd::FileDialog::new()
                        .add_filter("Εικόνες", &["jpg", "jpeg", "jpe", "jfif", "png", "webp", "gif", "bmp", "tif", "tiff", "ico"])
                        .add_filter("Όλα τα αρχεία", &["*"]);
                    if let Some(f) = dlg.pick_file() {
                        match std::fs::read(&f) {
                            Ok(b) => {
                                let _ = p.tx.send(PMsg::Full(Ok(b), "αρχείο".into()));
                            }
                            Err(e) => p.errs.push(format!("{}: δεν διαβάζεται ({e})", f.display())),
                        }
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("🌐 Αναζήτηση στο internet:");
                let q = format!("{} {} album cover", p.artist.trim(), p.album.trim());
                let qe = crate::covers::enc(q.trim());
                for (name, url) in [
                    ("Google Εικόνες", format!("https://www.google.com/search?tbm=isch&q={qe}")),
                    ("Bing", format!("https://www.bing.com/images/search?q={qe}")),
                    ("DuckDuckGo", format!("https://duckduckgo.com/?iax=images&ia=images&q={qe}")),
                ] {
                    if ui.button(name).clicked() {
                        if let Err(e) = crate::util::open_url(&url) {
                            p.errs.push(format!("Δεν άνοιξε ο browser: {e}"));
                        }
                    }
                }
                theme::muted(ui, "→ δεξί κλικ στην εικόνα → «Αντιγραφή εικόνας» → «📋 Από clipboard» (ή «Αντιγραφή διεύθυνσης εικόνας» → επικόλληση στο URL)");
            });
            if p.searching {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Αναζήτηση σε όλες τις πηγές…");
                });
            }
            for e in &p.errs {
                ui.label(RichText::new(e).small().color(theme::WARN));
            }
            ui.separator();
            // top: the drop zone and the apply button — always visible, never pushed off screen
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Σύρε εδώ ένα εξώφυλλο (ή άφησε αρχείο από τον υπολογιστή)").strong());
                    let (resp, dropped) = ui.dnd_drop_zone::<usize, _>(egui::Frame::none().fill(theme::PANEL_DARK).stroke(egui::Stroke::new(1.5, theme::ACCENT)).inner_margin(egui::Margin::same(8.0)).rounding(8.0), |ui| {
                        ui.set_min_size(egui::vec2(220.0, 190.0));
                        match &p.chosen {
                            Some((_, t, _)) => {
                                ui.add(egui::Image::new(t).max_size(egui::vec2(220.0, 190.0)));
                            }
                            None => {
                                ui.centered_and_justified(|ui| {
                                    ui.label(RichText::new("⤓ drag & drop").color(theme::MUTED));
                                });
                            }
                        }
                    });
                    let _ = resp;
                    if let Some(i) = dropped {
                        pick_full = Some(*i);
                    }
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    if p.loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Λήψη εικόνας…");
                        });
                    }
                    if !p.status.is_empty() {
                        theme::muted(ui, &p.status.clone());
                    }
                    ui.add_space(6.0);
                    let n_all = g.paths.len();
                    ui.checkbox(&mut p.replace, "αντικατάσταση και στα αρχεία που έχουν ήδη εξώφυλλο");
                    let n = if p.replace { n_all } else { n_all - g.with_cover.min(n_all) };
                    if ui.add_enabled(p.chosen.is_some() && !p.applying && n > 0, theme::go_btn(format!("✔ Προσθήκη στα {n} αρχεία"))).clicked() {
                        apply_now = true;
                    }
                    if p.applying {
                        ui.spinner();
                    }
                });
            });
            ui.separator();
            ui.label(RichText::new(format!("Αποτελέσματα ({}) — κλικ ή σύρσιμο στο πλαίσιο επάνω", p.cands.len())).small().color(theme::MUTED));
            // candidates: fixed number of columns computed from the window width, scrolling vertically
            let cell = 128.0;
            let cols = (((ui.available_width() - 16.0) / (cell + 14.0)).floor() as usize).max(1);
            egui::ScrollArea::vertical().id_salt("cands").auto_shrink([false, false]).max_height((max_h - 380.0).clamp(120.0, 520.0)).show(ui, |ui| {
                for (row, chunk) in p.cands.chunks(cols).enumerate() {
                    ui.horizontal_top(|ui| {
                        for (k, c) in chunk.iter().enumerate() {
                            let i = row * cols + k;
                            let id = egui::Id::new(("cand", i));
                            let r = ui.dnd_drag_source(id, i, |ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(cell);
                                    match p.thumbs.get(&i) {
                                        Some(t) => {
                                            ui.add(egui::Image::new(t).max_size(egui::vec2(cell, cell)));
                                        }
                                        None => {
                                            ui.allocate_space(egui::vec2(cell, cell));
                                        }
                                    }
                                    ui.label(RichText::new(&c.source).small().color(theme::ACCENT));
                                    ui.add(egui::Label::new(RichText::new(format!("{} — {}", c.artist, c.title)).small()).truncate());
                                });
                            });
                            if r.response.clicked() {
                                pick_full = Some(i);
                            }
                        }
                    });
                    ui.add_space(6.0);
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                theme::muted(ui, "Κλικ σε εικόνα την επιλέγει επίσης. Η εικόνα ελέγχεται και μειώνεται αν είναι πολύ μεγάλη.");
                if ui.button("Κλείσιμο").clicked() {
                    close = true;
                }
            });
        });

        if !open {
            close = true;
        }
        // clicks on thumbnails: separate pass using remembered rects is overkill; use a simple list of buttons
        egui::Window::new("Αποτελέσματα (κλικ για επιλογή)").constrain(true).default_pos([40.0, (ctx.screen_rect().height() - 190.0).max(10.0)]).default_size([540.0, 140.0]).collapsible(true).show(&ctx, |ui| {
            egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                for (i, c) in p.cands.iter().enumerate() {
                    if ui.selectable_label(false, format!("{}  ·  {} — {}", c.source, c.artist, c.title)).clicked() {
                        pick_full = Some(i);
                    }
                }
            });
        });

        if do_search {
            p.searching = true;
            p.cands.clear();
            let (tx, c2, a, b) = (p.tx.clone(), ctx.clone(), p.artist.clone(), p.album.clone());
            let kk = Keys { discogs: k.discogs.clone(), lastfm: k.lastfm.clone() };
            let s2 = srcs.clone();
            let alt = p.alt_album.clone();
            let o2 = o.clone();
            std::thread::spawn(move || {
                let mut c: Vec<Candidate> = vec![];
                let mut e: Vec<String> = vec![];
                // the song first ...
                if o2.deezer && !a.is_empty() {
                    match covers::search_deezer_track(&a, &b, 6) {
                        Ok(v) => c.extend(v),
                        Err(x) => e.push(format!("Deezer: {x}")),
                    }
                }
                if o2.itunes && !a.is_empty() {
                    match covers::search_itunes_track(&a, &b, 6) {
                        Ok(v) => c.extend(v),
                        Err(x) => e.push(format!("iTunes: {x}")),
                    }
                }
                // ... then its album, and the text as an album title (singles, EPs)
                let (ca, ea) = covers::search_all(&a, &b, &s2, &kk, 6);
                c.extend(ca);
                e.extend(ea);
                if !alt.trim().is_empty() && alt.trim().to_lowercase() != b.trim().to_lowercase() {
                    let (cb, eb) = covers::search_all(&a, &alt, &s2, &kk, 4);
                    c.extend(cb);
                    e.extend(eb);
                }
                let mut seen = std::collections::HashSet::new();
                c.retain(|x| seen.insert(x.full_url.clone()));
                let _ = tx.send(PMsg::Cands(c, e));
                c2.request_repaint();
            });
        }
        let fetch = |url: String, label: String, p: &mut Picker, kk: Keys| {
            p.loading = true;
            let (tx, c2) = (p.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let r = covers::download(&url, &kk).map_err(|e| format!("{e:#}"));
                let _ = tx.send(PMsg::Full(r, label));
                c2.request_repaint();
            });
        };
        if let Some(i) = pick_full {
            if let Some(c) = p.cands.get(i).cloned() {
                fetch(c.full_url.clone(), format!("{} — {}", c.source, c.title), p, Keys { discogs: k.discogs.clone(), lastfm: k.lastfm.clone() });
            }
        }
        if url_go {
            fetch(p.url.trim().to_string(), "URL".into(), p, Keys { discogs: k.discogs.clone(), lastfm: k.lastfm.clone() });
        }
        if apply_now {
            if let Some((bytes, _, _)) = &p.chosen {
                p.applying = true;
                let have: std::collections::HashSet<PathBuf> = cx.lib.tracks.iter().filter(|t| t.has_cover).map(|t| t.path.clone()).collect();
                let targets: Vec<PathBuf> = g.paths.iter().filter(|x| p.replace || !have.contains(*x)).cloned().collect();
                let (tx, c2, bytes) = (p.tx.clone(), ctx.clone(), bytes.clone());
                std::thread::spawn(move || {
                    let mut done = vec![];
                    let mut errs = vec![];
                    match covers::normalize_image(&bytes, o.max_px, o.jpeg_quality) {
                        Ok(img) => {
                            for t in targets {
                                match covers::embed(&t, &img, keep_bak) {
                                    Ok(()) => done.push(t),
                                    Err(e) => errs.push(format!("{}: {e:#}", t.display())),
                                }
                            }
                        }
                        Err(e) => errs.push(format!("{e:#}")),
                    }
                    let _ = tx.send(PMsg::Applied(done, errs));
                    c2.request_repaint();
                });
            }
        }
        if let Some((done, errs)) = applied {
            let ops: Vec<Op> = done.iter().map(|p| Op::Note { text: format!("εξώφυλλο (χειροκίνητα): {}", p.display()) }).collect();
            journal::record("Προσθήκη εξωφύλλου (χειροκίνητα)", ops);
            let msg = format!("Προστέθηκε εξώφυλλο σε {} αρχεία{}", done.len(), if errs.is_empty() { String::new() } else { format!(" · σφάλματα: {}", errs[0]) });
            cx.toast(msg.clone());
            if errs.is_empty() {
                close = true;
                self.status.insert(p.group, (format!("✔ χειροκίνητα ({} αρχεία)", done.len()), true));
            } else {
                p.status = msg;
            }
            cx.refresh(vec![], done);
        }
        if close {
            self.picker = None;
        }
    }
}

/// Image from the clipboard as PNG bytes (`Some(Ok)`), or an image address copied as text (`Some(Err(url))`).
fn clipboard_image() -> Option<Result<Vec<u8>, String>> {
    let mut cb = arboard::Clipboard::new().ok()?;
    if let Ok(img) = cb.get_image() {
        let rgba = image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())?;
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(rgba).write_to(&mut out, image::ImageFormat::Png).ok()?;
        return Some(Ok(out.into_inner()));
    }
    let t = cb.get_text().ok()?;
    let t = t.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        return Some(Err(t.to_string()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::search_clean;
    #[test]
    fn cleans_search_text() {
        assert_eq!(search_clean("11.Bonanza ska."), "Bonanza ska");
        assert_eq!(search_clean("Carlos Malcolm."), "Carlos Malcolm");
        assert_eq!(search_clean("16.Come back."), "Come back");
        assert_eq!(search_clean("3.Dee's Special."), "Dee's Special");
        assert_eq!(search_clean("Chillout Experience"), "Chillout Experience");
    }
}

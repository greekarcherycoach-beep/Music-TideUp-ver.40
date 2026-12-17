use super::widgets::{card, pill, progress};
use super::TabCtx;
use crate::analysis::maest::TagFormat;
use crate::analysis::models::{self, Model, State};
use crate::analysis::{self, Analysis, AnalysisOptions, Cache, Engines, GenreMode, KeyFormat};
use crate::journal::{self, Op};
use crate::theme;
use crate::util::{self, Cancel};
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

enum Msg {
    One(PathBuf, Result<(Analysis, bool), String>),
    Skipped(PathBuf),
    Finished(Option<String>),
}
enum WMsg {
    One(PathBuf, Result<Option<Op>, String>),
    Finished,
}
enum PMsg {
    One(PathBuf, Result<Option<crate::tags::WriteMode>, String>),
    Finished,
}
struct PJob {
    rx: Receiver<PMsg>,
    total: usize,
    done: usize,
    ok: usize,
    fallback: usize,
    failed: Vec<(PathBuf, String)>,
}
struct Job {
    rx: Receiver<Msg>,
    cancel: Cancel,
    total: usize,
    done: usize,
}
struct WJob {
    rx: Receiver<WMsg>,
    total: usize,
    done: usize,
    ops: Vec<Op>,
    changed: Vec<PathBuf>,
    failed: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    Harmonic,
    Energy,
    Bpm,
}

pub struct AnalysisTab {
    ctx_sel: Vec<PathBuf>,
    pending_sel: Option<crate::ui::widgets::SelCmd>,
    sort: crate::ui::widgets::Sort,
    dl: Option<models::Handle>,
    show_dl: bool,
    cache: Arc<Mutex<Cache>>,
    results: HashMap<PathBuf, Analysis>,
    status: HashMap<PathBuf, (String, bool)>,
    selected: HashMap<PathBuf, bool>,
    written: HashSet<PathBuf>,
    job: Option<Job>,
    wjob: Option<WJob>,
    pjob: Option<PJob>,
    /// failure report shown in a window (text, for copying)
    report: Option<String>,
    wfailed: Vec<(PathBuf, String)>,
    filter: String,
    only_results: bool,
    min_conf: f32,
    order: Order,
    initialised: usize,
    summary: String,
    confirm_write: bool,
}

impl Default for AnalysisTab {
    fn default() -> Self {
        Self { ctx_sel: vec![], pending_sel: None, sort: Default::default(),
            dl: None,
            show_dl: false,
            cache: Arc::new(Mutex::new(Cache::default())),
            results: HashMap::new(),
            status: HashMap::new(),
            selected: HashMap::new(),
            written: HashSet::new(),
            job: None,
            wjob: None,
            pjob: None,
            report: None,
            wfailed: vec![],
            filter: String::new(),
            only_results: false,
            min_conf: 30.0,
            order: Order::Harmonic,
            initialised: usize::MAX,
            summary: String::new(),
            confirm_write: false,
        }
    }
}

fn camelot(s: &str) -> Option<(i32, bool)> {
    let l = s.chars().last()?;
    let n: i32 = s[..s.len() - 1].parse().ok()?;
    match l {
        'A' => Some((n, false)),
        'B' => Some((n, true)),
        _ => None,
    }
}

fn key_dist(a: &Analysis, b: &Analysis) -> f64 {
    let (ka, kb) = (a.key_text(KeyFormat::Camelot).and_then(|s| camelot(&s)), b.key_text(KeyFormat::Camelot).and_then(|s| camelot(&s)));
    match (ka, kb) {
        (Some((na, ma)), Some((nb, mb))) => {
            let d = ((na - nb).rem_euclid(12)).min((nb - na).rem_euclid(12)) as f64;
            if ma == mb {
                d
            } else if d == 0.0 {
                1.0
            } else {
                d + 1.5
            }
        }
        _ => 3.0,
    }
}

fn order_tracks(list: &mut Vec<(PathBuf, Analysis)>, order: Order) {
    let bpm = |a: &Analysis| a.bpm_value().unwrap_or(0.0);
    match order {
        Order::Bpm => list.sort_by(|a, b| bpm(&a.1).partial_cmp(&bpm(&b.1)).unwrap()),
        Order::Energy => list.sort_by_key(|x| x.1.basic.energy),
        Order::Harmonic => {
            if list.is_empty() {
                return;
            }
            list.sort_by(|a, b| bpm(&a.1).partial_cmp(&bpm(&b.1)).unwrap());
            let mut rest = std::mem::take(list);
            let mut cur = rest.remove(0);
            while !rest.is_empty() {
                let mut best = (0usize, f64::MAX);
                for (i, c) in rest.iter().enumerate() {
                    let cost = key_dist(&cur.1, &c.1) * 2.0 + (bpm(&cur.1) - bpm(&c.1)).abs() / 4.0 + (cur.1.basic.energy as f64 - c.1.basic.energy as f64).abs() / 20.0;
                    if cost < best.1 {
                        best = (i, cost);
                    }
                }
                list.push(cur);
                cur = rest.remove(best.0);
            }
            list.push(cur);
        }
    }
}

fn csv_q(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

impl AnalysisTab {
    /// Called once at start-up: begin downloading missing models (first run).
    pub fn startup(&mut self, ctx: &egui::Context, settings: &crate::config::Settings) {
        *self.cache.lock().unwrap() = Cache::load();
        let missing = models::missing(&settings.analysis.needed_models());
        if !missing.is_empty() {
            self.dl = Some(models::start_download(missing, ctx.clone()));
            self.show_dl = true;
        }
    }

    /// Drawn above every tab: model download progress window.
    pub fn overlay(&mut self, ctx: &egui::Context) {
        if !self.show_dl || std::env::var("TIDEUP_NO_OVERLAY").is_ok() {
            return;
        }
        let Some(h) = self.dl.clone() else {
            self.show_dl = false;
            return;
        };
        let states = h.state.lock().unwrap().clone();
        let finished = h.finished.load(std::sync::atomic::Ordering::Relaxed);
        let failed = states.iter().any(|(_, s)| matches!(s, State::Failed(_)));
        if finished && !failed {
            self.show_dl = false;
            self.dl = None;
            return;
        }
        let mut restart: Option<Vec<Model>> = None;
        let mut close = false;
        egui::Window::new("Λήψη μοντέλων ανάλυσης").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.label("Την πρώτη φορά κατεβαίνουν τα μοντέλα που χρειάζεται η ανάλυση (MAEST, OpenKeyScan, DeepRhythm). Αποθηκεύονται τοπικά και δεν ξανακατεβαίνουν.");
            ui.add_space(6.0);
            let got = h.got.load(std::sync::atomic::Ordering::Relaxed);
            let total = h.total.load(std::sync::atomic::Ordering::Relaxed);
            for (m, s) in &states {
                ui.horizontal_wrapped(|ui| match s {
                    State::Waiting => {
                        ui.label(RichText::new(format!("… {}", m.title())).color(theme::MUTED));
                    }
                    State::Downloading => {
                        ui.label(RichText::new(format!("⬇ {}", m.title())).color(theme::ACCENT));
                        if total > 0 {
                            ui.add(egui::ProgressBar::new(got as f32 / total as f32).desired_width(220.0).text(format!("{} / {}", util::human_size(got), util::human_size(total))));
                        } else {
                            ui.label(util::human_size(got));
                        }
                    }
                    State::Done => {
                        ui.label(RichText::new(format!("✔ {}", m.title())).color(theme::OK));
                    }
                    State::Failed(e) => {
                        ui.add(egui::Label::new(RichText::new(format!("✘ {} — {}", m.title(), e)).color(theme::DANGER)).wrap());
                    }
                });
            }
            ui.add_space(6.0);
            if finished && failed {
                ui.add(egui::Label::new(RichText::new("Χωρίς μοντέλα η ανάλυση είδους/τονικότητας/τέμπο δεν λειτουργεί· τα υπόλοιπα εργαλεία δουλεύουν κανονικά.").color(theme::MUTED)).wrap());
            }
            ui.horizontal(|ui| {
                if finished && failed {
                    if ui.add(theme::go_btn("Επανάληψη")).clicked() {
                        restart = Some(states.iter().filter(|(_, s)| matches!(s, State::Failed(_))).map(|(m, _)| *m).collect());
                    }
                } else if ui.button("Ακύρωση").clicked() {
                    h.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                if ui.button("Κλείσιμο").clicked() {
                    close = true;
                }
            });
        });
        if let Some(list) = restart {
            self.dl = Some(models::start_download(list, ctx.clone()));
        }
        if close {
            self.show_dl = false;
        }
    }

    pub fn on_refresh(&mut self, removed: &[PathBuf], _changed: &[PathBuf]) {
        for r in removed {
            self.selected.remove(r);
            self.results.remove(r);
        }
    }

    fn poll(&mut self, cx: &mut TabCtx) {
        let mut fin: Option<Option<String>> = None;
        if let Some(job) = &mut self.job {
            while let Ok(m) = job.rx.try_recv() {
                match m {
                    Msg::One(p, r) => {
                        job.done += 1;
                        match r {
                            Ok((a, cached)) => {
                                let dmg = a.damaged;
                                self.results.insert(p.clone(), a);
                                self.status.insert(p, (if dmg { "✔ (το αρχείο είχε φθορές στην αποκωδικοποίηση)".into() } else if cached { "✔ (cache)".into() } else { "✔".into() }, true));
                            }
                            Err(e) => {
                                self.status.insert(p, (format!("✘ {e}"), false));
                            }
                        }
                    }
                    Msg::Skipped(p) => {
                        job.done += 1;
                        self.status.insert(p, ("↷ παραλείφθηκε (έχει ήδη τιμές)".into(), true));
                    }
                    Msg::Finished(e) => fin = Some(e),
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if let Some(e) = fin {
            self.job = None;
            self.cache.lock().unwrap().save();
            self.summary = match e {
                Some(e) => format!("Σφάλμα: {e}"),
                None => format!("Η ανάλυση ολοκληρώθηκε: {} αποτελέσματα.", self.results.len()),
            };
            cx.toast(self.summary.clone());
        }
        let mut pfin = false;
        if let Some(pj) = &mut self.pjob {
            while let Ok(m) = pj.rx.try_recv() {
                match m {
                    PMsg::One(p, r) => {
                        pj.done += 1;
                        match r {
                            Ok(mode) => {
                                pj.ok += 1;
                                if matches!(mode, Some(m) if m != crate::tags::WriteMode::Standard) {
                                    pj.fallback += 1;
                                }
                            }
                            Err(e) => pj.failed.push((p, e)),
                        }
                    }
                    PMsg::Finished => pfin = true,
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if pfin {
            if let Some(pj) = self.pjob.take() {
                self.summary = format!("Έλεγχος εγγραφής: {} αρχεία εντάξει ({} με εναλλακτικό τρόπο), {} θα αποτύχουν. Δεν άλλαξε κανένα αρχείο.", pj.ok, pj.fallback, pj.failed.len());
                if !pj.failed.is_empty() {
                    self.report = Some(failure_report("Αρχεία που ΔΕΝ θα γραφτούν", &pj.failed));
                }
                cx.toast(self.summary.clone());
            }
        }
        let mut wfin = false;
        if let Some(w) = &mut self.wjob {
            while let Ok(m) = w.rx.try_recv() {
                match m {
                    WMsg::One(p, r) => {
                        w.done += 1;
                        match r {
                            Ok(op) => {
                                if let Some(op) = op {
                                    w.ops.push(op);
                                    w.changed.push(p.clone());
                                    self.written.insert(p.clone());
                                    self.status.insert(p, ("✔ tags γράφτηκαν".into(), true));
                                } else {
                                    self.status.insert(p, ("↷ τίποτα για εγγραφή".into(), true));
                                }
                            }
                            Err(e) => {
                                w.failed += 1;
                                self.wfailed.push((p.clone(), e.clone()));
                                self.status.insert(p, (format!("✘ {e}"), false));
                            }
                        }
                    }
                    WMsg::Finished => wfin = true,
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if wfin {
            if let Some(w) = self.wjob.take() {
                let n = w.ops.len();
                journal::record("Ανάλυση: εγγραφή tags", w.ops);
                self.summary = if w.failed > 0 {
                    format!("Γράφτηκαν tags σε {n} αρχεία. ⚠ ΑΠΟΤΥΧΙΑ σε {} αρχεία — δες τη στήλη κατάστασης (✘) για την αιτία. Η αλλαγή αναιρείται από το «Αναίρεση».", w.failed)
                } else {
                    format!("Γράφτηκαν tags σε {n} αρχεία (αναιρείται από το κουμπί «Αναίρεση»).")
                };
                cx.toast(self.summary.clone());
                if !self.wfailed.is_empty() {
                    self.report = Some(failure_report("Αποτυχίες εγγραφής", &std::mem::take(&mut self.wfailed)));
                }
                self.cache.lock().unwrap().save();
                cx.refresh(vec![], w.changed);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        self.poll(cx);
        if self.initialised != cx.lib.len() {
            self.initialised = cx.lib.len();
            for t in &cx.lib.tracks {
                if t.error.is_none() {
                    self.selected.entry(t.path.clone()).or_insert(true);
                }
            }
            // results from the cache for files that are already known
            let cache = self.cache.lock().unwrap();
            for t in &cx.lib.tracks {
                if let Some(a) = cache.map.get(&Cache::key(t, &cx.settings.analysis)) {
                    self.results.entry(t.path.clone()).or_insert_with(|| a.clone());
                }
            }
        }
        let busy = self.job.is_some() || self.wjob.is_some() || self.pjob.is_some();

        crate::ui::widgets::settings_card(ui, "analysis", |ui| {
            let o = &mut cx.settings.analysis;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("ΜΗΧΑΝΕΣ").small().color(theme::MUTED));
                if pill(ui, o.use_maest, "Genre · MAEST") {
                    o.use_maest = !o.use_maest;
                }
                if pill(ui, o.use_key, "Key · OpenKeyScan") {
                    o.use_key = !o.use_key;
                }
                if pill(ui, o.use_tempo, "Τέμπο · DeepRhythm") {
                    o.use_tempo = !o.use_tempo;
                }
                let missing = models::missing(&o.needed_models());
                if !missing.is_empty() {
                    let txt = format!("⬇ Λήψη μοντέλων ({})", missing.len());
                    if ui.add(theme::primary_btn(txt)).clicked() {
                        self.dl = Some(models::start_download(missing, cx.egui.clone()));
                        self.show_dl = true;
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Παράθυρα MAEST:");
                ui.radio_value(&mut o.windows, 1, "1 (γρήγορο)");
                ui.radio_value(&mut o.windows, 3, "3 (πιο ακριβές)");
                ui.checkbox(&mut o.maest_full, "πλήρες μοντέλο MAEST (μεγαλύτερο, πιο αργό)");
                ui.label("νήματα:");
                ui.add(egui::DragValue::new(&mut o.threads).range(1..=8)).on_hover_text("Πόσα αρχεία αναλύονται ταυτόχρονα.");
                ui.label("νήματα ανά μοντέλο:");
                ui.add(egui::DragValue::new(&mut o.model_threads).range(1..=8)).on_hover_text("Νήματα που χρησιμοποιεί κάθε μοντέλο (ONNX). Αρχεία × νήματα ≈ πυρήνες/νήματα της CPU, όχι περισσότερα. Π.χ. 4 × 2 ή 8 × 1.");
                ui.checkbox(&mut o.use_cache, "cache αποτελεσμάτων");
            });
            ui.separator();
            ui.label(RichText::new("ΤΙ ΓΡΑΦΕΤΑΙ ΣΤΑ TAGS").small().color(theme::MUTED));
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.write_genre, "Genre");
                ui.radio_value(&mut o.tag_format, TagFormat::Style, "style");
                ui.radio_value(&mut o.tag_format, TagFormat::Genre, "genre");
                ui.radio_value(&mut o.tag_format, TagFormat::Both, "genre - style");
                ui.label("μέχρι");
                ui.add(egui::DragValue::new(&mut o.top_n).range(1..=5));
                ui.label("με πιθανότητα ≥");
                ui.add(egui::DragValue::new(&mut o.threshold).range(0.0..=90.0).suffix("%"));
                ui.radio_value(&mut o.genre_mode, GenreMode::OnlyEmpty, "μόνο αν είναι κενό");
                ui.radio_value(&mut o.genre_mode, GenreMode::Replace, "αντικατάσταση");
                ui.radio_value(&mut o.genre_mode, GenreMode::Append, "προσθήκη");
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.write_bpm, "BPM");
                ui.checkbox(&mut o.write_key, "Key");
                ui.radio_value(&mut o.key_format, KeyFormat::Camelot, "Camelot (8A)");
                ui.radio_value(&mut o.key_format, KeyFormat::Standard, "Standard (Am)");
                ui.radio_value(&mut o.key_format, KeyFormat::OpenKey, "Open Key (1m)");
                ui.checkbox(&mut o.write_energy, "Energy (ENERGY)");
                ui.checkbox(&mut o.write_dance, "Danceability (DANCEABILITY)");
                ui.checkbox(&mut o.only_missing, "μόνο όπου λείπει (BPM/Key/Energy/Danceability)").on_hover_text("Δεν αγγίζει αρχεία που έχουν ήδη τιμή σε αυτό το πεδίο. Το Genre ορίζεται χωριστά (μόνο αν είναι κενό / αντικατάσταση / προσθήκη).");
                ui.add_enabled(o.only_missing, egui::Checkbox::new(&mut o.skip_complete, "παράλειψη ανάλυσης αρχείων που έχουν ήδη όλα τα στοιχεία")).on_hover_text("Τα αρχεία που δεν χρειάζονται τίποτα δεν διαβάζονται καν — μεγάλη εξοικονόμηση χρόνου σε επανασάρωση.");
                ui.checkbox(&mut o.keep_bak, "αντίγραφο .bak");
            });
        });
        ui.add_space(6.0);

        let opts = cx.settings.analysis.clone();
        let sel_paths: Vec<PathBuf> = cx.lib.tracks.iter().filter(|t| *self.selected.get(&t.path).unwrap_or(&false)).map(|t| t.path.clone()).collect();
        let nres = sel_paths.iter().filter(|p| self.results.contains_key(*p)).count();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} αρχεία · {} επιλεγμένα · {} αναλυμένα", cx.lib.len(), sel_paths.len(), nres));
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 φίλτρο…").desired_width(160.0));
            ui.checkbox(&mut self.only_results, "μόνο αναλυμένα");
            if ui.button("Όλα").clicked() {
                for t in &cx.lib.tracks {
                    self.selected.insert(t.path.clone(), true);
                }
            }
            if ui.button("Κανένα").clicked() {
                for t in &cx.lib.tracks {
                    self.selected.insert(t.path.clone(), false);
                }
            }
            ui.label("βεβαιότητα ≥");
            ui.add(egui::DragValue::new(&mut self.min_conf).range(0.0..=100.0).suffix("%"));
            if ui.button("Επιλογή όσων ≥").clicked() {
                for t in &cx.lib.tracks {
                    let ok = self.results.get(&t.path).map(|a| a.top.first().map(|x| x.score * 100.0 >= self.min_conf).unwrap_or(a.bpm.is_some() || a.key_cls.is_some())).unwrap_or(false);
                    self.selected.insert(t.path.clone(), ok);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if let Some(j) = &self.job {
                if ui.add(theme::danger_btn("■ Διακοπή")).clicked() {
                    j.cancel.cancel();
                }
            } else if ui.add_enabled(!busy && !sel_paths.is_empty(), theme::go_btn(format!("▶ Ανάλυση ({})", sel_paths.len()))).clicked() {
                self.start_analysis(cx, sel_paths.clone());
            }
            if ui.add_enabled(!busy && nres > 0, theme::primary_btn(format!("💾 Εγγραφή στα tags ({nres})"))).clicked() {
                self.confirm_write = true;
            }
            if ui.add_enabled(!busy && nres > 0, egui::Button::new("🔍 Έλεγχος εγγραφής")).on_hover_text("Δοκιμάζει την εγγραφή σε προσωρινά αντίγραφα και δείχνει ποια αρχεία θα αποτύχουν. Δεν αλλάζει κανένα αρχείο.").clicked() {
                self.start_probe(cx, sel_paths.clone());
            }
            ui.separator();
            egui::ComboBox::from_id_salt("order").selected_text(match self.order {
                Order::Harmonic => "Harmonic mix",
                Order::Energy => "Κατά ενέργεια",
                Order::Bpm => "Κατά BPM",
            }).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.order, Order::Harmonic, "Harmonic mix");
                ui.selectable_value(&mut self.order, Order::Energy, "Κατά ενέργεια");
                ui.selectable_value(&mut self.order, Order::Bpm, "Κατά BPM");
            });
            if ui.add_enabled(nres > 0, egui::Button::new("Playlist (.m3u8)")).clicked() {
                self.export_playlist(cx, &sel_paths);
            }
            if ui.add_enabled(nres > 0, egui::Button::new("CSV")).clicked() {
                self.export_csv(cx, &sel_paths, &opts);
            }
            if ui.add_enabled(nres > 0, egui::Button::new("JSON")).clicked() {
                self.export_json(cx, &sel_paths);
            }
        });
        if let Some(j) = &self.job {
            progress(ui, j.done, j.total, "Ανάλυση");
        } else if let Some(w) = &self.wjob {
            progress(ui, w.done, w.total, "Εγγραφή tags");
        } else if let Some(pj) = &self.pjob {
            progress(ui, pj.done, pj.total, "Έλεγχος εγγραφής");
        } else if !self.summary.is_empty() {
            theme::muted(ui, &self.summary);
        }

        let f = self.filter.to_lowercase();
        let mut view: Vec<usize> = (0..cx.lib.tracks.len())
            .filter(|&i| {
                let t = &cx.lib.tracks[i];
                (f.is_empty() || t.path.to_string_lossy().to_lowercase().contains(&f)) && (!self.only_results || self.results.contains_key(&t.path))
            })
            .collect();
        self.sort.apply(&mut view, |i, c| {
            let t = &cx.lib.tracks[i];
            let a = self.results.get(&t.path);
            let top = a.and_then(|a| a.top.first());
            match c {
                1 => crate::ui::widgets::Key::s(&t.file_name()),
                2 => crate::ui::widgets::Key::s(&t.ext),
                3 => crate::ui::widgets::Key::s(&t.genre_string()),
                4 => crate::ui::widgets::Key::s(&top.map(|x| x.label.clone()).unwrap_or_default()),
                5 | 6 => crate::ui::widgets::Key::n(top.map(|x| x.score as f64)),
                7 => crate::ui::widgets::Key::n(a.and_then(|a| a.bpm_value())),
                8 => crate::ui::widgets::Key::s(&a.and_then(|a| a.key_text(KeyFormat::Camelot)).unwrap_or_default()),
                9 => crate::ui::widgets::Key::n(a.and_then(|a| a.basic.energy.to_string().parse::<f64>().ok())),
                10 => crate::ui::widgets::Key::n(a.and_then(|a| a.basic.dance.to_string().parse::<f64>().ok())),
                11 => crate::ui::widgets::Key::n(a.map(|a| a.basic.lufs as f64)),
                12 => crate::ui::widgets::Key::n(Some(t.duration as f64)),
                13 => crate::ui::widgets::Key::s(self.status.get(&t.path).map(|x| x.0.as_str()).unwrap_or("")),
                _ => crate::ui::widgets::Key::N(0.0),
            }
        });
        let h = (ui.available_height() - 4.0).max(160.0);
        if let Some(c) = self.pending_sel.take() {
            for &i in &view {
                let p = &cx.lib.tracks[i].path;
                let cur = *self.selected.get(p).unwrap_or(&false);
                self.selected.insert(p.clone(), match c { crate::ui::widgets::SelCmd::All => true, crate::ui::widgets::SelCmd::None => false, crate::ui::widgets::SelCmd::Invert => !cur });
            }
        }
        if cx.egui.input(|i| i.pointer.secondary_clicked()) {
            self.ctx_sel = view.iter().map(|&i| &cx.lib.tracks[i].path).filter(|p| *self.selected.get(*p).unwrap_or(&false)).cloned().collect();
        }
        TableBuilder::new(ui)
            .sense(egui::Sense::click())
            .striped(true)
            .resizable(true)
            .max_scroll_height(h)
            .column(Column::exact(28.0))
            .column(Column::initial(260.0).at_least(160.0).clip(true))
            .column(Column::initial(62.0).at_least(44.0).clip(true))
            .column(Column::initial(130.0).clip(true))
            .column(Column::initial(200.0).clip(true))
            .column(Column::initial(100.0).at_least(44.0).clip(true))
            .column(Column::initial(240.0).clip(true))
            .column(Column::initial(72.0).at_least(44.0).clip(true))
            .column(Column::initial(72.0).at_least(44.0).clip(true))
            .column(Column::initial(62.0).at_least(44.0).clip(true))
            .column(Column::initial(62.0).at_least(44.0).clip(true))
            .column(Column::initial(64.0).at_least(44.0).clip(true))
            .column(Column::initial(72.0).at_least(44.0).clip(true))
            .column(Column::remainder().at_least(140.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["✔", "Αρχείο", "Τύπος", "Τρέχον genre", "Πρόταση MAEST", "Βεβαιότητα", "Top 3", "BPM", "Key", "Ενέρ.", "Χορευτ.", "dB", "Διάρκεια", "Κατάσταση"].into_iter().enumerate() {
 h.col(|ui| {
 self.sort.header(ui, ci, t);
 });
 }
            })
            .body(|body| {
                body.rows(30.0, view.len(), |mut row| {
                    let t = &cx.lib.tracks[view[row.index()]];
                    let a = self.results.get(&t.path);
                    row.col(|ui| {
                        let mut v = *self.selected.get(&t.path).unwrap_or(&false);
                        if ui.add_enabled(!busy, egui::Checkbox::without_text(&mut v)).changed() {
                            self.selected.insert(t.path.clone(), v);
                        }
                    });
                    row.col(|ui| {
                        ui.label(t.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).on_hover_text(t.path.display().to_string());
                    });
                    row.col(|ui| {
                        ui.label(t.ext.to_uppercase());
                    });
                    row.col(|ui| {
                        ui.label(t.genre_string());
                    });
                    row.col(|ui| {
                        if let Some(a) = a {
                            ui.label(RichText::new(a.genres(&opts).join("; ")).color(theme::ACCENT));
                        }
                    });
                    row.col(|ui| {
                        if let Some(x) = a.and_then(|a| a.top.first()) {
                            let p = x.score * 100.0;
                            ui.label(RichText::new(format!("{p:.0}%")).color(if p >= 50.0 { theme::OK } else if p >= 25.0 { theme::WARN } else { theme::DANGER }));
                        }
                    });
                    row.col(|ui| {
                        if let Some(a) = a {
                            let s = a.top.iter().take(3).map(|x| format!("{} {:.0}%", x.label.replace("---", " / "), x.score * 100.0)).collect::<Vec<_>>().join(" · ");
                            ui.label(s);
                        }
                    });
                    row.col(|ui| {
                        if let Some(b) = a.and_then(|a| a.bpm_value()) {
                            ui.label(format!("{b:.1}"));
                        } else if let Some(b) = t.bpm {
                            ui.label(RichText::new(format!("{b:.0}")).color(theme::DIM)).on_hover_text("τιμή που υπάρχει ήδη στο tag του αρχείου (δεν έχει γίνει ανάλυση σε αυτή τη συνεδρία)");
                        }
                    });
                    row.col(|ui| {
                        if let Some(k) = a.and_then(|a| a.key_text(KeyFormat::Camelot)) {
                            ui.label(k);
                        } else if !t.key.trim().is_empty() {
                            ui.label(RichText::new(t.key.trim()).color(theme::DIM)).on_hover_text("τιμή που υπάρχει ήδη στο tag του αρχείου (δεν έχει γίνει ανάλυση σε αυτή τη συνεδρία)");
                        }
                    });
                    row.col(|ui| {
                        if let Some(a) = a {
                            ui.label(a.basic.energy.to_string());
                        }
                    });
                    row.col(|ui| {
                        if let Some(a) = a {
                            ui.label(a.basic.dance.to_string());
                        }
                    });
                    row.col(|ui| {
                        if let Some(a) = a {
                            ui.label(format!("{:.1}", a.basic.lufs));
                        }
                    });
                    row.col(|ui| {
                        ui.label(util::fmt_duration(t.duration));
                    });
                    row.col(|ui| {
                        if let Some((s, ok)) = self.status.get(&t.path) {
                            ui.label(RichText::new(s).color(if *ok { theme::OK } else { theme::DANGER }));
                        }
                    });
                
                    if let Some(c) = crate::ui::widgets::file_menu(&row.response(), &t.path, &self.ctx_sel, cx.actions) {
 self.pending_sel = Some(c);
 }
});
            });

        let mut close_report = false;
        if let Some(r) = &self.report {
            egui::Window::new("Αναφορά").collapsible(false).resizable(true).default_size([720.0, 420.0]).show(cx.egui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("📋 Αντιγραφή").clicked() {
                        ui.ctx().copy_text(r.clone());
                    }
                    if ui.button("✕ Κλείσιμο").clicked() {
                        close_report = true;
                    }
                });
                egui::ScrollArea::both().max_height(340.0).show(ui, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(r.as_str()).monospace()).selectable(true));
                });
            });
        }
        if close_report {
            self.report = None;
        }
        if self.confirm_write {
            let n = sel_paths.iter().filter(|p| self.results.contains_key(*p)).count();
            egui::Window::new("Εγγραφή αποτελεσμάτων στα tags").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(cx.egui, |ui| {
                ui.label(format!("Θα γραφτούν tags σε {n} αρχεία (μόνο όσα πεδία έχετε τσεκάρει)."));
                ui.label("Κάθε αρχείο γράφεται σε προσωρινό αντίγραφο, επαληθεύεται (διάρκεια, ήχος, υπόλοιπα tags) και μετά αντικαθιστά το αρχικό. Η αλλαγή αναιρείται από το κουμπί «Αναίρεση».");
                ui.horizontal(|ui| {
                    if ui.add(theme::go_btn("Εγγραφή")).clicked() {
                        self.confirm_write = false;
                        self.start_write(cx, sel_paths.clone());
                    }
                    if ui.button("Άκυρο").clicked() {
                        self.confirm_write = false;
                    }
                });
            });
        }
    }

    fn start_analysis(&mut self, cx: &mut TabCtx, paths: Vec<PathBuf>) {
        let o = cx.settings.analysis.clone();
        if !o.use_maest && !o.use_key && !o.use_tempo {
            cx.toast("Επιλέξτε τουλάχιστον μία μηχανή ανάλυσης.");
            return;
        }
        let missing = models::missing(&o.needed_models());
        if !missing.is_empty() {
            self.dl = Some(models::start_download(missing, cx.egui.clone()));
            self.show_dl = true;
            cx.toast("Λείπουν μοντέλα — ξεκίνησε η λήψη τους.");
            return;
        }
        let tracks: Vec<crate::model::Track> = paths.iter().filter_map(|p| cx.lib.get(p).cloned()).collect();
        let cancel = Cancel::new();
        let (tx, rx) = channel();
        let (c2, ctx, total) = (cancel.clone(), cx.egui.clone(), tracks.len());
        let cache = self.cache.clone();
        self.status.clear();
        self.summary.clear();
        let saved_n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::spawn(move || {
            let eng = match Engines::load(&o) {
                Ok(e) => Arc::new(e),
                Err(e) => {
                    let _ = tx.send(Msg::Finished(Some(format!("{e:#}"))));
                    ctx.request_repaint();
                    return;
                }
            };
            let pool = rayon::ThreadPoolBuilder::new().num_threads(o.threads.clamp(1, 8)).build().unwrap();
            pool.install(|| {
                tracks.par_iter().for_each_with(tx.clone(), |tx, t| {
                    crate::jobs::wait();
                    if c2.is_cancelled() {
                        let _ = tx.send(Msg::One(t.path.clone(), Err("ακυρώθηκε".into())));
                        return;
                    }
                    if o.is_complete(t) {
                        let _ = tx.send(Msg::Skipped(t.path.clone()));
                        ctx.request_repaint();
                        return;
                    }
                    let key = Cache::key(t, &o);
                    if o.use_cache {
                        if let Some(a) = cache.lock().unwrap().map.get(&key).cloned() {
                            let _ = tx.send(Msg::One(t.path.clone(), Ok((a, true))));
                            ctx.request_repaint();
                            return;
                        }
                    }
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| analysis::analyze_file(&eng, &t.path, &o, &c2)));
                    let msg = match r {
                        Ok(Ok(a)) => {
                            crate::diag::log("ανάλυση", format!("{} | genre={:?} bpm={:?} (basic {}) key={:?} damaged={}", t.path.display(), a.top.first().map(|x| x.label.as_str()), a.bpm, a.basic.bpm, a.key_text(analysis::KeyFormat::Camelot), a.damaged));
                            let mut c = cache.lock().unwrap();
                            c.map.insert(key, a.clone());
                            // long runs: save now and then so that a crash / sleep / power loss does not lose hours of work
                            if saved_n.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 400 == 399 {
                                c.save();
                            }
                            drop(c);
                            Ok((a, false))
                        }
                        Ok(Err(e)) => {
                            crate::diag::log("ανάλυση-σφάλμα", format!("{}: {e:#}", t.path.display()));
                            Err(format!("{e:#}"))
                        }
                        Err(_) => {
                            crate::diag::log("ανάλυση-σφάλμα", format!("{}: εσωτερικό σφάλμα (panic)", t.path.display()));
                            Err("εσωτερικό σφάλμα ανάλυσης".to_string())
                        }
                    };
                    let _ = tx.send(Msg::One(t.path.clone(), msg));
                    ctx.request_repaint();
                });
            });
            let _ = tx.send(Msg::Finished(None));
            ctx.request_repaint();
        });
        self.job = Some(Job { rx, cancel, total, done: 0 });
    }

    fn start_probe(&mut self, cx: &mut TabCtx, paths: Vec<PathBuf>) {
        let o = cx.settings.analysis.clone();
        let items: Vec<(PathBuf, Analysis)> = paths.into_iter().filter_map(|p| self.results.get(&p).cloned().map(|a| (p, a))).collect();
        let (tx, rx) = channel();
        let (ctx, total) = (cx.egui.clone(), items.len());
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(3).build().unwrap();
            pool.install(|| {
                items.par_iter().for_each_with(tx.clone(), |tx, (p, a)| {
                    crate::jobs::wait();
                    let r = analysis::probe_tags(p, a, &o).map_err(|e| format!("{e:#}"));
                    let _ = tx.send(PMsg::One(p.clone(), r));
                    ctx.request_repaint();
                });
            });
            let _ = tx.send(PMsg::Finished);
            ctx.request_repaint();
        });
        self.pjob = Some(PJob { rx, total, done: 0, ok: 0, fallback: 0, failed: vec![] });
    }

    fn start_write(&mut self, cx: &mut TabCtx, paths: Vec<PathBuf>) {
        let o = cx.settings.analysis.clone();
        let wcache = self.cache.clone();
        let items: Vec<(PathBuf, Analysis)> = paths.into_iter().filter_map(|p| self.results.get(&p).cloned().map(|a| (p, a))).collect();
        let (tx, rx) = channel();
        let (ctx, total) = (cx.egui.clone(), items.len());
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(3).build().unwrap();
            pool.install(|| {
                items.par_iter().for_each_with(tx.clone(), |tx, (p, a)| {
                    crate::jobs::wait();
                    let r = analysis::write_tags(p, a, &o).map_err(|e| format!("{e:#}"));
                    match &r {
                        Ok(_) => crate::diag::log("εγγραφή ✔", format!("{} | bpm={:?} key={:?} genre={:?}", p.display(), a.bpm_value(), a.key_text(analysis::KeyFormat::Camelot), a.top.first().map(|x| x.label.as_str()))),
                        Err(e) => crate::diag::log("εγγραφή ✘", format!("{}: {e}", p.display())),
                    }
                    if r.is_ok() {
                        // the file changed (size / mtime): keep its analysis result under the new stamp
                        if let Some((size, mtime)) = crate::db::stamp(p) {
                            wcache.lock().unwrap().map.insert(Cache::key_for(p, size, mtime, &o), a.clone());
                        }
                    }
                    let _ = tx.send(WMsg::One(p.clone(), r));
                    ctx.request_repaint();
                });
            });
            let _ = tx.send(WMsg::Finished);
            ctx.request_repaint();
        });
        self.wjob = Some(WJob { rx, total, done: 0, ops: vec![], changed: vec![], failed: 0 });
    }

    fn export_playlist(&mut self, cx: &mut TabCtx, sel: &[PathBuf]) {
        let mut list: Vec<(PathBuf, Analysis)> = sel.iter().filter_map(|p| self.results.get(p).map(|a| (p.clone(), a.clone()))).collect();
        order_tracks(&mut list, self.order);
        let Some(dest) = rfd::FileDialog::new().set_file_name("playlist.m3u8").add_filter("M3U8", &["m3u8"]).save_file() else { return };
        let mut s = String::from("#EXTM3U\n");
        for (p, a) in &list {
            let t = cx.lib.get(p);
            let dur = t.map(|t| t.duration.round() as i64).unwrap_or(-1);
            let name = t.map(|t| if t.artist.is_empty() { t.title.clone() } else { format!("{} - {}", t.artist, t.title) }).unwrap_or_default();
            let name = if name.trim().is_empty() || name == " - " { p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() } else { name };
            s.push_str(&format!("#EXTINF:{dur},{name} [{} | {}]\n{}\n", a.key_text(KeyFormat::Camelot).unwrap_or_default(), a.bpm_value().map(|b| format!("{b:.0}")).unwrap_or_default(), p.display()));
        }
        self.finish_export(cx, &dest, s.as_bytes(), list.len());
    }

    fn export_csv(&mut self, cx: &mut TabCtx, sel: &[PathBuf], o: &AnalysisOptions) {
        let Some(dest) = rfd::FileDialog::new().set_file_name("analysis.csv").add_filter("CSV", &["csv"]).save_file() else { return };
        let mut s = String::from("\u{feff}path,artist,title,current_genre,suggested_genre,confidence,bpm,key_camelot,key_standard,energy,danceability,valence,lufs,duration\n");
        let mut n = 0;
        for p in sel {
            let (Some(a), t) = (self.results.get(p), cx.lib.get(p)) else { continue };
            n += 1;
            let row = [
                csv_q(&p.display().to_string()),
                csv_q(&t.map(|t| t.artist.clone()).unwrap_or_default()),
                csv_q(&t.map(|t| t.title.clone()).unwrap_or_default()),
                csv_q(&t.map(|t| t.genre_string()).unwrap_or_default()),
                csv_q(&a.genres(o).join("; ")),
                a.top.first().map(|x| format!("{:.0}", x.score * 100.0)).unwrap_or_default(),
                a.bpm_value().map(|b| format!("{b:.2}")).unwrap_or_default(),
                a.key_text(KeyFormat::Camelot).unwrap_or_default(),
                a.key_text(KeyFormat::Standard).unwrap_or_default(),
                a.basic.energy.to_string(),
                a.basic.dance.to_string(),
                a.basic.valence.to_string(),
                format!("{:.1}", a.basic.lufs),
                format!("{:.0}", a.basic.dur),
            ];
            s.push_str(&row.join(","));
            s.push('\n');
        }
        self.finish_export(cx, &dest, s.as_bytes(), n);
    }

    fn export_json(&mut self, cx: &mut TabCtx, sel: &[PathBuf]) {
        let Some(dest) = rfd::FileDialog::new().set_file_name("analysis.json").add_filter("JSON", &["json"]).save_file() else { return };
        let map: std::collections::BTreeMap<String, &Analysis> = sel.iter().filter_map(|p| self.results.get(p).map(|a| (p.display().to_string(), a))).collect();
        let s = serde_json::to_string_pretty(&map).unwrap_or_default();
        self.finish_export(cx, &dest, s.as_bytes(), map.len());
    }

    fn finish_export(&mut self, cx: &mut TabCtx, dest: &Path, data: &[u8], n: usize) {
        match std::fs::write(dest, data) {
            Ok(()) => cx.toast(format!("Αποθηκεύτηκε: {} ({n} αρχεία)", dest.display())),
            Err(e) => cx.toast(format!("Αποτυχία αποθήκευσης: {e}")),
        }
    }
}

fn failure_report(title: &str, failed: &[(PathBuf, String)]) -> String {
    let mut s = format!("{title} ({} αρχεία)\n", failed.len());
    for (p, e) in failed {
        s.push_str(&format!("\n{}\n    → {}\n", p.display(), e));
    }
    s
}

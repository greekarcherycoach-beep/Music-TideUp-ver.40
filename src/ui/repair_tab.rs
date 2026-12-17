//! "Επισκευή MP3": diagnose and repair the container of MP3 files (see `repair.rs`).
use super::widgets::{card, progress};
use super::TabCtx;
use crate::journal::{self, Op};
use crate::repair::{self, Diagnosis, RepairOptions, TagVersion};
use crate::theme;
use crate::util::{self, Cancel};
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

enum Msg {
    Diag(PathBuf, Result<Diagnosis, String>),
    Fixed(PathBuf, Result<repair::Outcome, String>),
    Finished,
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Scan,
    Fix,
}

struct Job {
    rx: Receiver<Msg>,
    cancel: Cancel,
    total: usize,
    mode: Mode,
}

#[derive(Default)]
pub struct RepairTab {
    ctx_sel: Vec<PathBuf>,
    pending_sel: Option<crate::ui::widgets::SelCmd>,
    sort: crate::ui::widgets::Sort,
    diag: HashMap<PathBuf, Result<Diagnosis, String>>,
    selected: HashMap<PathBuf, bool>,
    status: HashMap<PathBuf, (String, bool)>,
    job: Option<Job>,
    done: usize,
    ops: Vec<Op>,
    removed: Vec<PathBuf>,
    changed: Vec<PathBuf>,
    only_problems: bool,
    filter: String,
    summary: String,
    confirm: bool,
}

impl RepairTab {
    pub fn on_refresh(&mut self, removed: &[PathBuf], changed: &[PathBuf]) {
        for r in removed.iter().chain(changed.iter()) {
            self.diag.remove(r);
        }
        for r in removed {
            self.selected.remove(r);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        let mut finished = None;
        if let Some(job) = &self.job {
            while let Ok(m) = job.rx.try_recv() {
                match m {
                    Msg::Diag(p, r) => {
                        self.done += 1;
                        if let Ok(d) = &r {
                            self.selected.insert(p.clone(), !d.is_ok());
                        }
                        self.diag.insert(p, r);
                    }
                    Msg::Fixed(p, r) => {
                        self.done += 1;
                        let st = match r {
                            Ok(o) if o.changed => {
                                if let Some(b) = &o.backup {
                                    self.ops.push(Op::Restore { path: p.clone(), backup: b.clone() });
                                }
                                if let Some(np) = &o.new_path {
                                    self.ops.push(Op::Rename { from: p.clone(), to: np.clone() });
                                    self.removed.push(p.clone());
                                }
                                self.changed.push(o.new_path.clone().unwrap_or_else(|| p.clone()));
                                (format!("✔ {}", o.changes.join(" · ")), true)
                            }
                            Ok(_) => ("↷ δεν χρειαζόταν αλλαγή".to_string(), true),
                            Err(e) => (format!("✘ {e}"), false),
                        };
                        self.status.insert(p, st);
                    }
                    Msg::Finished => finished = Some(job.mode),
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if let Some(mode) = finished {
            self.job = None;
            match mode {
                Mode::Scan => {
                    let bad = self.diag.values().filter(|d| matches!(d, Ok(d) if !d.is_ok())).count();
                    self.summary = format!("Διάγνωση: {} αρχεία με προβλήματα από {}.", bad, self.diag.len());
                }
                Mode::Fix => {
                    let ok = self.status.values().filter(|s| s.0.starts_with('✔')).count();
                    let bad = self.status.values().filter(|s| s.0.starts_with('✘')).count();
                    self.summary = format!("Επισκευάστηκαν {ok} αρχεία, {bad} σφάλματα. Τα πρωτότυπα είναι στα backups (αναίρεση από κάτω).");
                    journal::record("Επισκευή MP3", std::mem::take(&mut self.ops));
                    let (rm, ch) = (std::mem::take(&mut self.removed), std::mem::take(&mut self.changed));
                    cx.refresh(rm, ch);
                }
            }
            cx.toast(self.summary.clone());
        }

        let busy = self.job.is_some();
        crate::ui::widgets::settings_card(ui, "repair", |ui| {
            let o = &mut cx.settings.repair;
            ui.label(RichText::new("Τι να διορθωθεί").strong().color(theme::ACCENT));
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.fix_text, "ελληνικά / λάθος κωδικοποίηση χαρακτήρων");
                ui.checkbox(&mut o.trim_junk, "σκουπίδια στην αρχή/τέλος");
                ui.checkbox(&mut o.fix_xing, "Xing/Info header (σωστή διάρκεια)");
                ui.checkbox(&mut o.add_info, "Info header και σε CBR αρχεία που δεν έχουν");
                ui.checkbox(&mut o.fix_cover, "κωδικοποίηση εξωφύλλου (Latin-1)");
                ui.checkbox(&mut o.fix_images, "επισκευή φθαρμένων εικόνων εξωφύλλου");
                ui.checkbox(&mut o.remove_broken_covers, "αφαίρεση εξωφύλλων που δεν διαβάζονται καθόλου");
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.strip_id3v1, "αφαίρεση ID3v1 (μεταφέρεται σε ID3v2 αν λείπει)");
                ui.checkbox(&mut o.strip_ape, "αφαίρεση APE tags");
                ui.checkbox(&mut o.strip_priv, "αφαίρεση PRIV/GEOB");
                ui.checkbox(&mut o.fix_ext, "σωστή κατάληξη σε αρχεία που δεν είναι MP3");
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Έκδοση ID3v2:");
                ui.radio_value(&mut o.version, TagVersion::V23, "2.3 (πιο συμβατή)");
                ui.radio_value(&mut o.version, TagVersion::V24, "2.4");
                ui.radio_value(&mut o.version, TagVersion::Keep, "όπως είναι");
            });
            theme::muted(ui, "Ο ήχος (τα MP3 frames) δεν αλλάζει ποτέ: μετά την επισκευή ελέγχεται ότι είναι πανομοιότυπος με το πρωτότυπο (hash). Πριν την αντικατάσταση το πρωτότυπο αντιγράφεται στον φάκελο backups της καραντίνας και η ενέργεια αναιρείται από το κουμπί Αναίρεση.");
        });
        ui.add_space(6.0);

        let mp3s: Vec<usize> = (0..cx.lib.tracks.len()).filter(|&i| cx.lib.tracks[i].ext == "mp3" || cx.lib.tracks[i].error.is_some()).collect();
        let nsel = mp3s.iter().filter(|&&i| *self.selected.get(&cx.lib.tracks[i].path).unwrap_or(&false)).count();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} MP3 αρχεία · {} επιλεγμένα", mp3s.len(), nsel));
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 φίλτρο…").desired_width(160.0));
            ui.checkbox(&mut self.only_problems, "μόνο με προβλήματα");
            if ui.add_enabled(!busy && !mp3s.is_empty(), theme::primary_btn("🔎 Διάγνωση όλων")).clicked() {
                self.start_scan(cx, &mp3s);
            }
            if ui.add_enabled(!busy, egui::Button::new("Όλα με προβλήματα")).clicked() {
                for &i in &mp3s {
                    let p = &cx.lib.tracks[i].path;
                    let bad = matches!(self.diag.get(p), Some(Ok(d)) if !d.is_ok());
                    self.selected.insert(p.clone(), bad);
                }
            }
            if let Some(job) = &self.job {
                if ui.add(theme::danger_btn("■ Διακοπή")).clicked() {
                    job.cancel.cancel();
                }
            } else if ui.add_enabled(nsel > 0, theme::go_btn(format!("🛠 Επισκευή ({nsel})"))).clicked() {
                self.confirm = true;
            }
        });
        if let Some(job) = &self.job {
            progress(ui, self.done, job.total, if job.mode == Mode::Scan { "Διάγνωση" } else { "Επισκευή" });
        } else if !self.summary.is_empty() {
            theme::muted(ui, &self.summary);
        }

        let f = self.filter.to_lowercase();
        let mut view: Vec<usize> = mp3s
            .into_iter()
            .filter(|&i| {
                let p = &cx.lib.tracks[i].path;
                (f.is_empty() || p.to_string_lossy().to_lowercase().contains(&f)) && (!self.only_problems || matches!(self.diag.get(p), Some(Ok(d)) if !d.is_ok()) || matches!(self.diag.get(p), Some(Err(_))))
            })
            .collect();
        self.sort.apply(&mut view, |i, c| {
            let t = &cx.lib.tracks[i];
            let d = self.diag.get(&t.path);
            match c {
                1 => crate::ui::widgets::Key::s(&t.path.display().to_string()),
                2 => crate::ui::widgets::Key::s(&match d { Some(Ok(x)) => x.info.clone(), _ => String::new() }),
                3 => crate::ui::widgets::Key::s(&match d { Some(Ok(x)) => x.issues.join(" "), Some(Err(e)) => e.to_string(), None => String::new() }),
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
            .column(Column::initial(320.0).at_least(200.0).clip(true))
            .column(Column::initial(230.0).clip(true))
            .column(Column::remainder().at_least(300.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["✔", "Αρχείο", "Πληροφορίες", "Προβλήματα / Αποτέλεσμα"].into_iter().enumerate() {
 h.col(|ui| {
 self.sort.header(ui, ci, t);
 });
 }
            })
            .body(|body| {
                body.rows(30.0, view.len(), |mut row| {
                    let t = &cx.lib.tracks[view[row.index()]];
                    row.col(|ui| {
                        let mut v = *self.selected.get(&t.path).unwrap_or(&false);
                        if ui.add_enabled(!busy, egui::Checkbox::without_text(&mut v)).changed() {
                            self.selected.insert(t.path.clone(), v);
                        }
                    });
                    row.col(|ui| {
                        ui.label(t.path.display().to_string());
                    });
                    row.col(|ui| match self.diag.get(&t.path) {
                        Some(Ok(d)) => {
                            ui.label(RichText::new(&d.info).color(theme::MUTED));
                        }
                        _ => {
                            ui.label(util::human_size(t.size));
                        }
                    });
                    row.col(|ui| {
                        if let Some((s, ok)) = self.status.get(&t.path) {
                            ui.label(RichText::new(s).color(if *ok { theme::OK } else { theme::DANGER }));
                        } else {
                            match self.diag.get(&t.path) {
                                Some(Ok(d)) if d.is_ok() => {
                                    ui.label(RichText::new("✔ εντάξει").color(theme::OK));
                                }
                                Some(Ok(d)) => {
                                    ui.label(RichText::new(d.issues.join(" · ")).color(theme::WARN));
                                }
                                Some(Err(e)) => {
                                    ui.label(RichText::new(format!("✘ {e}")).color(theme::DANGER));
                                }
                                None => {}
                            }
                        }
                    });
                
                    if let Some(c) = crate::ui::widgets::file_menu(&row.response(), &t.path, &self.ctx_sel, cx.actions) {
 self.pending_sel = Some(c);
 }
});
            });

        if self.confirm {
            egui::Window::new("Επισκευή MP3").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(cx.egui, |ui| {
                ui.label(format!("Θα επισκευαστούν {nsel} αρχεία."));
                ui.label("Κάθε αρχείο ξαναγράφεται σε προσωρινό αντίγραφο, ελέγχεται ότι ο ήχος είναι ίδιος και μετά αντικαθιστά το πρωτότυπο, που φυλάσσεται σε backup.");
                ui.horizontal(|ui| {
                    if ui.add(theme::go_btn("Έναρξη")).clicked() {
                        self.confirm = false;
                        self.start_fix(cx);
                    }
                    if ui.button("Άκυρο").clicked() {
                        self.confirm = false;
                    }
                });
            });
        }
    }

    fn start_scan(&mut self, cx: &mut TabCtx, idx: &[usize]) {
        let files: Vec<PathBuf> = idx.iter().map(|&i| cx.lib.tracks[i].path.clone()).collect();
        let o = cx.settings.repair.clone();
        let (cancel, (tx, rx), ctx, total) = (Cancel::new(), channel(), cx.egui.clone(), files.len());
        let c2 = cancel.clone();
        let threads = cx.settings.threads.max(1);
        self.diag.clear();
        self.status.clear();
        self.done = 0;
        self.summary.clear();
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool.install(|| {
                    files.par_iter().for_each_with(tx.clone(), |tx, p| {
                        crate::jobs::wait();
                        if c2.is_cancelled() {
                            return;
                        }
                        let r = std::panic::catch_unwind(|| repair::diagnose_cached(p, &o)).unwrap_or_else(|_| Err(anyhow::anyhow!("εσωτερικό σφάλμα")));
                        let _ = tx.send(Msg::Diag(p.clone(), r.map_err(|e| format!("{e:#}"))));
                        ctx.request_repaint();
                    });
                })
            }));
            let _ = tx.send(Msg::Finished);
            ctx.request_repaint();
        });
        self.job = Some(Job { rx, cancel, total, mode: Mode::Scan });
    }

    fn start_fix(&mut self, cx: &mut TabCtx) {
        let files: Vec<PathBuf> = cx.lib.tracks.iter().filter(|t| *self.selected.get(&t.path).unwrap_or(&false)).map(|t| t.path.clone()).collect();
        let o: RepairOptions = cx.settings.repair.clone();
        let bak = cx.settings.quarantine_root().join("repair-backups").join(util::now_stamp());
        let (cancel, (tx, rx), ctx, total) = (Cancel::new(), channel(), cx.egui.clone(), files.len());
        let c2 = cancel.clone();
        let threads = cx.settings.threads.max(1);
        self.status.clear();
        self.done = 0;
        self.summary.clear();
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool.install(|| {
                    files.par_iter().for_each_with(tx.clone(), |tx, p| {
                        crate::jobs::wait();
                        if c2.is_cancelled() {
                            let _ = tx.send(Msg::Fixed(p.clone(), Err("ακυρώθηκε".into())));
                            return;
                        }
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| repair::repair(p, &o, false, &bak))).unwrap_or_else(|_| Err(anyhow::anyhow!("εσωτερικό σφάλμα")));
                        let _ = tx.send(Msg::Fixed(p.clone(), r.map_err(|e| format!("{e:#}"))));
                        ctx.request_repaint();
                    });
                })
            }));
            let _ = tx.send(Msg::Finished);
            ctx.request_repaint();
        });
        self.job = Some(Job { rx, cancel, total, mode: Mode::Fix });
    }
}

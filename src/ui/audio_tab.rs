//! "Έλεγχος ήχου": integrity (decode errors, truncation, silence, clipping) and fake-bitrate detection.
use super::widgets::{card, progress};
use super::TabCtx;
use crate::audiocheck::{self, AudioReport};
use crate::journal::{self, Op};
use crate::theme;
use crate::util::{self, Cancel};
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

enum Msg {
    One(PathBuf, Result<AudioReport, String>),
    Finished,
}

struct Job {
    rx: Receiver<Msg>,
    cancel: Cancel,
    total: usize,
}

#[derive(Default)]
pub struct AudioTab {
    ctx_sel: Vec<PathBuf>,
    pending_sel: Option<crate::ui::widgets::SelCmd>,
    sort: crate::ui::widgets::Sort,
    results: HashMap<PathBuf, Result<AudioReport, String>>,
    selected: HashMap<PathBuf, bool>,
    job: Option<Job>,
    done: usize,
    only_problems: bool,
    only_fake: bool,
    filter: String,
    summary: String,
    confirm: bool,
}

impl AudioTab {
    pub fn on_refresh(&mut self, removed: &[PathBuf], changed: &[PathBuf]) {
        for r in removed {
            self.results.remove(r);
            self.selected.remove(r);
        }
        for r in changed {
            self.results.remove(r);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        let mut finished = false;
        if let Some(job) = &self.job {
            while let Ok(m) = job.rx.try_recv() {
                match m {
                    Msg::One(p, r) => {
                        self.done += 1;
                        let bad = match &r {
                            Ok(rep) => !rep.is_ok(),
                            Err(_) => true,
                        };
                        self.selected.insert(p.clone(), bad);
                        self.results.insert(p, r);
                    }
                    Msg::Finished => finished = true,
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if finished {
            self.job = None;
            let bad = self.results.values().filter(|r| !matches!(r, Ok(x) if x.is_ok())).count();
            let fake = self.results.values().filter(|r| matches!(r, Ok(x) if x.fake)).count();
            self.summary = format!("Ελέγχθηκαν {} αρχεία: {} με προβλήματα, {} ύποπτα για ψεύτικο bitrate.", self.results.len(), bad, fake);
            cx.toast(self.summary.clone());
        }

        let busy = self.job.is_some();
        crate::ui::widgets::settings_card(ui, "audio", |ui| {
            theme::muted(ui, "Αποκωδικοποιεί κάθε αρχείο ολόκληρο: εντοπίζει φθαρμένα ή κομμένα αρχεία, μεγάλη σιωπή, clipping και υπολογίζει το σημείο όπου κόβεται το φάσμα (π.χ. ένα «320 kbps» που κόβεται στα 16 kHz είναι στην πραγματικότητα ~128 kbps). Το «ψεύτικο» είναι ένδειξη, όχι απόδειξη — παλιές ηχογραφήσεις μπορεί να μην έχουν υψηλές συχνότητες. Τίποτα δεν αλλάζει στα αρχεία.");
        });
        ui.add_space(6.0);
        let f = self.filter.to_lowercase();
        let mut view: Vec<usize> = (0..cx.lib.tracks.len())
            .filter(|&i| {
                let t = &cx.lib.tracks[i];
                let r = self.results.get(&t.path);
                (f.is_empty() || t.path.to_string_lossy().to_lowercase().contains(&f))
                    && (!self.only_problems || matches!(r, Some(Err(_))) || matches!(r, Some(Ok(x)) if !x.is_ok()))
                    && (!self.only_fake || matches!(r, Some(Ok(x)) if x.fake))
            })
            .collect();
        self.sort.apply(&mut view, |i, c| {
            let t = &cx.lib.tracks[i];
            let r = self.results.get(&t.path);
            match c {
                1 => crate::ui::widgets::Key::s(&t.path.display().to_string()),
                2 => crate::ui::widgets::Key::n(Some(t.bitrate as f64)),
                3 => crate::ui::widgets::Key::n(match r { Some(Ok(x)) => x.cutoff_hz.map(|v| v as f64), _ => None }),
                4 => crate::ui::widgets::Key::s(&match r { Some(Ok(x)) => x.issues.join(" "), Some(Err(e)) => e.to_string(), None => String::new() }),
                _ => crate::ui::widgets::Key::N(0.0),
            }
        });
        let nsel = view.iter().filter(|&&i| *self.selected.get(&cx.lib.tracks[i].path).unwrap_or(&false)).count();
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 φίλτρο…").desired_width(170.0));
            ui.checkbox(&mut self.only_problems, "μόνο προβληματικά");
            ui.checkbox(&mut self.only_fake, "μόνο ύποπτα bitrate");
            if let Some(job) = &self.job {
                if ui.add(theme::danger_btn("■ Διακοπή")).clicked() {
                    job.cancel.cancel();
                }
            } else {
                if ui.add_enabled(!view.is_empty(), theme::primary_btn(format!("◉ Έλεγχος ({})", view.len()))).clicked() {
                    self.start(cx, &view);
                }
                if ui.add_enabled(nsel > 0, theme::danger_btn(format!("Καραντίνα επιλεγμένων ({nsel})"))).clicked() {
                    self.confirm = true;
                }
            }
            if ui.add_enabled(!busy, egui::Button::new("Επιλογή προβληματικών")).clicked() {
                for &i in &view {
                    let p = &cx.lib.tracks[i].path;
                    let bad = !matches!(self.results.get(p), Some(Ok(x)) if x.is_ok()) && self.results.contains_key(p);
                    self.selected.insert(p.clone(), bad);
                }
            }
        });
        if let Some(job) = &self.job {
            progress(ui, self.done, job.total, "Έλεγχος");
        } else if !self.summary.is_empty() {
            theme::muted(ui, &self.summary);
        }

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
            .column(Column::initial(300.0).at_least(160.0).clip(true))
            .column(Column::initial(215.0).at_least(44.0).clip(true))
            .column(Column::initial(100.0).at_least(44.0).clip(true))
            .column(Column::remainder().at_least(300.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["✔", "Αρχείο", "Μορφή", "Φάσμα έως", "Αποτέλεσμα"].into_iter().enumerate() {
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
                    row.col(|ui| {
                        ui.label(format!("{} · {} kbps · {}", t.ext.to_uppercase(), t.bitrate, util::fmt_duration(t.duration)));
                    });
                    let r = self.results.get(&t.path);
                    row.col(|ui| {
                        if let Some(Ok(x)) = r {
                            if let Some(c) = x.cutoff_hz {
                                ui.label(RichText::new(format!("{:.1} kHz", c / 1000.0)).color(if x.fake { theme::WARN } else { theme::TEXT_SOFT }));
                            }
                        }
                    });
                    row.col(|ui| match r {
                        Some(Ok(x)) if x.is_ok() => {
                            ui.label(RichText::new("✔ εντάξει").color(theme::OK));
                        }
                        Some(Ok(x)) => {
                            ui.label(RichText::new(x.issues.join(" · ")).color(theme::WARN));
                        }
                        Some(Err(e)) => {
                            ui.label(RichText::new(format!("✘ {e}")).color(theme::DANGER));
                        }
                        None => {}
                    });
                
                    if let Some(c) = crate::ui::widgets::file_menu(&row.response(), &t.path, &self.ctx_sel, cx.actions) {
 self.pending_sel = Some(c);
 }
});
            });

        if self.confirm {
            egui::Window::new("Καραντίνα").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(cx.egui, |ui| {
                ui.label(format!("{nsel} αρχεία θα μετακινηθούν στην καραντίνα (δεν διαγράφονται· αναιρείται)."));
                ui.horizontal(|ui| {
                    if ui.add(theme::danger_btn("Μετακίνηση")).clicked() {
                        self.confirm = false;
                        self.quarantine(cx);
                    }
                    if ui.button("Άκυρο").clicked() {
                        self.confirm = false;
                    }
                });
            });
        }
    }

    fn quarantine(&mut self, cx: &mut TabCtx) {
        let root = cx.settings.quarantine_root();
        let mut ops = vec![];
        let (mut removed, mut errs) = (vec![], 0);
        for t in &cx.lib.tracks {
            if *self.selected.get(&t.path).unwrap_or(&false) {
                match util::quarantine(&t.path, &root) {
                    Ok(dst) => {
                        ops.push(Op::Quarantine { orig: t.path.clone(), moved: dst });
                        removed.push(t.path.clone());
                    }
                    Err(_) => errs += 1,
                }
            }
        }
        journal::record("Καραντίνα (έλεγχος ήχου)", ops);
        cx.toast(format!("Μετακινήθηκαν {} αρχεία στην καραντίνα{}", removed.len(), if errs > 0 { format!(", {errs} σφάλματα") } else { String::new() }));
        cx.refresh(removed, vec![]);
    }

    fn start(&mut self, cx: &mut TabCtx, idx: &[usize]) {
        let files: Vec<crate::model::Track> = idx.iter().map(|&i| cx.lib.tracks[i].clone()).collect();
        let threads = (cx.settings.threads / 2).max(1);
        let (cancel, (tx, rx), ctx, total) = (Cancel::new(), channel(), cx.egui.clone(), files.len());
        let c2 = cancel.clone();
        self.results.retain(|p, _| !files.iter().any(|t| &t.path == p));
        self.done = 0;
        self.summary.clear();
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool.install(|| {
                    files.par_iter().for_each_with(tx.clone(), |tx, t| {
                        crate::jobs::wait();
                        if c2.is_cancelled() {
                            return;
                        }
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| audiocheck::check_cached(&t.path, t))).unwrap_or_else(|_| Err(anyhow::anyhow!("εσωτερικό σφάλμα")));
                        let _ = tx.send(Msg::One(t.path.clone(), r.map_err(|e| format!("{e:#}"))));
                        ctx.request_repaint();
                    });
                })
            }));
            let _ = tx.send(Msg::Finished);
            ctx.request_repaint();
        });
        self.job = Some(Job { rx, cancel, total });
    }
}

use super::widgets::{card, progress};
use super::TabCtx;
use crate::convert::{self, ConvertOptions, OutMode, Outcome, SourceAction};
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
    One(PathBuf, Outcome),
    Progress(PathBuf, f32),
    Finished,
}

struct Job {
    rx: Receiver<Msg>,
    cancel: Cancel,
    total: usize,
}

#[derive(Default)]
pub struct ConvertTab {
    ctx_sel: Vec<PathBuf>,
    pending_sel: Option<crate::ui::widgets::SelCmd>,
    sort: crate::ui::widgets::Sort,
    selected: HashMap<PathBuf, bool>,
    status: HashMap<PathBuf, (String, bool)>,
    job: Option<Job>,
    progress: HashMap<PathBuf, f32>,
    done: usize,
    removed: Vec<PathBuf>,
    created: Vec<PathBuf>,
    ops: Vec<Op>,
    filter: String,
    confirm: bool,
    summary: String,
    initialised: usize,
}

impl ConvertTab {
    pub fn on_refresh(&mut self, removed: &[PathBuf], _changed: &[PathBuf]) {
        for r in removed {
            self.selected.remove(r);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        // collect messages
        let mut finished = false;
        if let Some(job) = &self.job {
            while let Ok(m) = job.rx.try_recv() {
                match m {
                    Msg::One(p, out) => {
                        self.done += 1;
                        self.progress.remove(&p);
                        let (txt, ok) = match out {
                            Outcome::Done { out, damaged, source_handled, ops } => {
                                for s in &ops {
                                    self.ops.push(convert::journal_op(s, &out));
                                }
                                if source_handled {
                                    self.removed.push(p.clone());
                                }
                                self.ops.push(Op::Note { text: format!("MP3 320: {} → {}", p.display(), out.display()) });
                                self.created.push(out.clone());
                                (format!("✔ {}{}", out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), if damaged { " (η πηγή είχε φθορές — η πηγή διατηρήθηκε)" } else { "" }), !damaged)
                            }
                            Outcome::Skipped(r) => (format!("↷ {r}"), true),
                            Outcome::Failed(e) => (format!("✘ {e}"), false),
                        };
                        self.status.insert(p, (txt, ok));
                    }
                    Msg::Progress(p, f) => {
                        self.progress.insert(p, f);
                    }
                    Msg::Finished => finished = true,
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if finished {
            let ok = self.status.values().filter(|s| s.0.starts_with('✔')).count();
            let bad = self.status.values().filter(|s| s.0.starts_with('✘')).count();
            self.summary = format!("Ολοκληρώθηκε: {ok} μετατροπές, {bad} σφάλματα.");
            journal::record("Μετατροπή σε MP3 320", std::mem::take(&mut self.ops));
            let removed = std::mem::take(&mut self.removed);
            let created = std::mem::take(&mut self.created);
            cx.toast(self.summary.clone());
            cx.refresh(removed, created);
            self.job = None;
        }

        // default selection: every convertible file
        if self.initialised != cx.lib.len() {
            self.initialised = cx.lib.len();
            for t in &cx.lib.tracks {
                if convert::is_convertible(&t.ext, &cx.settings.convert) {
                    self.selected.entry(t.path.clone()).or_insert(true);
                }
            }
        }

        let busy = self.job.is_some();
        crate::ui::widgets::settings_card(ui, "convert", |ui| {
            let o = &mut cx.settings.convert;
            ui.label(RichText::new("MP3 · 320 kbps CBR · LAME (ποιότητα 0)").strong().color(theme::ACCENT));
            ui.horizontal_wrapped(|ui| {
                ui.label("Προορισμός:");
                ui.radio_value(&mut o.out_mode, OutMode::SameFolder, "δίπλα στο αρχείο");
                ui.radio_value(&mut o.out_mode, OutMode::Subfolder, "σε υποφάκελο");
                if o.out_mode == OutMode::Subfolder {
                    ui.add(egui::TextEdit::singleline(&mut o.subfolder).desired_width(110.0));
                }
                ui.radio_value(&mut o.out_mode, OutMode::Mirror, "σε άλλο φάκελο (ίδια δομή)");
                ui.radio_value(&mut o.out_mode, OutMode::Flat, "σε άλλο φάκελο (χωρίς δομή)");
                if matches!(o.out_mode, OutMode::Mirror | OutMode::Flat) {
                    let t = o.out_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "(επιλογή…)".into());
                    if ui.button(t).clicked() {
                        if let Some(d) = rfd::FileDialog::new().pick_folder() {
                            o.out_dir = Some(d);
                        }
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Μετά τη μετατροπή η αρχική:");
                ui.radio_value(&mut o.source, SourceAction::Keep, "μένει");
                ui.radio_value(&mut o.source, SourceAction::Quarantine, "καραντίνα");
                ui.radio_value(&mut o.source, SourceAction::Recycle, "κάδος ανακύκλωσης");
                theme::muted(ui, "(αγγίζεται μόνο αν το MP3 επαληθευτεί και η πηγή αποκωδικοποιήθηκε χωρίς σφάλματα)");
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.copy_tags, "μεταφορά tags & εξωφύλλου");
                ui.checkbox(&mut o.id3v23, "ID3v2.3 (μέγιστη συμβατότητα)");
                ui.checkbox(&mut o.skip_existing, "παράλειψη αν υπάρχει ήδη το MP3");
                ui.checkbox(&mut o.include_mp3, "και τα .mp3 (επανακωδικοποίηση)");
                ui.label("παράλληλα:");
                ui.add(egui::DragValue::new(&mut o.parallel).range(1..=8));
            });
            theme::muted(ui, "Η έξοδος γράφεται πρώτα ως «.~part.mp3», ελέγχεται (αποκωδικοποίηση, διάρκεια, tags) και μετά μετονομάζεται. Δεν αντικαθίσταται ποτέ υπάρχον αρχείο. WMA/Opus/APE δεν υποστηρίζονται.");
        });
        ui.add_space(6.0);

        let opts = cx.settings.convert.clone();
        let convertible: Vec<usize> = (0..cx.lib.tracks.len()).filter(|&i| convert::is_convertible(&cx.lib.tracks[i].ext, &opts)).collect();
        let nsel = convertible.iter().filter(|&&i| *self.selected.get(&cx.lib.tracks[i].path).unwrap_or(&false)).count();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} αρχεία προς μετατροπή · {} επιλεγμένα", convertible.len(), nsel));
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 φίλτρο…").desired_width(180.0));
            if ui.button("Όλα").clicked() {
                for &i in &convertible {
                    self.selected.insert(cx.lib.tracks[i].path.clone(), true);
                }
            }
            if ui.button("Κανένα").clicked() {
                for &i in &convertible {
                    self.selected.insert(cx.lib.tracks[i].path.clone(), false);
                }
            }
            if let Some(job) = &self.job {
                if ui.add(theme::danger_btn("■ Διακοπή")).clicked() {
                    job.cancel.cancel();
                }
            } else if ui.add_enabled(nsel > 0 && !busy, theme::go_btn(format!("▶ Μετατροπή ({nsel})"))).clicked() {
                self.confirm = true;
            }
        });
        if let Some(job) = &self.job {
            progress(ui, self.done, job.total, "Μετατροπή");
        } else if !self.summary.is_empty() {
            theme::muted(ui, &self.summary);
        }

        let f = self.filter.to_lowercase();
        let mut view: Vec<usize> = convertible.into_iter().filter(|&i| f.is_empty() || cx.lib.tracks[i].path.to_string_lossy().to_lowercase().contains(&f)).collect();
        self.sort.apply(&mut view, |i, c| {
            let t = &cx.lib.tracks[i];
            match c {
                1 => crate::ui::widgets::Key::s(&t.path.display().to_string()),
                2 => crate::ui::widgets::Key::s(&t.ext),
                3 => crate::ui::widgets::Key::n(Some(t.size as f64)),
                4 => crate::ui::widgets::Key::n(Some(t.duration as f64)),
                5 => crate::ui::widgets::Key::s(self.status.get(&t.path).map(|x| x.0.as_str()).unwrap_or("")),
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
            .column(Column::remainder().at_least(260.0).clip(true))
            .column(Column::initial(70.0).at_least(44.0).clip(true))
            .column(Column::initial(96.0).at_least(44.0).clip(true))
            .column(Column::initial(96.0).at_least(44.0).clip(true))
            .column(Column::remainder().at_least(200.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["✔", "Αρχείο", "Τύπος", "Μέγεθος", "Διάρκεια", "Κατάσταση"].into_iter().enumerate() {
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
                        ui.label(t.ext.to_uppercase());
                    });
                    row.col(|ui| {
                        ui.label(util::human_size(t.size));
                    });
                    row.col(|ui| {
                        ui.label(util::fmt_duration(t.duration));
                    });
                    row.col(|ui| {
                        if let Some(f) = self.progress.get(&t.path) {
                            ui.add(egui::ProgressBar::new(*f).desired_width(ui.available_width().min(260.0)).text(format!("{:.0}%", f * 100.0)).fill(theme::GREEN).animate(true));
                        } else if let Some((s, ok)) = self.status.get(&t.path) {
                            ui.label(RichText::new(s).color(if *ok { theme::OK } else { theme::DANGER }));
                        }
                    });
                
                    if let Some(c) = crate::ui::widgets::file_menu(&row.response(), &t.path, &self.ctx_sel, cx.actions) {
 self.pending_sel = Some(c);
 }
});
            });

        if self.confirm {
            egui::Window::new("Μετατροπή σε MP3 320").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(cx.egui, |ui| {
                ui.label(format!("Θα μετατραπούν {nsel} αρχεία."));
                match opts.source {
                    SourceAction::Keep => ui.label("Τα αρχικά αρχεία δεν αγγίζονται."),
                    SourceAction::Quarantine => ui.label("Τα αρχικά θα πάνε στην καραντίνα (αναιρείται) μετά την επαλήθευση."),
                    SourceAction::Recycle => ui.label("Τα αρχικά θα σταλούν στον κάδο ανακύκλωσης μετά την επαλήθευση."),
                };
                ui.horizontal(|ui| {
                    if ui.add(theme::go_btn("Έναρξη")).clicked() {
                        self.confirm = false;
                        self.start(cx);
                    }
                    if ui.button("Άκυρο").clicked() {
                        self.confirm = false;
                    }
                });
            });
        }
    }

    fn start(&mut self, cx: &mut TabCtx) {
        if matches!(cx.settings.convert.out_mode, OutMode::Mirror | OutMode::Flat) && cx.settings.convert.out_dir.is_none() {
            cx.toast("Διάλεξε πρώτα τον φάκελο προορισμού.");
            return;
        }
        let files: Vec<PathBuf> = cx.lib.tracks.iter().filter(|t| *self.selected.get(&t.path).unwrap_or(&false) && convert::is_convertible(&t.ext, &cx.settings.convert)).map(|t| t.path.clone()).collect();
        let (mut opts, roots, qroot) = (cx.settings.convert.clone(), cx.settings.folders.clone(), cx.settings.quarantine_root());
        {
            let mut seen: HashMap<String, usize> = HashMap::new();
            for p in &files {
                if let Some(s) = p.file_stem() {
                    *seen.entry(s.to_string_lossy().to_lowercase()).or_default() += 1;
                }
            }
            opts.dup_names = seen.into_iter().filter(|(_, n)| *n > 1).map(|(k, _)| k).collect();
        }
        let cancel = Cancel::new();
        let (tx, rx) = channel();
        let (c2, ctx, total) = (cancel.clone(), cx.egui.clone(), files.len());
        self.status.clear();
        self.progress.clear();
        convert::reset_claims();
        self.done = 0;
        self.summary.clear();
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(opts.parallel.clamp(1, 8)).build().unwrap();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pool.install(|| {
                files.par_iter().for_each_with(tx.clone(), |tx, p| {
                    crate::jobs::wait();
                    if c2.is_cancelled() {
                        let _ = tx.send(Msg::One(p.clone(), Outcome::Skipped("ακυρώθηκε".into())));
                        return;
                    }
                    let _ = tx.send(Msg::Progress(p.clone(), 0.0));
                    let (ptx, pp, pctx) = (tx.clone(), p.clone(), ctx.clone());
                    let last = std::sync::Mutex::new(std::time::Instant::now());
                    let report = move |f: f32| {
                        let mut l = last.lock().unwrap();
                        if f < 0.99 && l.elapsed().as_millis() < 80 {
                            return;
                        }
                        *l = std::time::Instant::now();
                        let _ = ptx.send(Msg::Progress(pp.clone(), f));
                        pctx.request_repaint();
                    };
                    let out = convert::convert_one(p, &roots, &opts, &qroot, &c2, &report);
                    let _ = tx.send(Msg::One(p.clone(), out));
                    ctx.request_repaint();
                });
            })));
            let _ = tx.send(Msg::Finished);
            ctx.request_repaint();
        });
        self.job = Some(Job { rx, cancel, total });
    }
}

use super::widgets::{card, progress};
use super::TabCtx;
use crate::rename::{self, PlanItem, RenameOptions, Status};
use crate::textfix::CaseMode;
use crate::theme;
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

struct Job {
    rx: Receiver<rename::ApplyReport>,
    prog: Arc<AtomicUsize>,
    total: usize,
}

#[derive(Default)]
pub struct RenameTab {
    ctx_sel: Vec<PathBuf>,
    pending_sel: Option<crate::ui::widgets::SelCmd>,
    sort: crate::ui::widgets::Sort,
    plan: Vec<PlanItem>,
    key: String,
    lib_len: usize,
    dirty: bool,
    manual: HashMap<PathBuf, String>,
    filter: String,
    only_changes: bool,
    confirm: bool,
    job: Option<Job>,
    message: String,
}

fn status_color(s: Status) -> egui::Color32 {
    match s {
        Status::Ready => theme::OK,
        Status::Same => theme::DIM,
        _ => theme::DANGER,
    }
}

impl RenameTab {
    pub fn on_refresh(&mut self, _removed: &[PathBuf], _changed: &[PathBuf]) {
        self.dirty = true;
    }

    fn rebuild(&mut self, cx: &TabCtx) {
        let tracks: Vec<&crate::model::Track> = cx.lib.tracks.iter().collect();
        let mut plan = rename::build_plan(&tracks, &cx.settings.rename);
        for it in plan.iter_mut() {
            if let Some(m) = self.manual.get(&it.path) {
                it.new_stem = m.clone();
                it.manual = true;
            }
        }
        rename::finalize(&mut plan);
        // sensible default: everything ready is checked
        for it in plan.iter_mut() {
            it.checked = it.status == Status::Ready || (it.tag_change && it.status == Status::Same);
        }
        self.plan = plan;
        self.dirty = false;
    }

    fn options_ui(ui: &mut egui::Ui, o: &mut RenameOptions) {
        crate::ui::widgets::settings_card(ui, "rename", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Μορφή ονόματος:").strong());
                egui::ComboBox::from_id_salt("rn_preset").selected_text("πρότυπα…").show_ui(ui, |ui| {
                    for p in rename::PRESETS {
                        if ui.selectable_label(o.pattern == *p, *p).clicked() {
                            o.pattern = p.to_string();
                        }
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut o.pattern).desired_width(380.0));
                let (ia, it) = (o.pattern.find("{artist}"), o.pattern.find("{title}"));
                if let (Some(a), Some(t)) = (ia, it) {
                    ui.label(RichText::new("Σειρά:").strong());
                    if ui.radio(a < t, "Artist - Title").clicked() && a > t {
                        o.pattern = swap_artist_title(&o.pattern);
                    }
                    if ui.radio(a > t, "Title - Artist").clicked() && a < t {
                        o.pattern = swap_artist_title(&o.pattern);
                    }
                }
                theme::muted(ui, "πεδία: {track} {title} {artist} {album} {albumartist} {disc} {year} {genre}");
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("Κεφαλαία/πεζά:");
                egui::ComboBox::from_id_salt("rn_case").selected_text(o.clean.case_mode.label()).show_ui(ui, |ui| {
                    for m in CaseMode::ALL {
                        ui.selectable_value(&mut o.clean.case_mode, m, m.label());
                    }
                });
                ui.checkbox(&mut o.clean.small_words, "μικρές λέξεις (of, the, και…) πεζά");
                ui.label("Ακρωνύμια:");
                ui.add(egui::TextEdit::singleline(&mut o.clean.acronyms).desired_width(260.0));
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.clean.strip_numbering, "αφαίρεση αρίθμησης (01. / 1) / Track 05)");
                ui.checkbox(&mut o.clean.strip_copy, "αφαίρεση «(1)», «- Copy»");
                ui.checkbox(&mut o.clean.fix_spaces, "σωστά κενά & παύλες");
                ui.checkbox(&mut o.clean.fix_punct, "σημεία στίξης");
                ui.checkbox(&mut o.clean.underscores, "_ → κενό");
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.clean.remove_junk, "σκουπίδια (Official Video, [HD], 320kbps…)");
                ui.checkbox(&mut o.clean.remove_urls, "URL / sites");
                ui.checkbox(&mut o.clean.remove_emoji, "emoji");
                ui.checkbox(&mut o.clean.unicode_fix, "διόρθωση Unicode / mojibake");
                ui.checkbox(&mut o.clean.normalize_feat, "feat. ομοιόμορφα");
                ui.checkbox(&mut o.clean.balance_parens, "ισορροπία παρενθέσεων");
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.clean.remove_original_mix, "αφαίρεση «(Original Mix)»");
                ui.checkbox(&mut o.clean.remove_remastered, "αφαίρεση «Remastered»");
                ui.checkbox(&mut o.use_filename, "συμπλήρωση από όνομα αρχείου όταν λείπουν tags");
                ui.checkbox(&mut o.prefer_filename, "προτεραιότητα στο όνομα αρχείου");
                ui.checkbox(&mut o.lower_ext, "επέκταση πεζά");
                ui.label("ψηφία αρίθμησης:");
                ui.add(egui::DragValue::new(&mut o.pad).range(1..=4));
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.cut_mode, "✂ Κόψιμο χαρακτήρων από το όνομα αρχείου (αντί για πρότυπο)");
                if o.cut_mode {
                    ui.checkbox(&mut o.cut_number, "αφαίρεση αρχικού αριθμού (01 / 01 - / 1.)");
                    ui.label("από την αρχή:");
                    ui.add(egui::DragValue::new(&mut o.cut_start).range(0..=60));
                    ui.label("από το τέλος:");
                    ui.add(egui::DragValue::new(&mut o.cut_end).range(0..=60));
                    ui.label("χαρακτήρες");
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.write_tags, "γράψε και τα καθαρισμένα Τίτλος/Καλλιτέχνης/Άλμπουμ στα tags (με επαλήθευση)");
            });
        });
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        // finished job?
        if let Some(job) = &self.job {
            if let Ok(rep) = job.rx.try_recv() {
                self.message = format!("Μετονομάστηκαν {} αρχεία, tags: {}, σφάλματα: {}", rep.renamed, rep.tagged, rep.errors.len());
                if !rep.errors.is_empty() {
                    self.message.push_str(&format!(" — π.χ. {}", rep.errors.iter().take(3).cloned().collect::<Vec<_>>().join(" | ")));
                }
                cx.toast(self.message.clone());
                let mut changed = rep.changed.clone();
                changed.sort();
                changed.dedup();
                cx.refresh(rep.removed, changed);
                self.manual.clear();
                self.job = None;
                self.dirty = true;
            } else {
                cx.egui.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }

        let key = serde_json::to_string(&cx.settings.rename).unwrap_or_default();
        if self.job.is_none() && (self.dirty || key != self.key || cx.lib.len() != self.lib_len) {
            if key != self.key {
                self.manual.clear();
            }
            self.key = key;
            self.lib_len = cx.lib.len();
            self.rebuild(cx);
        }

        Self::options_ui(ui, &mut cx.settings.rename);
        ui.add_space(6.0);

        if cx.lib.is_empty() {
            theme::muted(ui, "Πρόσθεσε φακέλους και πάτα «Σάρωση».");
            return;
        }

        let ready = self.plan.iter().filter(|i| i.checked).count();
        let conflicts = self.plan.iter().filter(|i| matches!(i.status, Status::DupInBatch | Status::Exists | Status::Empty | Status::Missing)).count();
        let changes = self.plan.iter().filter(|i| i.status == Status::Ready).count();
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{} αρχεία · {} αλλαγές · {} επιλεγμένα · {} συγκρούσεις", self.plan.len(), changes, ready, conflicts));
            ui.separator();
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 φίλτρο…").desired_width(200.0));
            ui.checkbox(&mut self.only_changes, "μόνο όσα αλλάζουν");
            if ui.button("Όλα").clicked() {
                for it in self.plan.iter_mut() {
                    it.checked = it.status == Status::Ready;
                }
            }
            if ui.button("Κανένα").clicked() {
                for it in self.plan.iter_mut() {
                    it.checked = false;
                }
            }
            let busy = self.job.is_some();
            if ui.add_enabled(!busy && ready > 0, theme::go_btn(format!("▶ Εφαρμογή ({ready})"))).clicked() {
                self.confirm = true;
            }
        });
        if let Some(job) = &self.job {
            progress(ui, job.prog.load(Ordering::Relaxed), job.total, "Μετονομασία");
        }
        if !self.message.is_empty() {
            theme::muted(ui, &self.message);
        }
        ui.add_space(4.0);

        let f = self.filter.to_lowercase();
        let mut view: Vec<usize> = (0..self.plan.len())
            .filter(|&i| {
                let it = &self.plan[i];
                (!self.only_changes || it.status != Status::Same || it.tag_change)
                    && (f.is_empty() || it.old_name.to_lowercase().contains(&f) || it.new_stem.to_lowercase().contains(&f))
            })
            .collect();
        self.sort.apply(&mut view, |i, c| {
            let it = &self.plan[i];
            match c {
                1 => crate::ui::widgets::Key::s(&it.old_name),
                2 => crate::ui::widgets::Key::s(&it.new_stem),
                3 => crate::ui::widgets::Key::s(&it.fields.artist),
                4 => crate::ui::widgets::Key::s(&it.fields.title),
                5 => crate::ui::widgets::Key::s(it.status.label()),
                _ => crate::ui::widgets::Key::N(0.0),
            }
        });

        let mut edited = false;
        let h = ui.available_height().max(200.0);
        if let Some(c) = self.pending_sel.take() {
            for &i in &view {
                let it = &mut self.plan[i];
                if it.status == Status::Ready || (it.tag_change && it.status == Status::Same) {
                    it.checked = match c { crate::ui::widgets::SelCmd::All => true, crate::ui::widgets::SelCmd::None => false, crate::ui::widgets::SelCmd::Invert => !it.checked };
                }
            }
        }
        if cx.egui.input(|i| i.pointer.secondary_clicked()) {
            self.ctx_sel = self.plan.iter().filter(|i| i.checked).map(|i| i.path.clone()).collect();
        }
        TableBuilder::new(ui)
            .sense(egui::Sense::click())
            .striped(true)
            .resizable(true)
            .max_scroll_height(h)
            .column(Column::exact(28.0))
            .column(Column::remainder().at_least(220.0).clip(true))
            .column(Column::remainder().at_least(260.0).clip(true))
            .column(Column::initial(140.0).at_least(44.0).clip(true))
            .column(Column::initial(150.0).at_least(44.0).clip(true))
            .column(Column::initial(110.0).at_least(44.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["✔", "Τρέχον όνομα", "Νέο όνομα (επεξεργάσιμο)", "Καλλιτέχνης", "Τίτλος", "Κατάσταση"].into_iter().enumerate() {
 h.col(|ui| {
 self.sort.header(ui, ci, t);
 });
 }
            })
            .body(|body| {
                body.rows(30.0, view.len(), |mut row| {
                    let idx = view[row.index()];
                    let it = &mut self.plan[idx];
                    row.col(|ui| {
                        let ok = it.status == Status::Ready || (it.tag_change && it.status == Status::Same);
                        ui.add_enabled(ok, egui::Checkbox::without_text(&mut it.checked));
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&it.old_name).color(theme::MUTED)).on_hover_text(it.path.display().to_string());
                    });
                    row.col(|ui| {
                        let mut s = it.new_stem.clone();
                        let r = ui.add(egui::TextEdit::singleline(&mut s).desired_width(f32::INFINITY).text_color(if it.manual { theme::WARN } else { theme::TEXT }));
                        if r.changed() {
                            it.new_stem = s;
                            it.manual = true;
                            edited = true;
                        }
                        if r.lost_focus() && it.manual {
                            it.new_stem = crate::textfix::sanitize_stem(&it.new_stem);
                            self.manual.insert(it.path.clone(), it.new_stem.clone());
                            edited = true;
                        }
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&it.fields.artist).color(if it.from_filename { theme::WARN } else { theme::TEXT }));
                    });
                    row.col(|ui| {
                        ui.label(&it.fields.title);
                    });
                    row.col(|ui| {
                        let mut t = it.status.label().to_string();
                        if it.tag_change {
                            t.push_str(" +tags");
                        }
                        ui.label(RichText::new(t).color(status_color(it.status)));
                    });
                
                    if let Some(c) = crate::ui::widgets::file_menu(&row.response(), &it.path, &self.ctx_sel, cx.actions) {
 self.pending_sel = Some(c);
 }
});
            });
        if edited {
            let checked: Vec<bool> = self.plan.iter().map(|i| i.checked).collect();
            rename::finalize(&mut self.plan);
            for (it, c) in self.plan.iter_mut().zip(checked) {
                if it.status == Status::Ready {
                    it.checked = c || it.manual;
                }
            }
        }

        if self.confirm {
            let n = self.plan.iter().filter(|i| i.checked).count();
            egui::Window::new("Έγκριση μετονομασίας").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(cx.egui, |ui| {
                ui.label(format!("Θα μετονομαστούν {n} αρχεία."));
                for it in self.plan.iter().filter(|i| i.checked && i.status == Status::Ready).take(6) {
                    ui.label(RichText::new(format!("{}\n   → {}", it.old_name, it.new_name())).color(theme::MUTED));
                }
                if n > 6 {
                    ui.label(format!("… και άλλα {}", n - 6));
                }
                theme::muted(ui, "Δεν αντικαθίσταται κανένα αρχείο. Η ενέργεια καταγράφεται και αναιρείται από το «Αναίρεση».");
                ui.horizontal(|ui| {
                    if ui.add(theme::go_btn("Συνέχεια")).clicked() {
                        self.confirm = false;
                        let items: Vec<PlanItem> = self.plan.iter().filter(|i| i.checked).cloned().collect();
                        let opts = cx.settings.rename.clone();
                        let keep_bak = cx.settings.keep_bak;
                        let prog = Arc::new(AtomicUsize::new(0));
                        let p2 = prog.clone();
                        let (tx, rx) = channel();
                        let total = items.len();
                        let ctx = cx.egui.clone();
                        std::thread::spawn(move || {
                            let rep = rename::apply(&items, &opts, keep_bak, &|d, _| {
                                crate::jobs::wait();
                                p2.store(d, Ordering::Relaxed);
                            });
                            let _ = tx.send(rep);
                            ctx.request_repaint();
                        });
                        self.job = Some(Job { rx, prog, total });
                    }
                    if ui.button("Άκυρο").clicked() {
                        self.confirm = false;
                    }
                });
            });
        }
    }
}

/// Swaps the `{artist}` and `{title}` fields of a name pattern.
fn swap_artist_title(p: &str) -> String {
    p.replace("{artist}", "\u{0}A").replace("{title}", "{artist}").replace("\u{0}A", "{title}")
}

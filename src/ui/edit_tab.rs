//! "Επεξεργασία tags": bulk tag tools with preview (see `edit.rs`). Writes go through `tags::safe_edit`.
use super::widgets::{card, progress};
use super::TabCtx;
use crate::edit::{self, CaseTool, Change, Field, KeyFmt, ToolKind};
use crate::journal::{self, Op};
use crate::tags::{self, EditSpec};
use crate::theme;
use crate::util::{self, Cancel};
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

enum Msg {
    Prev(PathBuf, Result<Option<Change>, String>),
    PrevDone,
    One(PathBuf, Result<(Vec<Op>, PathBuf), String>),
    Finished,
}

struct Job {
    rx: Receiver<Msg>,
    cancel: Cancel,
    total: usize,
}

struct PJob {
    rx: Receiver<Msg>,
    cancel: Cancel,
    total: usize,
    done: usize,
    errors: usize,
}

struct Row {
    path: PathBuf,
    change: Change,
    checked: bool,
}

#[derive(Default)]
pub struct EditTab {
    ctx_sel: Vec<PathBuf>,
    pending_sel: Option<crate::ui::widgets::SelCmd>,
    sort: crate::ui::widgets::Sort,
    rows: Vec<Row>,
    previewed: bool,
    filter: String,
    job: Option<Job>,
    pjob: Option<PJob>,
    done: usize,
    status: HashMap<PathBuf, (String, bool)>,
    ops: Vec<Op>,
    removed: Vec<PathBuf>,
    changed: Vec<PathBuf>,
    summary: String,
    confirm: bool,
}

fn apply_one(path: &PathBuf, ch: &Change, keep_bak: bool) -> Result<(Vec<Op>, PathBuf), String> {
    let mut ops = vec![];
    let mut cur = path.clone();
    if !ch.fields.is_empty() {
        let keys: Vec<_> = ch.fields.iter().map(|(f, ..)| f.item_key()).collect();
        let old = tags::read_values(path, &keys).map_err(|e| format!("{e:#}"))?;
        let mut spec = EditSpec::keys(&keys);
        spec.keep_bak = keep_bak;
        tags::safe_edit(path, &spec, |tf| {
            for (f, _, new) in &ch.fields {
                if *f == Field::Genre {
                    let g: Vec<String> = new.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    tags::set_genres(tf, &g);
                } else {
                    tags::set_text(tf, f.item_key(), new);
                }
            }
            Ok(())
        })
        .map_err(|e| format!("{e:#}"))?;
        ops.push(Op::Tags { path: path.clone(), old });
    }
    if let Some(name) = &ch.rename {
        let dst = util::unique_path(&path.with_file_name(name));
        util::move_file(path, &dst).map_err(|e| format!("{e:#}"))?;
        ops.push(Op::Rename { from: path.clone(), to: dst.clone() });
        cur = dst;
    }
    Ok((ops, cur))
}

impl EditTab {
    pub fn on_refresh(&mut self, removed: &[PathBuf], changed: &[PathBuf]) {
        let gone: std::collections::HashSet<&PathBuf> = removed.iter().chain(changed.iter()).collect();
        if !gone.is_empty() && self.job.is_none() {
            self.rows.retain(|r| !gone.contains(&r.path));
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        let mut finished = false;
        if let Some(job) = &self.job {
            while let Ok(m) = job.rx.try_recv() {
                match m {
                    Msg::One(p, r) => {
                        self.done += 1;
                        match r {
                            Ok((ops, newp)) => {
                                if newp != p {
                                    self.removed.push(p.clone());
                                }
                                self.changed.push(newp);
                                self.ops.extend(ops);
                                self.status.insert(p, ("✔ γράφτηκε".into(), true));
                            }
                            Err(e) => {
                                self.status.insert(p, (format!("✘ {e}"), false));
                            }
                        }
                    }
                    Msg::Finished => finished = true,
                    Msg::Prev(..) | Msg::PrevDone => {}
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(150));
        }
        if finished {
            self.job = None;
            let ok = self.status.values().filter(|s| s.1).count();
            let bad = self.status.len() - ok;
            self.summary = format!("Ολοκληρώθηκε: {ok} αρχεία, {bad} σφάλματα.");
            journal::record("Επεξεργασία tags", std::mem::take(&mut self.ops));
            let (rm, ch) = (std::mem::take(&mut self.removed), std::mem::take(&mut self.changed));
            self.rows.retain(|r| !self.status.get(&r.path).map(|s| s.1).unwrap_or(false));
            cx.toast(self.summary.clone());
            cx.refresh(rm, ch);
        }

        let mut pdone = false;
        if let Some(pj) = &mut self.pjob {
            while let Ok(m) = pj.rx.try_recv() {
                match m {
                    Msg::Prev(p, r) => {
                        pj.done += 1;
                        match r {
                            Ok(Some(c)) => self.rows.push(Row { path: p, change: c, checked: true }),
                            Ok(None) => {}
                            Err(_) => pj.errors += 1,
                        }
                    }
                    Msg::PrevDone => pdone = true,
                    _ => {}
                }
            }
            cx.egui.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if pdone {
            if let Some(pj) = self.pjob.take() {
                self.summary = format!("Αναζήτηση τελείωσε: {} προτάσεις, {} αδύνατες αναζητήσεις (δίκτυο).", self.rows.len(), pj.errors);
            }
        }
        let busy = self.job.is_some() || self.pjob.is_some();
        let mut do_preview = false;
        crate::ui::widgets::settings_card(ui, "edit", |ui| {
            let s = &mut cx.settings.edit;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Εργαλείο:").strong().color(theme::ACCENT));
                egui::ComboBox::from_id_salt("edit_tool").width(360.0).selected_text(s.kind.label()).show_ui(ui, |ui| {
                    for k in ToolKind::ALL {
                        ui.selectable_value(&mut s.kind, k, k.label());
                    }
                });
            });
            let field_combo = |ui: &mut egui::Ui, f: &mut Field, id: &str| {
                egui::ComboBox::from_id_salt(id).selected_text(f.label()).show_ui(ui, |ui| {
                    for x in Field::ALL {
                        ui.selectable_value(f, x, x.label());
                    }
                });
            };
            match s.kind {
                ToolKind::FromFilename => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Μοτίβο ονόματος αρχείου:");
                        ui.add(egui::TextEdit::singleline(&mut s.pattern).desired_width(300.0));
                        ui.checkbox(&mut s.only_empty, "μόνο κενά πεδία");
                    });
                    theme::muted(ui, "Πεδία: {artist} {title} {album} {albumartist} {genre} {year} {track} {disc} {bpm} {key}. Π.χ. «{track} - {artist} - {title}».");
                }
                ToolKind::RenameFromTags => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Νέο όνομα:");
                        ui.add(egui::TextEdit::singleline(&mut s.pattern).desired_width(300.0));
                    });
                    theme::muted(ui, "Ίδια πεδία με πάνω ({track} γράφεται 01, 02…). Αρχεία όπου λείπει κάποιο πεδίο παραλείπονται. Δεν αντικαθίσταται ποτέ υπάρχον αρχείο.");
                }
                ToolKind::Online => {
                    theme::muted(ui, "Για αρχεία με artist+title όπου λείπει άλμπουμ, έτος ή track. Ψάχνει στο MusicBrainz (1 αίτημα/δευτ.) και προτείνει ΜΟΝΟ τα κενά πεδία — τίποτα υπάρχον δεν αντικαθίσταται. Έλεγξε την προεπισκόπηση πριν εφαρμόσεις· η αντιστοίχιση γίνεται με κείμενο, όχι με αποτύπωμα ήχου.");
                }
                ToolKind::Fingerprint => {
                    theme::muted(ui, "Αναγνωρίζει το κομμάτι από τον ΗΧΟ (fingerprint Chromaprint → AcoustID), ανεξάρτητα από όνομα αρχείου και tags. Συμπληρώνει καλλιτέχνη (όταν λείπει ή είναι «Various Artists»), τίτλο και άλμπουμ (όταν λείπουν) μόνο όταν η βεβαιότητα είναι ≥ 85%. Με απενεργοποιημένο «μόνο κενά» αντικαθιστά καλλιτέχνη και τίτλο σε όλα τα αρχεία. Θέλει ίντερνετ και το API key των Ρυθμίσεων· οι απαντήσεις αποθηκεύονται, άρα η δεύτερη φορά είναι άμεση.");
                    ui.checkbox(&mut cx.settings.edit.only_empty, "μόνο κενά / Various Artists");
                }
                ToolKind::FindArtist => {
                    theme::muted(ui, "Για αρχεία όπου ο καλλιτέχνης είναι «Various Artists» (ή κενός) και υπάρχουν τίτλος + άλμπουμ. Ψάχνει στο MusicBrainz το κομμάτι μέσα στο ίδιο άλμπουμ και προτείνει τον πραγματικό καλλιτέχνη. Αν τα αποτελέσματα είναι αμφίσημα, το αρχείο παραλείπεται. Ο Καλλ. άλμπουμ (albumartist) δεν αλλάζει. Έλεγξε την προεπισκόπηση πριν εφαρμόσεις.");
                }
                ToolKind::ArtistMerge => {
                    theme::muted(ui, "Βρίσκει παραλλαγές του ίδιου καλλιτέχνη (κεφαλαία, «The», τόνοι, &/and) και τις ενοποιεί στην πιο συχνή γραφή. Αφορά τα πεδία Καλλιτέχνης και Καλλ. άλμπουμ.");
                }
                ToolKind::Set => {
                    ui.horizontal_wrapped(|ui| {
                        field_combo(ui, &mut s.field, "edit_f");
                        ui.add(egui::TextEdit::singleline(&mut s.value).hint_text("τιμή ({artist}, {title}… επιτρέπονται)").desired_width(300.0));
                        ui.checkbox(&mut s.only_empty, "μόνο κενά πεδία");
                    });
                }
                ToolKind::Replace => {
                    ui.horizontal_wrapped(|ui| {
                        field_combo(ui, &mut s.field, "edit_f");
                        ui.add(egui::TextEdit::singleline(&mut s.find).hint_text("βρες").desired_width(180.0));
                        ui.add(egui::TextEdit::singleline(&mut s.repl).hint_text("βάλε").desired_width(180.0));
                        ui.checkbox(&mut s.regex, "regex");
                    });
                }
                ToolKind::Case => {
                    ui.horizontal_wrapped(|ui| {
                        field_combo(ui, &mut s.field, "edit_f");
                        ui.radio_value(&mut s.case, CaseTool::Title, "Title Case");
                        ui.radio_value(&mut s.case, CaseTool::Sentence, "Πρώτο κεφαλαίο");
                        ui.radio_value(&mut s.case, CaseTool::Upper, "ΚΕΦΑΛΑΙΑ");
                        ui.radio_value(&mut s.case, CaseTool::Lower, "μικρά");
                        ui.radio_value(&mut s.case, CaseTool::Trim, "μόνο κενά");
                    });
                }
                ToolKind::KeyFormat => {
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(&mut s.key_fmt, KeyFmt::Camelot, "Camelot (8A)");
                        ui.radio_value(&mut s.key_fmt, KeyFmt::OpenKey, "Open Key (1m)");
                        ui.radio_value(&mut s.key_fmt, KeyFmt::Standard, "Standard (Am)");
                    });
                }
            }
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 περιορισμός σε αρχεία που περιέχουν…").desired_width(260.0));
                if ui.add_enabled(!busy, theme::primary_btn("👁 Προεπισκόπηση")).clicked() {
                    do_preview = true;
                }
            });
        });
        if do_preview && matches!(cx.settings.edit.kind, ToolKind::Online | ToolKind::FindArtist | ToolKind::Fingerprint) {
            let f = self.filter.to_lowercase();
            let find_artist = cx.settings.edit.kind == ToolKind::FindArtist;
            let by_audio = cx.settings.edit.kind == ToolKind::Fingerprint;
            let only_missing = cx.settings.edit.only_empty;
            let ac_key = cx.settings.acoustid_key.clone();
            let todo: Vec<crate::model::Track> = cx.lib.tracks.iter().filter(|t| (f.is_empty() || t.path.to_string_lossy().to_lowercase().contains(&f)) && if by_audio { crate::identify::needs_audio(t, only_missing) } else if find_artist { crate::identify::needs_artist(t) } else { crate::identify::needs_lookup(t) }).cloned().collect();
            self.rows.clear();
            self.previewed = true;
            self.status.clear();
            self.summary.clear();
            let (cancel, (tx, rx), ctx, total) = (Cancel::new(), channel(), cx.egui.clone(), todo.len());
            let c2 = cancel.clone();
            std::thread::spawn(move || {
                for t in todo {
                    crate::jobs::wait();
                    if c2.is_cancelled() {
                        break;
                    }
                    if by_audio {
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::identify::lookup_audio(&t, &ac_key, only_missing))).unwrap_or_else(|_| Err(anyhow::anyhow!("σφάλμα")));
                        let msg = r.map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Msg::Prev(t.path.clone(), msg));
                        ctx.request_repaint();
                        continue;
                    }
                    if find_artist {
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::identify::lookup_artist(&t))).unwrap_or_else(|_| Err(anyhow::anyhow!("σφάλμα")));
                        let msg = match r {
                            Ok(Some(a)) => Ok(Some(crate::identify::artist_change(&t, &a))),
                            Ok(None) => Ok(None),
                            Err(e) => Err(format!("{e:#}")),
                        };
                        let _ = tx.send(Msg::Prev(t.path.clone(), msg));
                        ctx.request_repaint();
                        continue;
                    }
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::identify::lookup(&t))).unwrap_or_else(|_| Err(anyhow::anyhow!("σφάλμα")));
                    let msg = match r {
                        Ok(Some(f)) => {
                            let c = crate::identify::to_change(&t, &f);
                            Ok(if c.is_empty() { None } else { Some(c) })
                        }
                        Ok(None) => Ok(None),
                        Err(e) => Err(format!("{e:#}")),
                    };
                    let _ = tx.send(Msg::Prev(t.path.clone(), msg));
                    ctx.request_repaint();
                }
                let _ = tx.send(Msg::PrevDone);
                ctx.request_repaint();
            });
            self.pjob = Some(PJob { rx, cancel, total, done: 0, errors: 0 });
        } else if do_preview {
            let f = self.filter.to_lowercase();
            let tracks: Vec<&crate::model::Track> = cx.lib.tracks.iter().filter(|t| f.is_empty() || t.path.to_string_lossy().to_lowercase().contains(&f)).collect();
            self.rows = edit::compute_all(&tracks, &cx.settings.edit).into_iter().map(|(i, c)| Row { path: tracks[i].path.clone(), change: c, checked: true }).collect();
            self.previewed = true;
            self.status.clear();
            self.summary.clear();
        }
        ui.add_space(6.0);
        let nsel = self.rows.iter().filter(|r| r.checked).count();
        ui.horizontal_wrapped(|ui| {
            if self.previewed {
                ui.label(format!("{} αρχεία με αλλαγές · {} επιλεγμένα", self.rows.len(), nsel));
            } else {
                ui.label("Διάλεξε εργαλείο και πάτα «Προεπισκόπηση». Δεν γράφεται τίποτα πριν την εφαρμογή.");
            }
            if ui.add_enabled(!busy && !self.rows.is_empty(), egui::Button::new("Όλα")).clicked() {
                self.rows.iter_mut().for_each(|r| r.checked = true);
            }
            if ui.add_enabled(!busy && !self.rows.is_empty(), egui::Button::new("Κανένα")).clicked() {
                self.rows.iter_mut().for_each(|r| r.checked = false);
            }
            if let Some(job) = &self.job {
                if ui.add(theme::danger_btn("■ Διακοπή")).clicked() {
                    job.cancel.cancel();
                }
            } else if ui.add_enabled(nsel > 0, theme::go_btn(format!("✔ Εφαρμογή ({nsel})"))).clicked() {
                self.confirm = true;
            }
        });
        if let Some(pj) = &self.pjob {
            ui.horizontal(|ui| {
                progress(ui, pj.done, pj.total, "Αναζήτηση");
                if ui.add(theme::danger_btn("■ Διακοπή")).clicked() {
                    pj.cancel.cancel();
                }
            });
        }
        if let Some(job) = &self.job {
            progress(ui, self.done, job.total, "Εγγραφή");
        } else if !self.summary.is_empty() {
            theme::muted(ui, &self.summary);
        }

        let h = (ui.available_height() - 4.0).max(160.0);
        if let Some(c) = self.pending_sel.take() {
            for r in self.rows.iter_mut() {
                r.checked = match c { crate::ui::widgets::SelCmd::All => true, crate::ui::widgets::SelCmd::None => false, crate::ui::widgets::SelCmd::Invert => !r.checked };
            }
        }
        if cx.egui.input(|i| i.pointer.secondary_clicked()) {
            self.ctx_sel = self.rows.iter().filter(|r| r.checked).map(|r| r.path.clone()).collect();
        }
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        self.sort.apply(&mut order, |i, c| {
            let r = &self.rows[i];
            let name = r.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            match c {
                1 => crate::ui::widgets::Key::s(&name),
                2 => crate::ui::widgets::Key::s(&self.status.get(&r.path).map(|x| x.0.clone()).unwrap_or_else(|| r.change.describe(&name))),
                _ => crate::ui::widgets::Key::N(0.0),
            }
        });
        TableBuilder::new(ui)
            .sense(egui::Sense::click())
            .striped(true)
            .resizable(true)
            .max_scroll_height(h)
            .column(Column::exact(28.0))
            .column(Column::initial(300.0).at_least(160.0).clip(true))
            .column(Column::remainder().at_least(300.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["✔", "Αρχείο", "Αλλαγή"].into_iter().enumerate() {
                    h.col(|ui| {
                        self.sort.header(ui, ci, t);
                    });
                }
            })
            .body(|body| {
                body.rows(30.0, order.len(), |mut row| {
                    let r = &mut self.rows[order[row.index()]];
                    row.col(|ui| {
                        ui.add_enabled(!busy, egui::Checkbox::without_text(&mut r.checked));
                    });
                    let name = r.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    row.col(|ui| {
                        ui.label(&name);
                    });
                    row.col(|ui| {
                        if let Some((s, ok)) = self.status.get(&r.path) {
                            ui.label(RichText::new(s).color(if *ok { theme::OK } else { theme::DANGER }));
                        } else {
                            ui.label(RichText::new(r.change.describe(&name)).color(theme::TEXT_SOFT));
                        }
                    });
                
                    if let Some(c) = crate::ui::widgets::file_menu(&row.response(), &r.path, &self.ctx_sel, cx.actions) {
 self.pending_sel = Some(c);
 }
});
            });

        if self.confirm {
            egui::Window::new("Εφαρμογή αλλαγών").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(cx.egui, |ui| {
                ui.label(format!("Θα γραφτούν αλλαγές σε {nsel} αρχεία."));
                ui.label("Κάθε αρχείο γράφεται πρώτα σε προσωρινό αντίγραφο και ελέγχεται· όλα αναιρούνται από το κουμπί Αναίρεση.");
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
        let items: Vec<(PathBuf, Change)> = self.rows.iter().filter(|r| r.checked).map(|r| (r.path.clone(), r.change.clone())).collect();
        let keep_bak = cx.settings.keep_bak;
        let threads = cx.settings.threads.max(1);
        let (cancel, (tx, rx), ctx, total) = (Cancel::new(), channel(), cx.egui.clone(), items.len());
        let c2 = cancel.clone();
        self.status.clear();
        self.done = 0;
        self.summary.clear();
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pool.install(|| {
                    items.par_iter().for_each_with(tx.clone(), |tx, (p, ch)| {
                        crate::jobs::wait();
                        if c2.is_cancelled() {
                            let _ = tx.send(Msg::One(p.clone(), Err("ακυρώθηκε".into())));
                            return;
                        }
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| apply_one(p, ch, keep_bak))).unwrap_or_else(|_| Err("εσωτερικό σφάλμα".into()));
                        let _ = tx.send(Msg::One(p.clone(), r));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::ToolSpec;

    #[test]
    fn filename_to_tags_and_rename() {
        let d = std::env::temp_dir().join(format!("tideup-edit-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("Daft Punk - One More Time.mp3");
        let frame: Vec<u8> = [vec![0xFF, 0xFB, 0x90, 0x00], vec![0u8; 413]].concat();
        std::fs::write(&p, frame.repeat(8)).unwrap();
        let t = tags::read_track(&p);
        let spec = ToolSpec::default(); // {artist} - {title}
        let ch = edit::compute(&t, &spec);
        assert_eq!(ch.fields.len(), 2);
        let (ops, np) = apply_one(&p, &ch, false).unwrap();
        assert_eq!(np, p);
        assert!(matches!(ops[0], Op::Tags { .. }));
        let t2 = tags::read_track(&p);
        assert_eq!((t2.artist.as_str(), t2.title.as_str()), ("Daft Punk", "One More Time"));
        // rename from tags with another pattern
        let rs = ToolSpec { kind: ToolKind::RenameFromTags, pattern: "{title} ({artist})".into(), ..Default::default() };
        let ch = edit::compute(&t2, &rs);
        let (ops, np) = apply_one(&p, &ch, false).unwrap();
        assert!(np.file_name().unwrap().to_string_lossy().starts_with("One More Time (Daft Punk)"));
        assert!(np.exists() && !p.exists());
        assert!(matches!(ops[0], Op::Rename { .. }));
        let _ = std::fs::remove_dir_all(&d);
    }
}

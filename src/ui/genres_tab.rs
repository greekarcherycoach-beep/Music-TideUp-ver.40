use super::widgets::{card, pill, progress};
use super::TabCtx;
use crate::genres::{self, RuleSet};
use crate::journal::{self, Op};
use crate::model::Track;
use crate::tags::{self, EditSpec};
use crate::theme;
use crate::util;
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use lofty::tag::ItemKey;
use rayon::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

enum Dlg {
    Merge { names: Vec<String>, pick: usize, other: String, solo: bool },
    Rename { from: String, to: String },
    Delete { names: Vec<String> },
    Auto { items: Vec<(String, Vec<String>, bool)> },
    Similar { groups: Vec<(Vec<String>, bool)> },
}

struct ApplyJob {
    rx: Receiver<(Vec<Op>, Vec<PathBuf>, Vec<String>)>,
    prog: Arc<AtomicUsize>,
    total: usize,
}

pub struct GenresTab {
    sort: crate::ui::widgets::Sort,
    sort2: crate::ui::widgets::Sort,
    rules: RuleSet,
    loaded: bool,
    counts: HashMap<String, usize>,
    lib_len: usize,
    dirty: bool,
    sel: BTreeSet<String>,
    search: String,
    by_count: bool,
    page: u8,
    dlg: Option<Dlg>,
    changes: Vec<(usize, Vec<String>)>,
    only_changed: bool,
    job: Option<ApplyJob>,
    confirm: bool,
    msg: String,
}

impl Default for GenresTab {
    fn default() -> Self {
        Self { sort: Default::default(), sort2: Default::default(), rules: RuleSet::default(), loaded: false, counts: HashMap::new(), lib_len: usize::MAX, dirty: true, sel: BTreeSet::new(), search: String::new(), by_count: true, page: 0, dlg: None, changes: vec![], only_changed: true, job: None, confirm: false, msg: String::new() }
    }
}

impl GenresTab {
    pub fn on_refresh(&mut self, _r: &[PathBuf], _c: &[PathBuf]) {
        self.dirty = true;
    }

    fn recount(&mut self, lib: &[Track]) {
        self.counts.clear();
        for t in lib {
            let mut seen = std::collections::HashSet::new();
            for g in &t.genres {
                if seen.insert(g.clone()) {
                    *self.counts.entry(g.clone()).or_default() += 1;
                }
            }
        }
        self.recompute(lib, 0);
        self.dirty = false;
    }

    fn recompute(&mut self, lib: &[Track], max: usize) {
        self.changes = lib
            .iter()
            .enumerate()
            .filter(|(_, t)| t.error.is_none() && !t.genres.is_empty())
            .filter_map(|(i, t)| {
                let n = self.rules.apply(&t.genres, max);
                (n != t.genres).then_some((i, n))
            })
            .collect();
    }

    fn save(&self, cx: &mut TabCtx) {
        cx.settings.genres = self.rules.to_opts(&cx.settings.genres);
        cx.settings.save();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        if !self.loaded {
            self.rules = RuleSet::from_opts(&cx.settings.genres);
            self.loaded = true;
            self.dirty = true;
        }
        if self.dirty || self.lib_len != cx.lib.len() {
            self.lib_len = cx.lib.len();
            let tracks = cx.lib.tracks.clone();
            self.recount(&tracks);
        }
        if let Some(job) = &self.job {
            if let Ok((ops, changed, errors)) = job.rx.try_recv() {
                let n = changed.len();
                journal::record("Διόρθωση genres", ops);
                self.msg = format!("Ενημερώθηκαν {n} αρχεία, σφάλματα: {}", errors.len());
                if let Some(e) = errors.first() {
                    self.msg.push_str(&format!(" (π.χ. {e})"));
                }
                cx.toast(self.msg.clone());
                cx.refresh(vec![], changed);
                self.job = None;
                self.dirty = true;
            } else {
                cx.egui.request_repaint_after(std::time::Duration::from_millis(150));
            }
        }
        let max = cx.settings.genres.auto.max_genres;

        // ---- header: options
        crate::ui::widgets::settings_card(ui, "genres", |ui| {
            let a = &mut cx.settings.genres.auto;
            ui.label(RichText::new("Αυτόματη διόρθωση").strong().color(theme::ACCENT));
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut a.numeric, "αριθμοί ID3v1 «(17)» → όνομα");
                ui.checkbox(&mut a.split, "διαχωρισμός «A; B», «A|B»");
                ui.checkbox(&mut a.split_comma, "και κόμμα");
                ui.checkbox(&mut a.split_slash, "και «/»");
                ui.checkbox(&mut a.canonical, "γνωστά ονόματα (Hip-Hop, R&B, Drum & Bass…)");
                ui.checkbox(&mut a.fuzzy, "διόρθωση τυπογραφικών");
                ui.checkbox(&mut a.title_case, "Κεφαλαία Σε Κάθε Λέξη");
                ui.checkbox(&mut a.drop_junk, "αφαίρεση «Unknown/Other/…»");
                ui.checkbox(&mut a.merge_variants, "ένωση παραλλαγών γραφής");
                ui.label("μέγ. genres/αρχείο (0=όλα):");
                if ui.add(egui::DragValue::new(&mut a.max_genres).range(0..=10)).changed() {
                    self.dirty = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::primary_btn("✨ Αυτόματη διόρθωση όλων")).clicked() {
                    let m = genres::auto_clean(&self.counts, &cx.settings.genres.auto);
                    self.dlg = Some(Dlg::Auto { items: m.into_iter().map(|(k, v)| (k, v, true)).collect() });
                }
                if ui.button("Βρες παρόμοια").clicked() {
                    let g = genres::similar_groups(&self.counts, &self.rules);
                    self.dlg = Some(Dlg::Similar { groups: g.into_iter().map(|g| (g, true)).collect() });
                }
                if ui.button("⤓ Εξαγωγή κανόνων").clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_file_name("genre-rules.json").save_file() {
                        let j = serde_json::json!({ "rules": self.rules.map, "solo": self.rules.solo.iter().collect::<Vec<_>>() });
                        self.msg = match std::fs::write(&p, serde_json::to_string_pretty(&j).unwrap_or_default()) {
                            Ok(()) => format!("Οι κανόνες αποθηκεύτηκαν: {}", p.display()),
                            Err(e) => format!("Σφάλμα: {e}"),
                        };
                    }
                }
                if ui.button("⤒ Εισαγωγή κανόνων").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() {
                        match std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) {
                            Some(v) => {
                                if let Some(m) = v.get("rules").and_then(|r| r.as_object()) {
                                    for (k, t) in m {
                                        let tv: Vec<String> = match t {
                                            serde_json::Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                                            serde_json::Value::String(s) => vec![s.clone()],
                                            _ => vec![],
                                        };
                                        self.rules.map.insert(k.clone(), tv);
                                    }
                                }
                                if let Some(s) = v.get("solo").and_then(|r| r.as_array()) {
                                    self.rules.solo.extend(s.iter().filter_map(|x| x.as_str().map(String::from)));
                                }
                                self.save(cx);
                                self.dirty = true;
                                self.msg = "Οι κανόνες εισήχθησαν.".into();
                            }
                            None => self.msg = "Μη έγκυρο αρχείο κανόνων.".into(),
                        }
                    }
                }
                if ui.button("Καθαρισμός κανόνων").clicked() {
                    self.rules = RuleSet::default();
                    self.save(cx);
                    self.dirty = true;
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if pill(ui, self.page == 0, &format!("♪ Genres ({})", self.counts.len())) {
                self.page = 0;
            }
            if pill(ui, self.page == 1, &format!("✔ Έλεγχος & εφαρμογή ({})", self.changes.len())) {
                self.page = 1;
            }
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("🔍 genre…").desired_width(200.0));
            ui.checkbox(&mut self.by_count, "ταξινόμηση κατά πλήθος");
            if !self.msg.is_empty() {
                theme::muted(ui, &self.msg.clone());
            }
        });
        ui.add_space(4.0);
        if cx.lib.is_empty() {
            theme::muted(ui, "Πρόσθεσε φακέλους και πάτα «Σάρωση».");
            return;
        }
        let lib: Vec<Track> = vec![];
        let _ = &lib;

        if self.page == 0 {
            self.page_genres(ui, cx, max);
        } else {
            self.page_apply(ui, cx, max);
        }
        self.dialogs(cx, max);
    }

    fn page_genres(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx, max: usize) {
        let q = self.search.to_lowercase();
        let mut names: Vec<(String, usize)> = self.counts.iter().filter(|(g, _)| q.is_empty() || g.to_lowercase().contains(&q)).map(|(g, c)| (g.clone(), *c)).collect();
        if self.by_count {
            names.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        } else {
            names.sort_by_key(|a| a.0.to_lowercase());
        }
        ui.horizontal(|ui| {
            let n = self.sel.len();
            ui.label(format!("{n} επιλεγμένα"));
            if ui.add_enabled(n >= 2, theme::primary_btn("⛙ Ένωση")).clicked() {
                let mut v: Vec<String> = self.sel.iter().cloned().collect();
                v.sort_by(|a, b| self.counts.get(b).cmp(&self.counts.get(a)));
                self.dlg = Some(Dlg::Merge { names: v, pick: 0, other: String::new(), solo: false });
            }
            if ui.add_enabled(n == 1, egui::Button::new("✏ Μετονομασία")).clicked() {
                let f = self.sel.iter().next().unwrap().clone();
                self.dlg = Some(Dlg::Rename { to: f.clone(), from: f });
            }
            if ui.add_enabled(n >= 1, theme::danger_btn("🗑 Διαγραφή genre")).clicked() {
                self.dlg = Some(Dlg::Delete { names: self.sel.iter().cloned().collect() });
            }
            if ui.button("Καθαρισμός επιλογής").clicked() {
                self.sel.clear();
            }
        });
        let h = ui.available_height().max(160.0);
        let mut changed_rules = false;
        let mut norder: Vec<usize> = (0..names.len()).collect();
        self.sort.apply(&mut norder, |i, c| match c {
            1 => crate::ui::widgets::Key::s(&names[i].0),
            2 => crate::ui::widgets::Key::n(Some(names[i].1 as f64)),
            _ => crate::ui::widgets::Key::N(0.0),
        });
        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .max_scroll_height(h)
            .column(Column::exact(28.0))
            .column(Column::remainder().at_least(200.0).clip(true))
            .column(Column::initial(70.0).at_least(44.0).clip(true))
            .column(Column::remainder().at_least(220.0).clip(true))
            .column(Column::initial(70.0).at_least(44.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["", "Genre", "Αρχεία", "Θα γίνει", ""].into_iter().enumerate() {
                    h.col(|ui| {
                        self.sort.header(ui, ci, t);
                    });
                }
            })
            .body(|body| {
                body.rows(30.0, names.len(), |mut row| {
                    let (g, c) = &names[norder[row.index()]];
                    row.col(|ui| {
                        let mut s = self.sel.contains(g);
                        if ui.checkbox(&mut s, "").changed() {
                            if s {
                                self.sel.insert(g.clone());
                            } else {
                                self.sel.remove(g);
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.label(g);
                    });
                    row.col(|ui| {
                        ui.label(c.to_string());
                    });
                    row.col(|ui| {
                        if self.rules.map.contains_key(g) {
                            let r = self.rules.apply(&[g.clone()], max);
                            if r.is_empty() {
                                ui.label(RichText::new("θα διαγραφεί").color(theme::DANGER));
                            } else {
                                ui.label(RichText::new(format!("→ {}", r.join("; "))).color(theme::OK));
                            }
                        } else if self.rules.map.values().any(|v| v.len() == 1 && &v[0] == g) {
                            ui.label(RichText::new("τελικό όνομα").color(theme::BLUE));
                        }
                    });
                    row.col(|ui| {
                        if self.rules.map.contains_key(g) && ui.small_button("↺").on_hover_text("Αναίρεση κανόνα").clicked() {
                            self.rules.map.remove(g);
                            changed_rules = true;
                        }
                    });
                });
            });
        if changed_rules {
            self.save(cx);
            self.dirty = true;
        }
    }

    fn page_apply(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx, _max: usize) {
        ui.horizontal(|ui| {
            ui.label(format!("{} αρχεία θα αλλάξουν (αλλάζει ΜΟΝΟ το πεδίο genre)", self.changes.len()));
            ui.checkbox(&mut self.only_changed, "μόνο όσα αλλάζουν");
            let busy = self.job.is_some();
            if ui.add_enabled(!busy && !self.changes.is_empty(), theme::go_btn("▶ Εφαρμογή στα αρχεία")).clicked() {
                self.confirm = true;
            }
        });
        if let Some(j) = &self.job {
            progress(ui, j.prog.load(Ordering::Relaxed), j.total, "Εγγραφή genres");
        }
        let rows: Vec<(usize, Option<&Vec<String>>)> = if self.only_changed {
            self.changes.iter().map(|(i, n)| (*i, Some(n))).collect()
        } else {
            let m: HashMap<usize, &Vec<String>> = self.changes.iter().map(|(i, n)| (*i, n)).collect();
            (0..cx.lib.tracks.len()).map(|i| (i, m.get(&i).copied())).collect()
        };
        let h = ui.available_height().max(160.0);
        let mut rorder: Vec<usize> = (0..rows.len()).collect();
        self.sort2.apply(&mut rorder, |i, c| {
            let t = &cx.lib.tracks[rows[i].0];
            match c {
                1 => crate::ui::widgets::Key::s(&t.file_name()),
                2 => crate::ui::widgets::Key::s(&t.genres.join("; ")),
                3 => crate::ui::widgets::Key::s(&rows[i].1.map(|n| n.join("; ")).unwrap_or_default()),
                _ => crate::ui::widgets::Key::N(0.0),
            }
        });
        TableBuilder::new(ui)
            .sense(egui::Sense::click())
            .striped(true)
            .resizable(true)
            .max_scroll_height(h)
            .column(Column::remainder().at_least(240.0).clip(true))
            .column(Column::initial(260.0).at_least(44.0).clip(true))
            .column(Column::initial(260.0).at_least(44.0).clip(true))
            .header(28.0, |mut h| {
                for (ci, t) in ["Αρχείο", "Genre πριν", "Genre μετά"].into_iter().enumerate() {
                    h.col(|ui| {
                        self.sort2.header(ui, ci + 1, t);
                    });
                }
            })
            .body(|body| {
                body.rows(30.0, rows.len(), |mut row| {
                    let (i, new) = &rows[rorder[row.index()]];
                    let t = &cx.lib.tracks[*i];
                    row.col(|ui| {
                        ui.label(t.file_name());
                    });
                    row.col(|ui| {
                        ui.label(t.genres.join("; "));
                    });
                    row.col(|ui| {
                        if let Some(n) = new {
                            ui.label(RichText::new(n.join("; ")).color(theme::OK));
                        }
                    });
                
                    crate::ui::widgets::file_menu(&row.response(), &t.path, &[], cx.actions);
});
            });
    }

    fn dialogs(&mut self, cx: &mut TabCtx, max: usize) {
        let mut close = false;
        let mut rules_changed = false;
        let ctx = cx.egui.clone();
        if let Some(d) = &mut self.dlg {
            let rules = &mut self.rules;
            let counts = &self.counts;
            egui::Window::new("Genres").collapsible(false).resizable(true).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).default_width(520.0).show(&ctx, |ui| match d {
                Dlg::Merge { names, pick, other, solo } => {
                    ui.label(RichText::new("Ένωση σε ένα genre").strong());
                    for n in names.iter() {
                        ui.label(format!("• {} ({})", n, counts.get(n).copied().unwrap_or(0)));
                    }
                    ui.label("Τελικό όνομα:");
                    for (i, n) in names.iter().enumerate() {
                        ui.radio_value(pick, i, n.as_str());
                    }
                    ui.horizontal(|ui| {
                        ui.radio_value(pick, usize::MAX, "Άλλο:");
                        ui.text_edit_singleline(other);
                    });
                    ui.checkbox(solo, "κράτα ΜΟΝΟ αυτό το genre στα αρχεία (αφαίρεσε τα υπόλοιπα)");
                    ui.horizontal(|ui| {
                        if ui.add(theme::go_btn("Ένωση")).clicked() {
                            let to = if *pick == usize::MAX { other.trim().to_string() } else { names[*pick].clone() };
                            if !to.is_empty() {
                                rules.merge(names, &to, *solo);
                                rules_changed = true;
                                close = true;
                            }
                        }
                        if ui.button("Άκυρο").clicked() {
                            close = true;
                        }
                    });
                }
                Dlg::Rename { from, to } => {
                    ui.label(RichText::new(format!("Μετονομασία «{from}»")).strong());
                    ui.text_edit_singleline(to);
                    if counts.contains_key(to.trim()) && to.trim() != from {
                        theme::muted(ui, "Το όνομα υπάρχει ήδη — τα δύο genres θα ενωθούν.");
                    }
                    ui.horizontal(|ui| {
                        if ui.add(theme::go_btn("Μετονομασία")).clicked() && !to.trim().is_empty() && to.trim() != from {
                            rules.merge(&[from.clone()], to.trim(), false);
                            rules_changed = true;
                            close = true;
                        }
                        if ui.button("Άκυρο").clicked() {
                            close = true;
                        }
                    });
                }
                Dlg::Delete { names } => {
                    ui.label(RichText::new("Αφαίρεση από το tag genre των αρχείων").strong());
                    theme::muted(ui, "Τα αρχεία δεν σβήνονται, αλλάζει μόνο το πεδίο genre.");
                    for n in names.iter() {
                        ui.label(format!("• {} ({})", n, counts.get(n).copied().unwrap_or(0)));
                    }
                    ui.horizontal(|ui| {
                        if ui.add(theme::danger_btn("Διαγραφή genre")).clicked() {
                            rules.delete(names);
                            rules_changed = true;
                            close = true;
                        }
                        if ui.button("Άκυρο").clicked() {
                            close = true;
                        }
                    });
                }
                Dlg::Auto { items } => {
                    ui.label(RichText::new(format!("Προτεινόμενες διορθώσεις ({})", items.len())).strong());
                    if items.is_empty() {
                        ui.label("Δεν βρέθηκε τίποτα προς διόρθωση.");
                    }
                    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                        for (from, to, on) in items.iter_mut() {
                            ui.horizontal(|ui| {
                                ui.checkbox(on, "");
                                let t = if to.is_empty() { "διαγραφή".to_string() } else { to.join("; ") };
                                ui.label(format!("{} ({})  →  {}", from, counts.get(from).copied().unwrap_or(0), t));
                            });
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.add(theme::go_btn("Προσθήκη επιλεγμένων")).clicked() {
                            for (f, t, on) in items.iter() {
                                if *on {
                                    rules.map.insert(f.clone(), t.clone());
                                }
                            }
                            rules_changed = true;
                            close = true;
                        }
                        if ui.button("Όλα").clicked() {
                            items.iter_mut().for_each(|i| i.2 = true);
                        }
                        if ui.button("Κανένα").clicked() {
                            items.iter_mut().for_each(|i| i.2 = false);
                        }
                        if ui.button("Άκυρο").clicked() {
                            close = true;
                        }
                    });
                }
                Dlg::Similar { groups } => {
                    ui.label(RichText::new("Παρόμοια genres — κρατιέται το πιο συχνό όνομα").strong());
                    if groups.is_empty() {
                        ui.label("Δεν βρέθηκαν παρόμοια ονόματα.");
                    }
                    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                        for (g, on) in groups.iter_mut() {
                            ui.horizontal(|ui| {
                                ui.checkbox(on, "");
                                ui.label(format!("{}  →  {}", g.join(", "), g[0]));
                            });
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.add(theme::go_btn("Ένωση επιλεγμένων")).clicked() {
                            for (g, on) in groups.iter() {
                                if *on {
                                    rules.merge(&g[1..], &g[0], false);
                                }
                            }
                            rules_changed = true;
                            close = true;
                        }
                        if ui.button("Άκυρο").clicked() {
                            close = true;
                        }
                    });
                }
            });
        }
        if close {
            self.dlg = None;
            self.sel.clear();
        }
        if rules_changed {
            self.save(cx);
            self.dirty = true;
        }

        if self.confirm {
            let n = self.changes.len();
            egui::Window::new("Εφαρμογή genres").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(&ctx, |ui| {
                ui.label(format!("Θα γραφτούν tags σε {n} αρχεία. Αλλάζει μόνο το πεδίο genre· κάθε εγγραφή γίνεται σε προσωρινό αντίγραφο, επαληθεύεται και μετά αντικαθιστά το αρχείο. Αναιρείται από το «Αναίρεση»."));
                ui.horizontal(|ui| {
                    if ui.add(theme::go_btn("Εφαρμογή")).clicked() {
                        self.confirm = false;
                        self.start_apply(cx, max);
                    }
                    if ui.button("Άκυρο").clicked() {
                        self.confirm = false;
                    }
                });
            });
        }
    }

    fn start_apply(&mut self, cx: &mut TabCtx, _max: usize) {
        let items: Vec<(PathBuf, Vec<String>, Vec<String>)> = self.changes.iter().map(|(i, n)| (cx.lib.tracks[*i].path.clone(), cx.lib.tracks[*i].genres.clone(), n.clone())).collect();
        let keep_bak = cx.settings.keep_bak;
        let threads = cx.settings.threads.clamp(1, 4);
        let prog = Arc::new(AtomicUsize::new(0));
        let (p2, ctx) = (prog.clone(), cx.egui.clone());
        let total = items.len();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let results: Vec<(PathBuf, Result<Op, String>)> = pool.install(|| {
                items
                    .par_iter()
                    .map(|(p, old, new)| {
                        crate::jobs::wait();
                        let r = (|| -> anyhow::Result<Op> {
                            let before = tags::read_values(p, &[ItemKey::Genre])?;
                            let mut spec = EditSpec::keys(&[ItemKey::Genre]);
                            spec.keep_bak = keep_bak;
                            tags::safe_edit(p, &spec, |tf| {
                                tags::set_genres(tf, new);
                                Ok(())
                            })?;
                            let mut b = before;
                            if b.is_empty() {
                                b.insert("Genre".into(), old.clone());
                            }
                            Ok(Op::Tags { path: p.clone(), old: b })
                        })();
                        p2.fetch_add(1, Ordering::Relaxed);
                        ctx.request_repaint();
                        (p.clone(), r.map_err(|e| format!("{}: {e:#}", p.display())))
                    })
                    .collect()
            });
            let (mut ops, mut changed, mut errs) = (vec![], vec![], vec![]);
            for (p, r) in results {
                match r {
                    Ok(op) => {
                        ops.push(op);
                        changed.push(p);
                    }
                    Err(e) => errs.push(e),
                }
            }
            // human readable log next to the settings
            let log: Vec<_> = ops.iter().map(|o| format!("{o:?}")).collect();
            let _ = std::fs::write(util::app_dir().join("genre-merge-log.json"), serde_json::to_string_pretty(&serde_json::json!({ "done": log, "errors": errs })).unwrap_or_default());
            let _ = tx.send((ops, changed, errs));
            ctx.request_repaint();
        });
        self.job = Some(ApplyJob { rx, prog, total });
    }
}

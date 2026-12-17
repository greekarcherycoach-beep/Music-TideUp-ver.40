use super::widgets::{card, pill, progress};
use super::TabCtx;
use crate::dupes::{self, Group, Junk, Kind, KeepRule, Progress};
use crate::journal::{self, Op};
use crate::theme;
use crate::util::{self, Cancel};
use eframe::egui::{self, RichText};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sub {
    Exact,
    Similar,
    Junk,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Quarantine,
    Recycle,
    Permanent,
}

struct ScanJob {
    rx: Receiver<anyhow::Result<(Vec<Group>, Vec<Junk>)>>,
    prog: Arc<Progress>,
    cancel: Cancel,
}

/// AcoustID lookup of the members of the groups on screen
struct AcJob {
    rx: Receiver<(PathBuf, String, Option<String>)>,
    done: usize,
    total: usize,
    cancel: Cancel,
}

struct RemoveItem {
    path: PathBuf,
    size: u64,
    mtime: i64,
    keepers: Vec<(PathBuf, u64)>,
    exact: bool,
    grouped: bool,
}

struct ExecReport {
    removed: Vec<PathBuf>,
    errors: Vec<String>,
}

enum Row {
    Header(usize),
    Member(usize, usize),
    Junk(usize),
}

pub struct DupesTab {
    groups: Vec<Group>,
    junk: Vec<Junk>,
    remove: HashSet<PathBuf>,
    sub: Sub,
    mode: Mode,
    scan: Option<ScanJob>,
    exec: Option<Receiver<ExecReport>>,
    confirm: bool,
    scanned: bool,
    rows: Vec<Row>,
    rows_dirty: bool,
    message: String,
    filter: String,
    /// path -> (text shown, recording key when AcoustID recognised it)
    ac: HashMap<PathBuf, (String, Option<String>)>,
    ac_job: Option<AcJob>,
}

impl Default for DupesTab {
    fn default() -> Self {
        Self { groups: vec![], junk: vec![], remove: HashSet::new(), sub: Sub::Exact, mode: Mode::Quarantine, scan: None, exec: None, confirm: false, scanned: false, rows: vec![], rows_dirty: true, message: String::new(), filter: String::new(), ac: HashMap::new(), ac_job: None }
    }
}

fn is_exact(g: &Group) -> bool {
    matches!(g.kind, Kind::Exact | Kind::Audio)
}

impl DupesTab {
    pub fn on_refresh(&mut self, removed: &[PathBuf], _changed: &[PathBuf]) {
        if removed.is_empty() {
            return;
        }
        let set: HashSet<&PathBuf> = removed.iter().collect();
        for g in self.groups.iter_mut() {
            g.members.retain(|m| !set.contains(&m.path));
        }
        self.groups.retain(|g| g.members.len() > 1);
        self.junk.retain(|j| !set.contains(&j.member.path));
        self.remove.retain(|p| !set.contains(p));
        self.rows_dirty = true;
    }

    fn auto_select(&mut self, rule: KeepRule, roots: &[PathBuf]) {
        self.remove.clear();
        for g in &self.groups {
            let k = g.keeper(rule, roots);
            for (i, m) in g.members.iter().enumerate() {
                if i != k {
                    self.remove.insert(m.path.clone());
                }
            }
        }
        self.rows_dirty = true;
    }

    fn start_scan(&mut self, cx: &TabCtx) {
        let tracks = cx.lib.tracks.clone();
        let o = cx.settings.dupes.clone();
        let threads = cx.settings.threads;
        let prog = Arc::new(Progress::default());
        let cancel = Cancel::new();
        let (tx, rx) = channel();
        let (p2, c2, ctx) = (prog.clone(), cancel.clone(), cx.egui.clone());
        std::thread::spawn(move || {
            let r = dupes::find_duplicates(&tracks, &o, threads, &c2, &p2).map(|g| (g, dupes::find_junk(&tracks, &o)));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.scan = Some(ScanJob { rx, prog, cancel });
        self.message.clear();
    }

    fn sub_of(&self, g: &Group) -> Sub {
        if is_exact(g) {
            Sub::Exact
        } else {
            Sub::Similar
        }
    }

    /// ✔ every member recognised as the same recording / ⚠ different recordings
    fn ac_summary(&self, g: &Group) -> Option<(String, bool)> {
        let keys: Vec<&Option<String>> = g.members.iter().filter_map(|m| self.ac.get(&m.path).map(|x| &x.1)).collect();
        if keys.is_empty() || keys.len() < g.members.len() {
            return None;
        }
        let known: HashSet<&String> = keys.iter().filter_map(|k| k.as_ref()).collect();
        if known.len() > 1 {
            Some(("⚠ AcoustID: διαφορετικές ηχογραφήσεις (π.χ. remix/live) — μην τα αφαιρέσεις χωρίς έλεγχο".into(), false))
        } else if known.len() == 1 && keys.iter().all(|k| k.is_some()) {
            Some(("✔ AcoustID: ίδια ηχογράφηση".into(), true))
        } else if known.len() == 1 {
            Some(("AcoustID: αναγνωρίστηκε μόνο μέρος των αρχείων".into(), true))
        } else {
            Some(("AcoustID: δεν αναγνωρίστηκε".into(), true))
        }
    }

    fn start_acoustid(&mut self, cx: &TabCtx) {
        let key = cx.settings.acoustid_key.clone();
        let mut todo: Vec<(PathBuf, f64, String)> = vec![];
        for g in self.groups.iter().filter(|g| self.sub_of(g) == self.sub && g.kind != Kind::Exact) {
            for m in &g.members {
                if !self.ac.contains_key(&m.path) {
                    todo.push((m.path.clone(), m.duration, m.title.clone()));
                }
            }
        }
        if todo.is_empty() {
            self.message = "Όλα τα αρχεία έχουν ήδη απάντηση από το AcoustID.".into();
            return;
        }
        let (tx, rx) = channel();
        let cancel = Cancel::new();
        let (c2, ctx, total) = (cancel.clone(), cx.egui.clone(), todo.len());
        std::thread::spawn(move || {
            for (p, dur, title) in todo {
                crate::jobs::wait();
                if c2.is_cancelled() {
                    break;
                }
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::fingerprint::identify(&p, &key, dur, &title))).unwrap_or_else(|_| Err(anyhow::anyhow!("σφάλμα")));
                let (text, k) = match r {
                    Ok(Some(m)) => (format!("{} — {}", m.artist, m.title), Some(format!("{}|{}", dupes::norm_text(&m.artist), dupes::norm_text(&m.title)))),
                    Ok(None) => ("δεν αναγνωρίστηκε".to_string(), None),
                    Err(e) => (format!("σφάλμα: {e:#}"), None),
                };
                let _ = tx.send((p, text, k));
                ctx.request_repaint();
            }
        });
        self.ac_job = Some(AcJob { rx, done: 0, total, cancel });
        self.message.clear();
    }

    fn rebuild_rows(&mut self) {
        let f = self.filter.to_lowercase();
        let hit = |p: &std::path::Path| f.is_empty() || p.to_string_lossy().to_lowercase().contains(&f);
        self.rows.clear();
        match self.sub {
            Sub::Junk => {
                for (i, j) in self.junk.iter().enumerate() {
                    if hit(&j.member.path) {
                        self.rows.push(Row::Junk(i));
                    }
                }
            }
            s => {
                for (gi, g) in self.groups.iter().enumerate() {
                    if is_exact(g) != (s == Sub::Exact) || !g.members.iter().any(|m| hit(&m.path)) {
                        continue;
                    }
                    self.rows.push(Row::Header(gi));
                    for mi in 0..g.members.len() {
                        self.rows.push(Row::Member(gi, mi));
                    }
                }
            }
        }
        self.rows_dirty = false;
    }

    fn build_items(&self) -> Vec<RemoveItem> {
        let mut items = vec![];
        for g in &self.groups {
            let mut keepers: Vec<(PathBuf, u64)> = g.members.iter().filter(|m| !self.remove.contains(&m.path)).map(|m| (m.path.clone(), m.size)).collect();
            let mut protect: Option<usize> = None;
            if keepers.is_empty() {
                // everything was ticked: protect the best one
                let k = g.keeper(KeepRule::BestQuality, &[]);
                keepers.push((g.members[k].path.clone(), g.members[k].size));
                protect = Some(k);
            }
            for (i, m) in g.members.iter().enumerate() {
                if self.remove.contains(&m.path) && protect != Some(i) {
                    items.push(RemoveItem { path: m.path.clone(), size: m.size, mtime: m.mtime, keepers: keepers.clone(), exact: g.kind == Kind::Exact, grouped: true });
                }
            }
        }
        let in_groups: HashSet<PathBuf> = items.iter().map(|i| i.path.clone()).collect();
        for j in &self.junk {
            if self.remove.contains(&j.member.path) && !in_groups.contains(&j.member.path) {
                items.push(RemoveItem { path: j.member.path.clone(), size: j.member.size, mtime: j.member.mtime, keepers: vec![], exact: false, grouped: false });
            }
        }
        items
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        if let Some(job) = &self.scan {
            if let Ok(r) = job.rx.try_recv() {
                match r {
                    Ok((g, j)) => {
                        self.groups = g;
                        self.junk = j;
                        self.scanned = true;
                        let roots = cx.settings.folders.clone();
                        let rule = cx.settings.dupes.keep;
                        self.auto_select(rule, &roots);
                        self.message = format!("Βρέθηκαν {} ομάδες διπλότυπων και {} προβληματικά αρχεία.", self.groups.len(), self.junk.len());
                    }
                    Err(e) => self.message = format!("Η σάρωση διακόπηκε: {e}"),
                }
                self.scan = None;
                self.rows_dirty = true;
            } else {
                cx.egui.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
        if let Some(job) = &mut self.ac_job {
            while let Ok((p, text, key)) = job.rx.try_recv() {
                self.ac.insert(p, (text, key));
                job.done += 1;
            }
            if job.done >= job.total || job.cancel.is_cancelled() {
                self.ac_job = None;
            } else {
                cx.egui.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
        if let Some(rx) = &self.exec {
            if let Ok(rep) = rx.try_recv() {
                self.message = format!("Αφαιρέθηκαν {} αρχεία. Σφάλματα/παραλείψεις: {}", rep.removed.len(), rep.errors.len());
                if let Some(e) = rep.errors.first() {
                    self.message.push_str(&format!(" (π.χ. {e})"));
                }
                cx.toast(self.message.clone());
                self.on_refresh(&rep.removed, &[]);
                cx.refresh(rep.removed, vec![]);
                self.exec = None;
            } else {
                cx.egui.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }

        let busy = self.scan.is_some() || self.exec.is_some();
        // ---- options
        crate::ui::widgets::settings_card(ui, "dupes", |ui| {
            let o = &mut cx.settings.dupes;
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut o.verify, "επαλήθευση byte-προς-byte (100% βεβαιότητα)");
                ui.checkbox(&mut o.audio_hash, "ίδιος ήχος με διαφορετικά tags (MP3/FLAC)");
                ui.checkbox(&mut o.name_match, "ίδιο τραγούδι: παρόμοιο όνομα/tags + διάρκεια");
                ui.checkbox(&mut o.use_tags, "χρήση tags artist+title");
                ui.checkbox(&mut o.sound_match, "ίδιος ήχος με δακτυλικό αποτύπωμα (αργό, πιάνει κάθε format/bitrate/όνομα)").on_hover_text("Υπολογίζει τοπικά αποτυπώματα Chromaprint (όπως το AcoustID) για τα πρώτα 90 δλ κάθε αρχείου και τα συγκρίνει. Δεν χρειάζεται internet. Τα αποτυπώματα αποθηκεύονται στο cache, οπότε η επόμενη φορά είναι γρήγορη. Δεν σβήνει τίποτα αυτόματα: οι ομάδες θέλουν δική σου επιβεβαίωση.");
                if o.sound_match {
                    ui.label("ανοχή διάρκειας ήχου (δλ):");
                    ui.add(egui::DragValue::new(&mut o.sound_tol).range(0.0..=30.0).speed(0.1));
                }
                ui.label("ανοχή διάρκειας (δλ):");
                ui.add(egui::DragValue::new(&mut o.name_tol).range(0.0..=30.0).speed(0.1));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Ελάχ. μέγεθος (bytes):");
                ui.add(egui::DragValue::new(&mut o.min_size).range(1..=u64::MAX / 2));
                ui.label("Άχρηστα: διάρκεια <");
                ui.add(egui::DragValue::new(&mut o.junk_min_secs).range(0.0..=600.0));
                ui.label("δλ · bitrate <");
                ui.add(egui::DragValue::new(&mut o.junk_min_kbps).range(0..=320));
                ui.label("kbps · μέγεθος <");
                ui.add(egui::DragValue::new(&mut o.junk_min_kb).range(0..=100_000));
                ui.label("KB");
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Ποιο να μείνει:");
                let before = o.keep;
                egui::ComboBox::from_id_salt("dp_keep").selected_text(o.keep.label()).show_ui(ui, |ui| {
                    for r in KeepRule::ALL {
                        ui.selectable_value(&mut o.keep, r, r.label());
                    }
                });
                if before != o.keep && self.scanned {
                    let (rule, roots) = (o.keep, cx.settings.folders.clone());
                    self.auto_select(rule, &roots);
                }
            });
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if self.scan.is_some() {
                if ui.add(theme::danger_btn("■ Διακοπή")).clicked() {
                    self.scan.as_ref().unwrap().cancel.cancel();
                }
            } else if ui.add_enabled(!busy && !cx.lib.is_empty(), theme::primary_btn("🔍 Αναζήτηση διπλοτύπων")).clicked() {
                self.start_scan(cx);
            }
            ui.separator();
            let ne = self.groups.iter().filter(|g| is_exact(g)).count();
            let ns = self.groups.len() - ne;
            for (s, t) in [(Sub::Exact, format!("♻ Ίδια αρχεία ({ne})")), (Sub::Similar, format!("♪ Ίδιο τραγούδι ({ns})")), (Sub::Junk, format!("🔧 Ποιότητα & άχρηστα ({})", self.junk.len()))] {
                if pill(ui, self.sub == s, &t) {
                    self.sub = s;
                    self.rows_dirty = true;
                }
            }
        });
        if let Some(job) = &self.scan {
            let stage = job.prog.stage.lock().unwrap().clone();
            progress(ui, job.prog.done.load(std::sync::atomic::Ordering::Relaxed), job.prog.total.load(std::sync::atomic::Ordering::Relaxed), &stage);
        }
        theme::muted(
            ui,
            match self.sub {
                Sub::Exact => "Αρχεία με ακριβώς το ίδιο περιεχόμενο (ή τον ίδιο ήχο). Κρατήστε ένα από κάθε ομάδα και αφαιρέστε τα υπόλοιπα.",
                Sub::Similar => "Ίδιο τραγούδι σε διαφορετικό αρχείο (π.χ. άλλο bitrate/μορφή). Ελέγξτε προσεκτικά πριν αφαιρέσετε.",
                Sub::Junk => "Κενά, κατεστραμμένα, πολύ μικρά/σύντομα ή χαμηλής ποιότητας αρχεία.",
            },
        );
        if !self.message.is_empty() {
            ui.label(RichText::new(&self.message).color(theme::MUTED));
        }
        ui.horizontal(|ui| {
            if ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 Αναζήτηση ονόματος…").desired_width(260.0)).changed() {
                self.rows_dirty = true;
            }
            if self.sub == Sub::Junk {
                if ui.button("Επιλογή όλων").clicked() {
                    for j in &self.junk {
                        self.remove.insert(j.member.path.clone());
                    }
                }
                if ui.button("Καμία").clicked() {
                    for j in &self.junk {
                        self.remove.remove(&j.member.path);
                    }
                }
            } else if ui.button("Αυτόματη επιλογή").clicked() {
                let (rule, roots) = (cx.settings.dupes.keep, cx.settings.folders.clone());
                self.auto_select(rule, &roots);
            }
        });

        if self.sub != Sub::Junk {
            ui.horizontal(|ui| {
                let some = self.groups.iter().any(|g| self.sub_of(g) == self.sub && g.kind != Kind::Exact);
                if let Some(job) = &self.ac_job {
                    ui.label(format!("🔎 AcoustID: {}/{}", job.done, job.total));
                    if ui.button("Ακύρωση").clicked() {
                        job.cancel.cancel();
                    }
                } else if ui.add_enabled(some && !busy, egui::Button::new("🔎 Ρώτα το AcoustID για τις ομάδες")).on_hover_text("Στέλνει το αποτύπωμα κάθε αρχείου (των μη ταυτόσημων ομάδων που βλέπεις) στη βάση του AcoustID και δείχνει ποια ηχογράφηση είναι. Αν όλα τα αρχεία μιας ομάδας είναι η ίδια ηχογράφηση, η ομάδα σημειώνεται ✔, αλλιώς ⚠. Θέλει internet και το AcoustID key (Ρυθμίσεις)· οι απαντήσεις μπαίνουν στο cache.").clicked() {
                    self.start_acoustid(cx);
                }
                if !self.ac.is_empty() && ui.small_button("καθαρισμός").clicked() {
                    self.ac.clear();
                }
            });
        }
        if self.rows_dirty {
            self.rebuild_rows();
        }
        // ---- list
        let avail = (ui.available_height() - 52.0).max(120.0);
        egui::ScrollArea::vertical().max_height(avail).auto_shrink([false, false]).show_rows(ui, 22.0, self.rows.len(), |ui, range| {
            for ri in range {
                match self.rows[ri] {
                    Row::Header(gi) => {
                        let g = &self.groups[gi];
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("Ομάδα {} · {} αρχεία · {} · χαμένος χώρος {}", gi + 1, g.members.len(), g.kind.label(), util::human_size(g.wasted()))).strong().color(theme::ACCENT));
                            if let Some((txt, ok)) = self.ac_summary(g) {
                                ui.label(RichText::new(txt).color(if ok { theme::OK } else { theme::WARN }).small());
                            }
                        });
                    }
                    Row::Member(gi, mi) => {
                        let m = &self.groups[gi].members[mi];
                        let mut rem = self.remove.contains(&m.path);
                        let before = rem;
                        let all_marked = self.groups[gi].members.iter().all(|x| self.remove.contains(&x.path));
                        ui.horizontal(|ui| {
                            ui.add_space(14.0);
                            ui.checkbox(&mut rem, "");
                            let col = if rem { theme::DANGER } else { theme::OK };
                            ui.label(RichText::new(if rem { "αφαίρεση" } else { "κρατάω" }).color(col).small());
                            ui.label(format!("{}  ·  {}  ·  {} kbps  ·  {}", m.path.display(), util::human_size(m.size), m.bitrate, util::fmt_duration(m.duration)));
                            if let Some((txt, _)) = self.ac.get(&m.path) {
                                ui.label(RichText::new(format!("AcoustID: {txt}")).small().color(theme::MUTED));
                            }
                            if all_marked && rem {
                                ui.label(RichText::new("⚠ όλα επιλεγμένα — θα προστατευτεί ένα").color(theme::WARN).small());
                            }
                        });
                        if rem != before {
                            if rem {
                                self.remove.insert(m.path.clone());
                            } else {
                                self.remove.remove(&m.path);
                            }
                        }
                    }
                    Row::Junk(i) => {
                        let j = &self.junk[i];
                        let mut rem = self.remove.contains(&j.member.path);
                        let before = rem;
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut rem, "");
                            ui.label(RichText::new(&j.reason).color(theme::WARN).small());
                            ui.label(format!("{}  ·  {}", j.member.path.display(), util::human_size(j.member.size)));
                        });
                        if rem != before {
                            if rem {
                                self.remove.insert(j.member.path.clone());
                            } else {
                                self.remove.remove(&j.member.path);
                            }
                        }
                    }
                }
            }
        });
        ui.separator();
        let items = self.build_items();
        let total: u64 = items.iter().map(|i| i.size).sum();
        ui.horizontal(|ui| {
            ui.label(format!("🗑 {} αρχεία · {} θα ελευθερωθούν", items.len(), util::human_size(total)));
            ui.separator();
            ui.radio_value(&mut self.mode, Mode::Quarantine, "Καραντίνα (αναίρεση)");
            ui.radio_value(&mut self.mode, Mode::Recycle, "Κάδος ανακύκλωσης");
            ui.radio_value(&mut self.mode, Mode::Permanent, RichText::new("Οριστική διαγραφή").color(theme::DANGER));
            if ui.add_enabled(!busy && !items.is_empty(), theme::go_btn("▶ Εκτέλεση")).clicked() {
                self.confirm = true;
            }
        });

        if self.confirm {
            egui::Window::new("Επιβεβαίωση").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(cx.egui, |ui| {
                let what = match self.mode {
                    Mode::Quarantine => "θα μετακινηθούν στην καραντίνα (μπορείς να τα επαναφέρεις με «Αναίρεση»)",
                    Mode::Recycle => "θα σταλούν στον κάδο ανακύκλωσης",
                    Mode::Permanent => "θα διαγραφούν ΟΡΙΣΤΙΚΑ χωρίς δυνατότητα επαναφοράς",
                };
                ui.label(format!("{} αρχεία {}.", items.len(), what));
                theme::muted(ui, "Σε κάθε ομάδα προστατεύεται πάντα τουλάχιστον ένα αρχείο, και κάθε αρχείο ελέγχεται ξανά πριν αφαιρεθεί.");
                ui.horizontal(|ui| {
                    let b = if self.mode == Mode::Permanent { theme::danger_btn("Διαγραφή") } else { theme::go_btn("Συνέχεια") };
                    if ui.add(b).clicked() {
                        self.confirm = false;
                        let mode = self.mode;
                        let qroot = cx.settings.quarantine_root();
                        let (tx, rx) = channel();
                        let ctx = cx.egui.clone();
                        let items = self.build_items();
                        std::thread::spawn(move || {
                            let rep = execute(items, mode, &qroot);
                            let _ = tx.send(rep);
                            ctx.request_repaint();
                        });
                        self.exec = Some(rx);
                    }
                    if ui.button("Άκυρο").clicked() {
                        self.confirm = false;
                    }
                });
            });
        }
    }
}

fn execute(items: Vec<RemoveItem>, mode: Mode, qroot: &std::path::Path) -> ExecReport {
    let mut rep = ExecReport { removed: vec![], errors: vec![] };
    let mut ops = vec![];
    // survivors are tracked live so that two removals can never take the last copy
    let mut gone: HashSet<PathBuf> = HashSet::new();
    for it in items {
        let md = match std::fs::metadata(&it.path) {
            Ok(m) => m,
            Err(_) => {
                rep.errors.push(format!("{}: δεν υπάρχει πια", it.path.display()));
                continue;
            }
        };
        if md.len() != it.size || util::mtime_secs(&md) != it.mtime {
            rep.errors.push(format!("{}: το αρχείο άλλαξε μετά τη σάρωση — παραλείφθηκε", it.path.display()));
            continue;
        }
        if it.grouped {
            let survivor = it.keepers.iter().any(|(p, sz)| !gone.contains(p) && std::fs::metadata(p).map(|m| m.is_file() && (!it.exact || m.len() == *sz)).unwrap_or(false));
            if !survivor {
                rep.errors.push(format!("{}: δεν βρέθηκε αντίγραφο που να μένει — παραλείφθηκε", it.path.display()));
                continue;
            }
        }
        util::clear_readonly(&it.path);
        let r: anyhow::Result<()> = match mode {
            Mode::Quarantine => util::quarantine(&it.path, qroot).map(|moved| ops.push(Op::Quarantine { orig: it.path.clone(), moved })),
            Mode::Recycle => util::recycle(&it.path).map(|_| ops.push(Op::Note { text: format!("κάδος: {}", it.path.display()) })),
            Mode::Permanent => std::fs::remove_file(&it.path).map_err(Into::into).map(|_| ops.push(Op::Note { text: format!("διαγράφηκε: {}", it.path.display()) })),
        };
        match r {
            Ok(()) => {
                gone.insert(it.path.clone());
                rep.removed.push(it.path);
            }
            Err(e) => rep.errors.push(format!("{}: {e:#}", it.path.display())),
        }
    }
    journal::record("Αφαίρεση διπλοτύπων/άχρηστων", ops);
    rep
}

#[cfg(test)]
mod ac_tests {
    use super::*;
    use crate::dupes::Member;

    fn m(p: &str) -> Member {
        Member { path: PathBuf::from(p), size: 1, mtime: 0, duration: 100.0, bitrate: 128, sample_rate: 44100, bit_depth: None, ext: "mp3".into(), title: String::new(), artist: String::new() }
    }

    #[test]
    fn acoustid_summary() {
        let mut t = DupesTab::default();
        let g = Group { kind: Kind::Sound, members: vec![m("a.mp3"), m("b.mp3")] };
        assert!(t.ac_summary(&g).is_none()); // nothing asked yet
        t.ac.insert("a.mp3".into(), ("X — Y".into(), Some("x|y".into())));
        assert!(t.ac_summary(&g).is_none()); // only one answer so far
        t.ac.insert("b.mp3".into(), ("X — Y".into(), Some("x|y".into())));
        let (txt, ok) = t.ac_summary(&g).unwrap();
        assert!(ok && txt.contains("ίδια ηχογράφηση"));
        t.ac.insert("b.mp3".into(), ("X — Y (Live)".into(), Some("x|y live".into())));
        let (txt, ok) = t.ac_summary(&g).unwrap();
        assert!(!ok && txt.contains("διαφορετικές"));
        t.ac.insert("b.mp3".into(), ("δεν αναγνωρίστηκε".into(), None));
        assert!(t.ac_summary(&g).unwrap().0.contains("μέρος"));
    }
}

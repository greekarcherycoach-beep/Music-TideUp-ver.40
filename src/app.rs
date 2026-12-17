//! Application shell: header, folder list, library scan, tab switching, bottom bar, settings.
use crate::config::Settings;
use crate::journal;
use crate::model::{Library, Track};
use crate::tags;
use crate::theme;
use crate::ui::analysis_tab::AnalysisTab;
use crate::ui::audio_tab::AudioTab;
use crate::ui::convert_tab::ConvertTab;
use crate::ui::covers_tab::CoversTab;
use crate::ui::dupes_tab::DupesTab;
use crate::ui::genres_tab::GenresTab;
use crate::ui::health_tab::HealthTab;
use crate::ui::edit_tab::EditTab;
use crate::ui::repair_tab::RepairTab;
use crate::ui::tags_tab::TagsTab;
use crate::ui::rename_tab::RenameTab;
use crate::ui::widgets;
use crate::ui::{AppAction, TabCtx};
use crate::util;
use eframe::egui::{self, RichText};
use rayon::prelude::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use walkdir::WalkDir;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Health,
    Rename,
    Edit,
    Covers,
    Analysis,
    Genres,
    Dupes,
    Convert,
    Repair,
    Audio,
    Tags,
}

impl Tab {
    fn from_key(k: &str) -> Option<Tab> {
        Some(match k {
            "overview" => Tab::Overview,
            "health" => Tab::Health,
            "rename" => Tab::Rename,
            "edit" => Tab::Edit,
            "covers" => Tab::Covers,
            "analysis" => Tab::Analysis,
            "genres" => Tab::Genres,
            "dupes" => Tab::Dupes,
            "convert" => Tab::Convert,
            "repair" => Tab::Repair,
            "audio" => Tab::Audio,
            "tags" => Tab::Tags,
            _ => return None,
        })
    }
    const ALL: [Tab; 12] = [Tab::Overview, Tab::Health, Tab::Rename, Tab::Edit, Tab::Covers, Tab::Analysis, Tab::Genres, Tab::Dupes, Tab::Convert, Tab::Repair, Tab::Audio, Tab::Tags];
    fn icon(self) -> &'static str {
        match self {
            Tab::Overview => "▦",
            Tab::Health => "♥",
            Tab::Rename => "✏",
            Tab::Edit => "🖊",
            Tab::Covers => "🖼",
            Tab::Analysis => "🎵",
            Tab::Genres => "🏷",
            Tab::Dupes => "♻",
            Tab::Convert => "⇄",
            Tab::Repair => "🛠",
            Tab::Audio => "◉",
            Tab::Tags => "🔎",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Tab::Overview => "Επισκόπηση",
            Tab::Health => "Έλεγχος υγείας",
            Tab::Rename => "Μετονομασία αρχείων",
            Tab::Edit => "Επεξεργασία tags",
            Tab::Covers => "Εξώφυλλα",
            Tab::Analysis => "Ανάλυση ήχου",
            Tab::Genres => "Είδη (Genres)",
            Tab::Dupes => "Διπλότυπα",
            Tab::Convert => "Μετατροπή MP3 320",
            Tab::Repair => "Επισκευή MP3",
            Tab::Audio => "Έλεγχος ήχου",
            Tab::Tags => "Προβολή tags",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Tab::Overview => "Επισκόπηση βιβλιοθήκης",
            Tab::Health => "Έλεγχος υγείας βιβλιοθήκης",
            Tab::Rename => "Διόρθωση ονομάτων αρχείων",
            Tab::Edit => "Επεξεργασία tags",
            Tab::Covers => "Εξώφυλλα",
            Tab::Analysis => "Ανάλυση ήχου (Genre · Key · BPM)",
            Tab::Genres => "Είδη (Genres)",
            Tab::Dupes => "Διπλότυπα",
            Tab::Convert => "Μετατροπή σε MP3 320 kbps",
            Tab::Repair => "Επισκευή MP3",
            Tab::Audio => "Έλεγχος ήχου και ψεύτικα bitrates",
            Tab::Tags => "Όλα τα tags",
        }
    }
    fn color(self) -> egui::Color32 {
        match self {
            Tab::Overview => theme::ACCENT,
            Tab::Health => theme::OK,
            Tab::Rename => theme::ACCENT,
            Tab::Edit => theme::PINK,
            Tab::Covers => theme::ORANGE,
            Tab::Analysis => theme::BLUE,
            Tab::Genres => theme::PINK,
            Tab::Dupes => theme::CYAN,
            Tab::Convert => theme::GREEN,
            Tab::Repair => theme::WARN,
            Tab::Audio => theme::DANGER,
            Tab::Tags => theme::CYAN,
        }
    }
    fn blurb(self) -> &'static str {
        match self {
            Tab::Overview => "Μια ματιά στην κατάσταση της μουσικής σου",
            Tab::Health => "Τι λείπει και τι είναι ύποπτο σε όλη τη βιβλιοθήκη, και με ποια σειρά να το διορθώσεις.",
            Tab::Rename => "Σωστά ονόματα αρχείων: κεφαλαία, κενά, αφαίρεση αρίθμησης, καθαρισμός σκουπιδιών. Τίποτα δεν αλλάζει πριν εγκρίνεις.",
            Tab::Edit => "Μαζικά εργαλεία: tags από όνομα αρχείου και αντίστροφα, ορθογραφία καλλιτεχνών, εύρεση/αντικατάσταση, κεφαλαία, μορφή Key. Με προεπισκόπηση και αναίρεση.",
            Tab::Dupes => "Αρχεία με ακριβώς το ίδιο περιεχόμενο ή τον ίδιο ήχο. Κράτα ένα από κάθε ομάδα· τα υπόλοιπα πηγαίνουν σε καραντίνα/κάδο.",
            Tab::Covers => "Προσθήκη εξωφύλλου από φάκελο ή internet (Deezer, iTunes, MusicBrainz, Discogs, Last.fm). Ό,τι δεν βρεθεί το επιλέγεις εσύ.",
            Tab::Analysis => "Genre (MAEST), τονικότητα (OpenKeyScan), BPM (DeepRhythm) και μετρήσεις ήχου → γράφονται στα tags.",
            Tab::Convert => "Μετατροπή FLAC / WAV / M4A / OGG… σε MP3 CBR 320 kbps (LAME), με μεταφορά tags και εξωφύλλου.",
            Tab::Repair => "Διάγνωση και επισκευή MP3: ελληνικά στα tags, σκουπίδια, ID3v1/APE, Xing header, κωδικοποίηση εξωφύλλου. Ο ήχος μένει ίδιος.",
            Tab::Audio => "Φθαρμένα/κομμένα αρχεία, σιωπή, clipping και ανίχνευση «ψεύτικων» bitrates από το φάσμα του ήχου.",
            Tab::Tags => "Προβολή ΟΛΩΝ των tags κάθε αρχείου (ID3, Vorbis, MP4…) με ταξινόμηση ανά στήλη, φίλτρο και εξαγωγή CSV. Μόνο ανάγνωση.",
            Tab::Genres => "Ένωση, μετονομασία και διαγραφή genres· αυτόματη εύρεση παρόμοιων και διόρθωση ονομάτων.",
        }
    }
}

enum ScanMsg {
    Done(Vec<Track>),
}

/// "Focus" on a subset of the library (e.g. only the files that failed to read).
struct Scope {
    label: String,
    paths: std::collections::HashSet<std::path::PathBuf>,
}

struct ScanJob {
    rx: Receiver<ScanMsg>,
    done: Arc<AtomicUsize>,
    total: Arc<AtomicUsize>,
    stage: Arc<std::sync::Mutex<String>>,
}

/// Lists every audio file under the roots (same rules for scanning and for the live verification).
fn discover(roots: &[PathBuf], recursive: bool, mut progress: impl FnMut(usize)) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for r in roots {
        let mut w = WalkDir::new(r).follow_links(false);
        if !recursive {
            w = w.max_depth(1);
        }
        for e in w.into_iter().filter_map(|e| e.ok()) {
            if !e.file_type().is_file() {
                continue;
            }
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') && name.ends_with(".tideup-tmp") || name.ends_with(".~part.mp3") || name.ends_with(".tideup-part") {
                continue;
            }
            if util::is_audio(p) && seen.insert(p.to_path_buf()) {
                paths.push(p.to_path_buf());
                if paths.len() % 200 == 0 {
                    progress(paths.len());
                }
            }
        }
    }
    paths
}

type RefreshResult = (Vec<PathBuf>, Vec<PathBuf>, Vec<Track>);

pub struct App {
    settings: Settings,
    lib: Library,
    tab: Tab,
    rename: RenameTab,
    dupes: DupesTab,
    covers: CoversTab,
    analysis: AnalysisTab,
    convert: ConvertTab,
    genres: GenresTab,
    tags: TagsTab,
    repair: RepairTab,
    edit: EditTab,
    audio: AudioTab,
    health: HealthTab,
    scope: Option<Scope>,
    scoped: Library,
    scope_dirty: bool,
    stats: Option<(u64, crate::model::LibStats)>,
    refresh_q: std::collections::VecDeque<Receiver<RefreshResult>>,
    verify: Option<Receiver<(Vec<PathBuf>, Vec<PathBuf>)>>,
    last_verify: Instant,
    was_focused: bool,
    scan: Option<ScanJob>,
    toasts: Vec<(String, Instant)>,
    show_settings: bool,
    show_journal: bool,
    show_jobs: bool,
    session_folders: bool,
    session_journal: bool,
    session_keys: bool,
    last_save: Instant,
    first_frame: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings = Settings::load();
        let _ = &cc.egui_ctx;
        let mut app = App {
            settings,
            lib: Library::default(),
            scope: None,
            scoped: Library::default(),
            scope_dirty: false,
            stats: None,
            refresh_q: Default::default(),
            verify: None,
            last_verify: Instant::now(),
            was_focused: true,
            tab: Tab::Overview,
            rename: Default::default(),
            dupes: Default::default(),
            covers: Default::default(),
            analysis: Default::default(),
            convert: Default::default(),
            genres: Default::default(),
            tags: Default::default(),
            repair: Default::default(),
            edit: Default::default(),
            audio: Default::default(),
            health: Default::default(),
            scan: None,
            toasts: vec![],
            show_settings: false,
            show_journal: false,
            show_jobs: false,
            session_folders: true,
            session_journal: false,
            session_keys: false,
            last_save: Instant::now(),
            first_frame: true,
        };
        // testing aid: TIDEUP_OPEN=<folder> pre-opens a folder, TIDEUP_TAB=<1..9> selects a page
        if let Ok(f) = std::env::var("TIDEUP_OPEN") {
            app.settings.folders.push(PathBuf::from(f));
        }
        if let Some(n) = std::env::var("TIDEUP_TAB").ok().and_then(|v| v.parse::<usize>().ok()) {
            if let Some(t) = Tab::ALL.get(n.wrapping_sub(1)) {
                app.tab = *t;
            }
        }
        if !app.settings.folders.is_empty() {
            app.start_scan(&cc.egui_ctx);
        }
        app
    }

    fn toast(&mut self, s: impl Into<String>) {
        self.toasts.push((s.into(), Instant::now()));
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.scan.is_some() {
            return;
        }
        let roots: Vec<PathBuf> = self.settings.folders.iter().filter(|p| p.is_dir()).cloned().collect();
        let recursive = self.settings.recursive;
        let threads = self.settings.threads.max(1);
        let (tx, rx) = channel();
        let done = Arc::new(AtomicUsize::new(0));
        let total = Arc::new(AtomicUsize::new(0));
        let stage = Arc::new(std::sync::Mutex::new("Αναζήτηση αρχείων…".to_string()));
        let (d2, t2, s2, ctx2) = (done.clone(), total.clone(), stage.clone(), ctx.clone());
        std::thread::spawn(move || {
            let (t3, s3, c3) = (t2.clone(), s2.clone(), ctx2.clone());
            let paths = discover(&roots, recursive, |n| {
                t3.store(n, Ordering::Relaxed);
                *s3.lock().unwrap() = format!("Αναζήτηση αρχείων… ({n} βρέθηκαν) — ανάγνωση");
                c3.request_repaint();
            });
            t2.store(paths.len(), Ordering::Relaxed);
            *s2.lock().unwrap() = "Ανάγνωση tags…".into();
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let cache = crate::cache::ScanCache::load();
            let tracks: Vec<Track> = pool.install(|| {
                paths
                    .par_iter()
                    .map(|p| {
                        let t = match std::fs::metadata(p).ok().and_then(|md| cache.get(p, md.len(), util::mtime_secs(&md))) {
                            Some(t) => t,
                            None => tags::read_track(p),
                        };
                        let n = d2.fetch_add(1, Ordering::Relaxed) + 1;
                        if n % 50 == 0 {
                            ctx2.request_repaint();
                        }
                        t
                    })
                    .collect()
            });
            // the result is shown immediately; the (slow) cache file is written afterwards in the background
            let for_cache = tracks.clone();
            let _ = tx.send(ScanMsg::Done(tracks));
            ctx2.request_repaint();
            cache.save(&for_cache, &roots);
        });
        self.scan = Some(ScanJob { rx, done, total, stage });
    }

    fn handle_actions(&mut self, actions: Vec<AppAction>, ctx: &egui::Context) {
        for a in actions {
            match a {
                AppAction::Toast(s) => self.toast(s),
                AppAction::RescanAll => self.start_scan(ctx),
                AppAction::File { op, paths } => self.file_op(op, paths, ctx),
                AppAction::GotoScoped { key, label, paths } => {
                    if let Some(t) = Tab::from_key(key) {
                        self.tab = t;
                        self.set_scope(Some(Scope { label, paths: paths.into_iter().collect() }));
                    }
                }
                AppAction::Goto(k) => {
                    if let Some(t) = Tab::from_key(k) {
                        self.tab = t;
                    }
                }
                AppAction::Refresh { removed, changed } => {
                    // tags are re-read on a worker thread (thousands of files must never freeze the window)
                    let (tx, rx) = channel();
                    let c2 = ctx.clone();
                    std::thread::spawn(move || {
                        let new: Vec<Track> = changed.par_iter().filter(|p| p.is_file()).map(|p| tags::read_track(p)).collect();
                        let _ = tx.send((removed, changed, new));
                        c2.request_repaint();
                    });
                    self.refresh_q.push_back(rx);
                }
            }
        }
    }

    /// Compares the files on disk with the library (path, size, modification time) on a worker thread.
    fn start_verify(&mut self, ctx: &egui::Context) {
        self.last_verify = Instant::now();
        let roots: Vec<PathBuf> = self.settings.folders.iter().filter(|p| p.is_dir()).cloned().collect();
        if roots.is_empty() {
            return;
        }
        let recursive = self.settings.recursive;
        let known: std::collections::HashMap<PathBuf, (u64, i64)> = self.lib.tracks.iter().map(|t| (t.path.clone(), (t.size, t.mtime))).collect();
        let (tx, rx) = channel();
        let c2 = ctx.clone();
        std::thread::spawn(move || {
            let found = discover(&roots, recursive, |_| {});
            let mut changed = vec![];
            let mut seen = std::collections::HashSet::with_capacity(found.len());
            for p in found {
                match (known.get(&p), std::fs::metadata(&p)) {
                    (Some(&(sz, mt)), Ok(md)) if md.len() == sz && util::mtime_secs(&md) == mt => {}
                    (_, Ok(_)) => changed.push(p.clone()),
                    _ => {}
                }
                seen.insert(p);
            }
            let removed: Vec<PathBuf> = known.keys().filter(|p| !seen.contains(*p)).cloned().collect();
            let _ = tx.send((removed, changed));
            c2.request_repaint();
        });
        self.verify = Some(rx);
    }

    fn apply_refresh_result(&mut self, removed: Vec<PathBuf>, changed: Vec<PathBuf>, new: Vec<Track>) {
        {
            {
                {
                    // paths that no longer exist disappear as well
                    let mut rm = removed.clone();
                    rm.extend(changed.iter().filter(|p| !p.is_file()).cloned());
                    self.lib.apply_refresh(&rm, new);
                    self.scope_dirty = true;
                    self.rename.on_refresh(&removed, &changed);
                    self.dupes.on_refresh(&removed, &changed);
                    self.covers.on_refresh(&removed, &changed);
                    self.analysis.on_refresh(&removed, &changed);
                    self.convert.on_refresh(&removed, &changed);
                    self.genres.on_refresh(&removed, &changed);
                    self.tags.on_refresh(&removed, &changed);
                    self.repair.on_refresh(&removed, &changed);
                    self.edit.on_refresh(&removed, &changed);
                    self.audio.on_refresh(&removed, &changed);
                    self.health.on_refresh(&removed, &changed);
                }
            }
        }
    }

    fn open_folders(&mut self, ctx: &egui::Context) {
        if let Some(dirs) = rfd::FileDialog::new().set_title("Διάλεξε φακέλους με μουσική").pick_folders() {
            for d in dirs {
                if !self.settings.folders.contains(&d) {
                    self.settings.folders.push(d);
                }
            }
            self.start_scan(ctx);
        }
    }

    fn header(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("header").frame(egui::Frame::none().fill(theme::HEADER).inner_margin(egui::Margin::symmetric(16.0, 10.0)).stroke(egui::Stroke::new(1.0, theme::BORDER))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("♪").size(30.0).color(theme::ACCENT));
                ui.label(RichText::new("Music Library Tide Up").size(26.0).strong().color(theme::TEXT));
                ui.add_space(14.0);
                if ui.add(theme::primary_btn("📂 Άνοιγμα φακέλου")).clicked() {
                    self.open_folders(ctx);
                }
                let busy = self.scan.is_some();
                if ui.add_enabled(!busy && !self.settings.folders.is_empty(), egui::Button::new("↻ Επανασάρωση")).clicked() {
                    self.start_scan(ctx);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("⚙ Ρυθμίσεις").clicked() {
                        self.show_settings = true;
                    }
                    ui.checkbox(&mut self.settings.recursive, "Και υποφάκελοι");
                });
            });
            if !self.settings.folders.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let mut rm = None;
                    for (i, f) in self.settings.folders.iter().enumerate() {
                        ui.add(egui::Label::new(RichText::new(format!("📁 {}", f.display())).color(theme::TEXT_SOFT).background_color(theme::CARD)));
                        if ui.small_button("✕").on_hover_text("Αφαίρεση φακέλου από τη λίστα").clicked() {
                            rm = Some(i);
                        }
                    }
                    if let Some(i) = rm {
                        self.settings.folders.remove(i);
                    }
                });
            }
        });
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("nav").exact_width(274.0).resizable(false).frame(egui::Frame::none().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(10.0, 14.0)).stroke(egui::Stroke::new(1.0, theme::BORDER))).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (i, t) in Tab::ALL.iter().enumerate() {
                let sel = self.tab == *t;
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), egui::Sense::click());
                let hover = resp.hovered();
                if sel || hover {
                    let fill = if sel { egui::Color32::from_rgb(0x22, 0x28, 0x4a) } else { egui::Color32::from_rgb(0x1c, 0x21, 0x32) };
                    ui.painter().rect_filled(rect, 10.0, fill);
                }
                if sel {
                    let bar = egui::Rect::from_min_size(rect.left_top() + egui::vec2(0.0, 8.0), egui::vec2(4.0, rect.height() - 16.0));
                    ui.painter().rect_filled(bar, 2.0, t.color());
                }
                let cy = rect.center().y;
                ui.painter().text(egui::pos2(rect.left() + 26.0, cy), egui::Align2::CENTER_CENTER, t.icon(), egui::FontId::proportional(22.0), t.color());
                ui.painter().text(egui::pos2(rect.left() + 52.0, cy), egui::Align2::LEFT_CENTER, t.name(), egui::FontId::proportional(17.0), if sel { egui::Color32::WHITE } else { theme::TEXT });
                ui.painter().text(egui::pos2(rect.right() - 12.0, cy), egui::Align2::RIGHT_CENTER, format!("{}", i + 1), egui::FontId::proportional(13.0), theme::DIM);
                if resp.clicked() {
                    self.tab = *t;
                }
            }
            });
        });
    }

    fn file_op(&mut self, op: crate::ui::FileOp, paths: Vec<std::path::PathBuf>, ctx: &egui::Context) {
        use crate::journal::{self, Op};
        use crate::ui::FileOp;
        use std::process::Command;
        let Some(first) = paths.first().cloned() else { return };
        match op {
            FileOp::CopyPath => {
                ctx.copy_text(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n"));
                self.toast("Η διαδρομή αντιγράφηκε στο πρόχειρο");
            }
            FileOp::Open => {
                #[cfg(windows)]
                let r = Command::new("cmd").args(["/C", "start", ""]).arg(&first).spawn();
                #[cfg(target_os = "macos")]
                let r = Command::new("open").arg(&first).spawn();
                #[cfg(all(unix, not(target_os = "macos")))]
                let r = Command::new("xdg-open").arg(&first).spawn();
                if let Err(e) = r {
                    self.toast(format!("Δεν άνοιξε: {e}"));
                }
            }
            FileOp::Reveal => {
                #[cfg(windows)]
                let r = Command::new("explorer").arg(format!("/select,{}", first.display())).spawn();
                #[cfg(target_os = "macos")]
                let r = Command::new("open").arg("-R").arg(&first).spawn();
                #[cfg(all(unix, not(target_os = "macos")))]
                let r = Command::new("xdg-open").arg(first.parent().unwrap_or(&first)).spawn();
                if let Err(e) = r {
                    self.toast(format!("Δεν άνοιξε ο φάκελος: {e}"));
                }
            }
            FileOp::Focus => {
                let label = if paths.len() > 1 { format!("{} επιλεγμένα αρχεία", paths.len()) } else { format!("αρχείο {}", first.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()) };
                self.set_scope(Some(Scope { label, paths: paths.into_iter().collect() }));
            }
            FileOp::CopyTo | FileOp::MoveTo => {
                let Some(dir) = rfd::FileDialog::new().set_title(if op == FileOp::CopyTo { "Αντιγραφή σε φάκελο" } else { "Μετακίνηση σε φάκελο" }).pick_folder() else { return };
                let (mut done, mut ops, mut gone, mut errs) = (0, vec![], vec![], vec![]);
                for src in &paths {
                    let Some(name) = src.file_name() else { continue };
                    let dst = crate::util::unique_path(&dir.join(name)); // never overwrites
                    let r: anyhow::Result<()> = if op == FileOp::CopyTo {
                        std::fs::copy(src, &dst).map_err(Into::into).and_then(|n| {
                            if n == std::fs::metadata(src)?.len() { Ok(()) } else { Err(anyhow::anyhow!("το μέγεθος του αντιγράφου διαφέρει")) }
                        })
                    } else {
                        crate::util::move_file(src, &dst)
                    };
                    match r {
                        Ok(()) => {
                            done += 1;
                            if op == FileOp::MoveTo {
                                ops.push(Op::Rename { from: src.clone(), to: dst });
                                gone.push(src.clone());
                            }
                        }
                        Err(e) => errs.push(format!("{}: {e:#}", src.display())),
                    }
                }
                if !ops.is_empty() {
                    journal::record("Μετακίνηση αρχείων", ops);
                }
                let mut msg = format!("{} {done} αρχεία → {}", if op == FileOp::CopyTo { "Αντιγράφηκαν" } else { "Μετακινήθηκαν" }, dir.display());
                if let Some(e) = errs.first() {
                    msg.push_str(&format!(" · σφάλμα: {e}"));
                }
                self.toast(msg);
                if !gone.is_empty() {
                    self.handle_actions(vec![AppAction::Refresh { removed: gone, changed: vec![] }], ctx);
                }
            }
            FileOp::Quarantine | FileOp::Recycle => {
                let (mut ops, mut gone, mut errs) = (vec![], vec![], vec![]);
                for src in &paths {
                    let r = if op == FileOp::Quarantine {
                        crate::util::quarantine(src, &self.settings.quarantine_root()).map(|moved| ops.push(Op::Quarantine { orig: src.clone(), moved }))
                    } else {
                        crate::util::recycle(src)
                    };
                    match r {
                        Ok(()) => gone.push(src.clone()),
                        Err(e) => errs.push(format!("{e:#}")),
                    }
                }
                if !ops.is_empty() {
                    journal::record("Διαγραφή στην καραντίνα", ops);
                }
                let mut msg = if op == FileOp::Quarantine { format!("{} αρχεία στην καραντίνα (αναίρεση από τη μπάρα κάτω)", gone.len()) } else { format!("{} αρχεία στον κάδο ανακύκλωσης", gone.len()) };
                if let Some(e) = errs.first() {
                    msg.push_str(&format!(" · σφάλμα: {e}"));
                }
                self.toast(msg);
                if !gone.is_empty() {
                    self.handle_actions(vec![AppAction::Refresh { removed: gone, changed: vec![] }], ctx);
                }
            }
        }
    }

    fn set_scope(&mut self, sc: Option<Scope>) {
        self.scope = sc;
        self.scope_dirty = true;
        self.rebuild_scope();
        // every page re-reads the (now different) list of files
        self.rename.on_refresh(&[], &[]);
        self.dupes.on_refresh(&[], &[]);
        self.covers.on_refresh(&[], &[]);
        self.analysis.on_refresh(&[], &[]);
        self.convert.on_refresh(&[], &[]);
        self.genres.on_refresh(&[], &[]);
        self.tags.on_refresh(&[], &[]);
        self.repair.on_refresh(&[], &[]);
        self.edit.on_refresh(&[], &[]);
        self.audio.on_refresh(&[], &[]);
        self.health.on_refresh(&[], &[]);
    }

    fn rebuild_scope(&mut self) {
        self.scope_dirty = false;
        if let Some(sc) = &self.scope {
            let tracks: Vec<Track> = self.lib.tracks.iter().filter(|t| sc.paths.contains(&t.path)).cloned().collect();
            self.scoped = Library::new(self.lib.roots.clone(), tracks);
        } else {
            self.scoped = Library::default();
        }
    }

    /// Banner shown above a page while it is focused on a subset of files. Returns true when the user clears the focus.
    fn scope_banner(&self, ui: &mut egui::Ui) -> bool {
        let Some(sc) = &self.scope else { return false };
        let mut clear = false;
        egui::Frame::none().fill(theme::ACCENT.gamma_multiply(0.22)).rounding(10.0).stroke(egui::Stroke::new(1.0, theme::ACCENT)).inner_margin(egui::Margin::symmetric(14.0, 8.0)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("🎯").size(20.0).color(theme::ACCENT));
                ui.label(RichText::new(format!("Εστίαση: {} — {} αρχεία (όλες οι ενέργειες αφορούν μόνο αυτά)", sc.label, self.scoped.len())).size(16.0).strong().color(theme::TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(theme::primary_btn("✕ Εμφάνιση όλων των αρχείων")).clicked() {
                        clear = true;
                    }
                });
            });
        });
        ui.add_space(8.0);
        clear
    }

    fn page_header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(self.tab.icon()).size(34.0).color(self.tab.color()));
            ui.vertical(|ui| {
                ui.label(RichText::new(self.tab.title()).size(26.0).strong().color(theme::TEXT));
                ui.label(RichText::new(self.tab.blurb()).size(15.0).color(theme::TEXT_SOFT));
            });
        });
        ui.add_space(8.0);
    }

    fn stats(&mut self) -> &crate::model::LibStats {
        if self.stats.as_ref().map(|(g, _)| *g) != Some(self.lib.gen) {
            self.stats = Some((self.lib.gen, crate::model::LibStats::of(&self.lib.tracks)));
        }
        &self.stats.as_ref().unwrap().1
    }

    fn overview(&mut self, ui: &mut egui::Ui) {
        let st = self.stats().clone();
        let (n, size, dur, no_cover, no_genre, no_bpm, no_key, bad, mp3, convertible, fmts) = (st.n, st.size, st.dur, st.no_cover, st.no_genre, st.no_bpm, st.no_key, st.bad, st.mp3, st.convertible, st.fmts);
        type Pred = fn(&Track) -> bool;
        let mut go: Option<(Tab, Pred, String)> = None;
        let stats: Vec<(&str, String, String, egui::Color32, Option<(Tab, Pred)>)> = vec![
            ("🎵", n.to_string(), "αρχεία".into(), theme::ACCENT, None),
            ("💾", util::human_size(size), "συνολικό μέγεθος".into(), theme::BLUE, None),
            ("⏱", util::fmt_duration(dur), "συνολική διάρκεια".into(), theme::CYAN, None),
            ("🖼", no_cover.to_string(), "χωρίς εξώφυλλο".into(), theme::ORANGE, Some((Tab::Covers, |t| t.readable() && !t.has_cover))),
            ("🏷", no_genre.to_string(), "χωρίς genre".into(), theme::PINK, Some((Tab::Analysis, |t| t.readable() && t.genres.is_empty()))),
            ("♩", no_bpm.to_string(), "χωρίς BPM".into(), theme::BLUE, Some((Tab::Analysis, |t| t.readable() && t.bpm.is_none()))),
            ("🔑", no_key.to_string(), "χωρίς Key".into(), theme::GREEN, Some((Tab::Analysis, |t| t.readable() && t.key.trim().is_empty()))),
            ("⇄", convertible.to_string(), "προς μετατροπή σε MP3".into(), theme::GREEN, Some((Tab::Convert, |t| matches!(t.ext.as_str(), "flac" | "wav" | "m4a" | "ogg" | "aiff" | "aif" | "wv")))),
            ("🛠", mp3.to_string(), "MP3 για διάγνωση".into(), theme::WARN, Some((Tab::Repair, |t| t.ext == "mp3"))),
            ("⚠", bad.to_string(), "με πρόβλημα στα tags".into(), theme::DANGER, Some((Tab::Repair, |t| t.error.is_some()))),
        ];
        let per_row = (((ui.available_width() + 12.0) / 252.0) as usize).max(1);
        ui.spacing_mut().item_spacing = egui::vec2(12.0, 12.0);
        for chunk in stats.chunks(per_row) {
            ui.horizontal(|ui| {
                for (icon, big, small, col, target) in chunk.iter().cloned() {
                    let r = egui::Frame::none().fill(theme::CARD).rounding(12.0).stroke(egui::Stroke::new(1.0, theme::BORDER)).inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
                        ui.set_width(210.0);
                        ui.set_height(70.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon).size(30.0).color(col));
                            ui.vertical(|ui| {
                                ui.label(RichText::new(big).size(24.0).strong().color(theme::TEXT));
                                ui.label(RichText::new(small.as_str()).size(14.0).color(theme::MUTED));
                            });
                        });
                    });
                    if target.is_some() {
                        let resp = r.response.interact(egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.clicked() {
                            go = target.map(|(t, f)| (t, f, small.clone()));
                        }
                    }
                }
            });
        }
        ui.add_space(4.0);
        theme::muted(ui, "Οι αριθμοί δείχνουν ό,τι υπάρχει στα tags των αρχείων τη στιγμή της τελευταίας σάρωσης (ανανεώνονται και αυτόματα όταν αλλάζουν αρχεία).");
        if st.bad > 0 {
            theme::muted(ui, &format!("⚠ {} αρχεία έχουν tag που η εφαρμογή δεν διαβάζει σωστά (π.χ. άκυρη κωδικοποίηση) — η «Επισκευή MP3» τα διορθώνει. {} από αυτά δεν διαβάζονται καθόλου και δεν μετρούν στα «χωρίς …».", st.bad, st.unreadable));
        }
        ui.add_space(8.0);
        widgets::card(ui, |ui| {
            widgets::section(ui, "📦", "Μορφές αρχείων", theme::ACCENT);
            ui.horizontal_wrapped(|ui| {
                for (k, v) in &fmts {
                    ui.label(RichText::new(format!("{k}: {v}")).size(16.0).color(theme::TEXT_SOFT).background_color(theme::PANEL));
                }
            });
        });
        if let Some((t, f, label)) = go {
            let paths = self.lib.tracks.iter().filter(|x| f(x)).map(|x| x.path.clone()).collect();
            self.tab = t;
            self.set_scope(Some(Scope { label, paths }));
        }
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.add_space(8.0);
        egui::Frame::none().fill(theme::CARD).rounding(14.0).stroke(egui::Stroke::new(1.0, theme::BORDER)).inner_margin(egui::Margin::same(24.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(240.0);
            ui.vertical_centered(|ui| {
                ui.add_space(30.0);
                ui.label(RichText::new("📂").size(64.0).color(theme::ACCENT));
                ui.label(RichText::new("Άνοιξε έναν φάκελο με μουσική").size(22.0).color(theme::TEXT_SOFT));
                ui.label(RichText::new("Διαβάζονται όλα τα αρχεία (MP3, FLAC, M4A, OGG, OPUS, WAV…) και οι υποφάκελοι. Τίποτα δεν αλλάζει πριν εγκρίνεις· όλα αναιρούνται.").size(15.0).color(theme::DIM));
                ui.add_space(12.0);
                if ui.add(theme::primary_btn("📂 Επιλογή φακέλου")).clicked() {
                    self.open_folders(ctx);
                }
            });
        });
    }

    fn save_diagnostic(&mut self) {
        let st = self.stats().clone();
        let text = crate::diag::report_for(&self.lib.tracks, &st, &self.settings);
        let name = format!("tideup-diagnostic-{}.txt", util::now_stamp());
        if let Some(dest) = rfd::FileDialog::new().set_file_name(&name).add_filter("Κείμενο", &["txt"]).save_file() {
            match std::fs::write(&dest, text) {
                Ok(()) => self.toast(format!("Το διαγνωστικό αποθηκεύτηκε: {}", dest.display())),
                Err(e) => self.toast(format!("Σφάλμα αποθήκευσης διαγνωστικού: {e}")),
            }
        }
    }

    fn bottom(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("bottom").frame(egui::Frame::none().fill(theme::HEADER).inner_margin(egui::Margin::symmetric(16.0, 8.0))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(job) = &self.scan {
                    let st = job.stage.lock().unwrap().clone();
                    ui.spinner();
                    let (d, t) = (job.done.load(Ordering::Relaxed), job.total.load(Ordering::Relaxed));
                    crate::jobs::seen("Σάρωση φακέλων", d, t.max(d + 1));
                    if st.starts_with("Ανάγνωση") && d >= t && t > 0 {
                        ui.label("Ολοκλήρωση…");
                    } else if st.starts_with("Αναζήτηση") {
                        ui.label(st);
                    } else {
                        ui.label(format!("{} {} / {}", st, d, t));
                    }
                } else {
                    if !self.refresh_q.is_empty() || self.verify.is_some() {
                        ui.spinner();
                        ui.label(RichText::new(if self.refresh_q.is_empty() { "έλεγχος αλλαγών…" } else { "ενημέρωση αρχείων…" }).color(theme::MUTED));
                    }
                    let (total, bad) = {
                        let st = self.stats();
                        (st.size, st.bad)
                    };
                    ui.label(format!("🎵 {} αρχεία · {}", self.lib.len(), util::human_size(total)));
                    if bad > 0 {
                        ui.label(RichText::new(format!("⚠ {} με προβλήματα ανάγνωσης", bad)).color(theme::WARN));
                    }
                    if crate::jobs::paused() {
                        ui.label(RichText::new("⏸ Η εργασία είναι σε παύση").color(theme::WARN).strong());
                        if ui.button("▶ Συνέχεια").clicked() {
                            crate::jobs::resume();
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let undo = journal::last_undoable();
                    let label = match &undo {
                        Some((n, c)) => format!("↶ Αναίρεση: {} ({})", n, c),
                        None => "↶ Αναίρεση".into(),
                    };
                    if ui.add_enabled(undo.is_some(), egui::Button::new(label)).clicked() {
                        if let Some(rep) = journal::undo_last() {
                            let mut msg = format!("Αναίρεση «{}»: {} ενέργειες", rep.name, rep.done);
                            if !rep.errors.is_empty() {
                                msg += &format!(" · {} σφάλματα ({})", rep.errors.len(), rep.errors[0]);
                            }
                            self.toast(msg);
                            self.handle_actions(vec![AppAction::Refresh { removed: rep.gone, changed: rep.touched }], ctx);
                        }
                    }
                    if ui.button("🩺 Διαγνωστικό").on_hover_text("Αποθηκεύει ένα αρχείο με την κατάσταση της βιβλιοθήκης, τις ρυθμίσεις και τα τελευταία σφάλματα — για αποστολή σε όποιον σε βοηθά. Περιέχει ονόματα αρχείων, όχι κλειδιά API.").clicked() {
                        self.save_diagnostic();
                    }
                    if ui.button("📜 Καταγραφή").clicked() {
                        self.show_journal = !self.show_journal;
                    }
                    let n = crate::jobs::active();
                    let lbl = if n > 0 { format!("⏳ Εργασίες ({n})") } else { "⏳ Εργασίες".to_string() };
                    if ui.button(lbl).clicked() {
                        self.show_jobs = !self.show_jobs;
                    }
                });
            });
            if let Some((msg, _)) = self.toasts.last() {
                ui.label(RichText::new(msg).color(theme::OK));
            }
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new("Ρυθμίσεις").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            egui::Grid::new("settings_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("Νήματα επεξεργασίας");
                ui.add(egui::Slider::new(&mut self.settings.threads, 1..=16));
                ui.end_row();
                ui.label("Discogs token");
                ui.add(egui::TextEdit::singleline(&mut self.settings.discogs_token).password(true).desired_width(360.0));
                ui.end_row();
                ui.label("AcoustID API key");
                ui.add(egui::TextEdit::singleline(&mut self.settings.acoustid_key).password(true).desired_width(360.0));
                ui.end_row();
                ui.label("Last.fm API key (προαιρετικό)");
                ui.add(egui::TextEdit::singleline(&mut self.settings.lastfm_key).desired_width(360.0));
                ui.end_row();
                ui.label("Φάκελος καραντίνας");
                ui.horizontal(|ui| {
                    ui.label(self.settings.quarantine_root().display().to_string());
                    if ui.button("Αλλαγή…").clicked() {
                        if let Some(d) = rfd::FileDialog::new().pick_folder() {
                            self.settings.quarantine_dir = Some(d);
                        }
                    }
                });
                ui.end_row();
                ui.label("Cache σάρωσης");
                if ui.button("Καθαρισμός cache (πλήρης επανάγνωση στην επόμενη σάρωση)").clicked() {
                    crate::cache::ScanCache::clear();
                }
                ui.end_row();
                ui.label("Συνεδρία (ρυθμίσεις)");
                ui.horizontal(|ui| {
                    if ui.button("💾 Εξαγωγή…").on_hover_text("Αποθήκευση όλων των ρυθμίσεων (και προαιρετικά φακέλων/ιστορικού) σε αρχείο").clicked() {
                        if let Some(p) = rfd::FileDialog::new().set_file_name("tideup-session.json").save_file() {
                            let r = crate::config::export_session(&self.settings, self.session_keys, self.session_folders, self.session_journal).and_then(|t| std::fs::write(&p, t).map_err(Into::into));
                            self.toast(match r {
                                Ok(()) => format!("Η συνεδρία αποθηκεύτηκε: {}", p.display()),
                                Err(e) => format!("Σφάλμα εξαγωγής: {e}"),
                            });
                        }
                    }
                    if ui.button("📂 Εισαγωγή…").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("συνεδρία", &["json"]).pick_file() {
                            let r = std::fs::read_to_string(&p).map_err(anyhow::Error::from).and_then(|t| crate::config::import_session(&self.settings, &t));
                            match r {
                                Ok((s, n)) => {
                                    self.settings = s;
                                    self.settings.save();
                                    self.toast(format!("Η συνεδρία φορτώθηκε{}", if n > 0 { format!(" (+{n} ενέργειες ιστορικού)") } else { String::new() }));
                                }
                                Err(e) => self.toast(format!("Σφάλμα εισαγωγής: {e}")),
                            }
                        }
                    }
                });
                ui.end_row();
                ui.label("Στην εξαγωγή να περιλαμβάνονται");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.session_folders, "φάκελοι");
                    ui.checkbox(&mut self.session_journal, "ιστορικό ενεργειών");
                    ui.checkbox(&mut self.session_keys, "κλειδιά API");
                });
                ui.end_row();
                ui.label("Αντίγραφο .bak πριν από κάθε εγγραφή tags");
                ui.checkbox(&mut self.settings.keep_bak, "");
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Τα αρχεία tags γράφονται πάντα πρώτα σε προσωρινό αντίγραφο, επαληθεύονται και μετά αντικαθιστούν το πρωτότυπο.").color(theme::MUTED));
            ui.label(RichText::new(format!("Ρυθμίσεις: {}", util::app_dir().display())).color(theme::DIM));
        });
        if !open && self.show_settings {
            self.settings.save();
        }
        self.show_settings = open;
    }

    fn jobs_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_jobs;
        egui::Window::new("Κέντρο εργασιών").open(&mut open).default_size([560.0, 360.0]).show(ctx, |ui| {
            let jobs = crate::jobs::snapshot();
            if jobs.is_empty() {
                ui.label("Καμία εργασία ακόμα. Εδώ εμφανίζονται όλες οι εργασίες (σάρωση, ανάλυση, μετατροπή, επισκευή…) με πρόοδο και εκτίμηση χρόνου.");
            }
            if jobs.iter().any(|j| !j.running()) && ui.small_button("Καθαρισμός τελειωμένων").clicked() {
                crate::jobs::clear_finished();
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                for j in jobs.iter().rev() {
                    ui.horizontal(|ui| {
                        if j.running() {
                            ui.spinner();
                        } else {
                            ui.label(RichText::new("✔").color(theme::OK));
                        }
                        ui.label(RichText::new(&j.label).strong());
                        let f = if j.total == 0 { 0.0 } else { j.done as f32 / j.total as f32 };
                        ui.add(egui::ProgressBar::new(f.min(1.0)).desired_width(220.0).text(format!("{}/{}", j.done, j.total)));
                        let el = j.ended.unwrap_or_else(Instant::now).duration_since(j.started).as_secs();
                        let mut t = format!("{}:{:02}", el / 60, el % 60);
                        if let Some(e) = j.eta() {
                            t += &format!(" · απομένουν ~{}:{:02}", e.as_secs() / 60, e.as_secs() % 60);
                        }
                        ui.label(RichText::new(t).color(theme::MUTED));
                    });
                }
            });
        });
        self.show_jobs = open;
    }

    fn journal_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_journal;
        egui::Window::new("Καταγραφή ενεργειών").open(&mut open).default_size([640.0, 420.0]).show(ctx, |ui| {
            let all = journal::load();
            if all.is_empty() {
                ui.label("Δεν έχει γίνει καμία ενέργεια ακόμα.");
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                for b in all.iter().rev() {
                    ui.label(RichText::new(format!("{} · {} · {} ενέργειες", b.time, b.name, b.ops.len())).strong());
                }
            });
        });
        self.show_journal = open;
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // no sleep while a job is running (a paused job does not need the computer awake)
        crate::jobs::keep_awake((crate::jobs::active() > 0 || self.scan.is_some()) && !crate::jobs::paused());
        if self.first_frame {
            self.first_frame = false;
            self.analysis.startup(ctx, &self.settings);
        }
        // results of background refreshes, applied in submission order
        loop {
            let r = match self.refresh_q.front() {
                Some(rx) => rx.try_recv(),
                None => break,
            };
            match r {
                Ok((rm, ch, new)) => {
                    self.refresh_q.pop_front();
                    self.apply_refresh_result(rm, ch, new);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.refresh_q.pop_front();
                }
                Err(_) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    break;
                }
            }
        }
        // live verification: files added / deleted / modified outside the app
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        let busy_scan = self.scan.is_some();
        if let Some(rx) = &self.verify {
            match rx.try_recv() {
                Ok((rm, ch)) => {
                    self.verify = None;
                    if !rm.is_empty() || !ch.is_empty() {
                        self.toast(format!("Ενημέρωση βιβλιοθήκης: {} νέα/αλλαγμένα, {} αφαιρέθηκαν", ch.len(), rm.len()));
                        self.handle_actions(vec![AppAction::Refresh { removed: rm, changed: ch }], ctx);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.verify = None,
                Err(_) => {}
            }
        } else if !busy_scan && !self.settings.folders.is_empty() && self.refresh_q.is_empty() && crate::jobs::active() == 0 && ((focused && !self.was_focused) || (self.last_verify.elapsed() > Duration::from_secs(std::env::var("TIDEUP_VERIFY_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60)))) {
            self.start_verify(ctx);
        }
        self.was_focused = focused;
        ctx.request_repaint_after(Duration::from_secs(std::env::var("TIDEUP_VERIFY_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(30)));
        // finished scan?
        let mut finished = None;
        if let Some(job) = &self.scan {
            if let Ok(ScanMsg::Done(tracks)) = job.rx.try_recv() {
                finished = Some(tracks);
            }
        }
        if let Some(tracks) = finished {
            self.scan = None;
            let roots = self.settings.folders.clone();
            self.lib = Library::new(roots, tracks);
            self.scope = None;
            let n = self.lib.len();
            self.toast(format!("Βρέθηκαν {} αρχεία μουσικής", n));
            self.rename.on_refresh(&[], &[]);
            self.dupes.on_refresh(&[], &[]);
            self.covers.on_refresh(&[], &[]);
            self.analysis.on_refresh(&[], &[]);
            self.convert.on_refresh(&[], &[]);
            self.genres.on_refresh(&[], &[]);
            self.tags.on_refresh(&[], &[]);
            self.repair.on_refresh(&[], &[]);
            self.edit.on_refresh(&[], &[]);
            self.audio.on_refresh(&[], &[]);
            self.health.on_refresh(&[], &[]);
        }
        self.toasts.retain(|(_, t)| t.elapsed() < Duration::from_secs(12));

        self.header(ctx);
        self.bottom(ctx);
        self.sidebar(ctx);

        let mut panic_tab: Option<Tab> = None;
        let mut actions: Vec<AppAction> = Vec::new();
        egui::CentralPanel::default().frame(egui::Frame::none().fill(theme::BG).inner_margin(egui::Margin::same(18.0))).show(ctx, |ui| {
            self.page_header(ui);
            if self.lib.is_empty() && self.scan.is_none() {
                self.empty_state(ui, ctx);
                return;
            }
            if self.tab == Tab::Overview {
                egui::ScrollArea::vertical().show(ui, |ui| self.overview(ui));
                return;
            }
            if self.scope_dirty {
                self.rebuild_scope();
            }
            if self.scope_banner(ui) {
                self.set_scope(None);
            }
            let libref = if self.scope.is_some() { &self.scoped } else { &self.lib };
            let mut cx = TabCtx { lib: libref, settings: &mut self.settings, egui: ctx, actions: &mut actions };
            let tab = self.tab;
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match tab {
                Tab::Overview => {}
                Tab::Health => self.health.ui(ui, &mut cx),
                Tab::Rename => self.rename.ui(ui, &mut cx),
                Tab::Edit => self.edit.ui(ui, &mut cx),
                Tab::Dupes => self.dupes.ui(ui, &mut cx),
                Tab::Covers => self.covers.ui(ui, &mut cx),
                Tab::Analysis => self.analysis.ui(ui, &mut cx),
                Tab::Convert => self.convert.ui(ui, &mut cx),
                Tab::Genres => self.genres.ui(ui, &mut cx),
                Tab::Tags => self.tags.ui(ui, &mut cx),
                Tab::Repair => self.repair.ui(ui, &mut cx),
                Tab::Audio => self.audio.ui(ui, &mut cx),
            }));
            if res.is_err() {
                panic_tab = Some(tab);
            }
        });
        if let Some(t) = panic_tab {
            self.toast(format!("Εσωτερικό σφάλμα στη σελίδα «{}» — η εφαρμογή συνεχίζει. Λεπτομέρειες στο crash.log (φάκελος ρυθμίσεων)", t.name()));
            let sc = self.scope.take();
            self.set_scope(sc);
        }
        self.analysis.overlay(ctx);
        self.settings_window(ctx);
        self.journal_window(ctx);
        self.jobs_window(ctx);
        if self.show_jobs || crate::jobs::active() > 0 {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        self.handle_actions(actions, ctx);

        if self.last_save.elapsed() > Duration::from_secs(20) {
            self.settings.save();
            self.last_save = Instant::now();
        }
        if self.scan.is_some() || !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.settings.save();
    }
}

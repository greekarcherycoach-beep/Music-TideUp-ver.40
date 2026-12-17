//! "Έλεγχος υγείας": everything missing / suspicious in the library + a guided cleanup order.
use super::widgets::{card, section};
use super::{AppAction, TabCtx};
use crate::edit::{self, ToolKind};
use crate::health::{self, Item, Sev};
use crate::theme;
use eframe::egui::{self, RichText};
use std::collections::HashSet;

#[derive(Default)]
pub struct HealthTab {
    items: Vec<Item>,
    artist_variants: usize,
    dirty: bool,
    computed_for: usize,
    open: HashSet<&'static str>,
}

impl HealthTab {
    pub fn on_refresh(&mut self, _removed: &[std::path::PathBuf], _changed: &[std::path::PathBuf]) {
        self.dirty = true;
    }

    fn recompute(&mut self, cx: &TabCtx) {
        self.items = health::run(&cx.lib.tracks);
        let refs: Vec<&crate::model::Track> = cx.lib.tracks.iter().collect();
        self.artist_variants = edit::artist_map(&refs).len();
        self.computed_for = cx.lib.len();
        self.dirty = false;
    }

    fn count(&self, id: &str) -> usize {
        self.items.iter().find(|i| i.id == id).map(|i| i.paths.len()).unwrap_or(0)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, cx: &mut TabCtx) {
        if self.dirty || self.items.is_empty() || self.computed_for != cx.lib.len() {
            self.recompute(cx);
        }
        let total = cx.lib.len();
        let score = health::score(&self.items, total);
        let mut goto: Option<(&'static str, Option<ToolKind>)> = None;
        let mut scoped: Option<(&'static str, String, Vec<std::path::PathBuf>)> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    let col = if score >= 85 { theme::OK } else if score >= 60 { theme::WARN } else { theme::DANGER };
                    ui.label(RichText::new(format!("{score}%")).size(44.0).strong().color(col));
                    ui.vertical(|ui| {
                        ui.label(RichText::new("αρχεία χωρίς σοβαρή έλλειψη ή λάθος").size(17.0).color(theme::TEXT));
                        theme::muted(ui, &format!("{} αρχεία · βάσει των tags της τελευταίας σάρωσης", total));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("💾 Εξαγωγή CSV").clicked() {
                            if let Some(p) = rfd::FileDialog::new().set_file_name("library-health.csv").save_file() {
                                match std::fs::write(&p, health::csv(&self.items)) {
                                    Ok(()) => cx.toast(format!("Αποθηκεύτηκε: {}", p.display())),
                                    Err(e) => cx.toast(format!("Σφάλμα εγγραφής: {e}")),
                                }
                            }
                        }
                        if ui.button("↻ Επανέλεγχος").clicked() {
                            self.dirty = true;
                        }
                    });
                });
            });
            ui.add_space(8.0);

            // ---- guided cleanup
            card(ui, |ui| {
                section(ui, "▶", "Οδηγός καθαρισμού — προτεινόμενη σειρά", theme::ACCENT);
                theme::muted(ui, "Κάθε βήμα προετοιμάζει το επόμενο (π.χ. σωστά tags πριν την αναζήτηση εξωφύλλων). Κάθε εργαλείο έχει προεπισκόπηση και αναίρεση.");
                let steps: Vec<(&str, &str, usize, &'static str, Option<ToolKind>)> = vec![
                    ("Επισκευή MP3", "κατεστραμμένα αρχεία, ελληνικά, σκουπίδια, Xing", self.count("errors") + self.count("mojibake"), "repair", None),
                    ("Tags από όνομα αρχείου", "αρχεία χωρίς artist/title ή με όνομα που δεν ταιριάζει", self.count("no_artist") + self.count("no_title") + self.count("name_mismatch"), "edit", Some(ToolKind::FromFilename)),
                    ("Κεφαλαία / καθαρισμός tags", "κενά, _, ΟΛΑ ΚΕΦΑΛΑΙΑ", self.count("messy"), "edit", Some(ToolKind::Case)),
                    ("Ορθογραφία καλλιτεχνών", "παραλλαγές του ίδιου ονόματος", self.artist_variants, "edit", Some(ToolKind::ArtistMerge)),
                    ("Συμπλήρωση από internet", "άλμπουμ / έτος / track που λείπουν", self.count("no_album").max(self.count("no_year")), "edit", Some(ToolKind::Online)),
                    ("Εξώφυλλα", "αρχεία χωρίς εξώφυλλο", self.count("no_cover"), "covers", None),
                    ("Ανάλυση ήχου", "genre · key · BPM που λείπουν", self.count("no_genre").max(self.count("no_key")).max(self.count("no_bpm")), "analysis", None),
                    ("Genres", "ένωση και διόρθωση ονομάτων", 0, "genres", None),
                    ("Διπλότυπα", "ίδιος καλλιτέχνης + τίτλος", self.count("dups"), "dupes", None),
                    ("Έλεγχος ήχου", "φθαρμένα, κομμένα, ψεύτικα bitrates", self.count("tiny") + self.count("low_bitrate"), "audio", None),
                    ("Μετατροπή σε MP3 320", "FLAC / WAV / M4A… προς μετατροπή", self.count("not_mp3"), "convert", None),
                ];
                ui.add_space(4.0);
                for (i, (title, desc, n, key, preset)) in steps.into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{}", i + 1)).size(18.0).strong().color(theme::DIM));
                        let (icon, col) = if n == 0 { ("✔", theme::OK) } else { ("●", theme::WARN) };
                        ui.label(RichText::new(icon).size(18.0).color(col));
                        ui.label(RichText::new(title).size(16.0).strong().color(theme::TEXT));
                        ui.label(RichText::new(if n == 0 { "τίποτα εκκρεμεί".to_string() } else { format!("{n} εκκρεμούν — {desc}") }).color(theme::MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Μετάβαση →").clicked() {
                                goto = Some((key, preset));
                            }
                        });
                    });
                }
            });
            ui.add_space(8.0);

            // ---- findings
            card(ui, |ui| {
                section(ui, "♥", "Ευρήματα", theme::CYAN);
                let mut toggle: Option<&'static str> = None;
                for it in &self.items {
                    let n = it.paths.len();
                    ui.horizontal(|ui| {
                        let (icon, col) = if n == 0 { ("✔", theme::OK) } else { match it.sev { Sev::Bad => ("✘", theme::DANGER), Sev::Warn => ("⚠", theme::WARN), Sev::Info => ("ℹ", theme::BLUE) } };
                        ui.label(RichText::new(icon).size(17.0).color(col));
                        ui.label(RichText::new(format!("{n}")).size(17.0).strong().color(if n == 0 { theme::OK } else { theme::TEXT }));
                        ui.label(RichText::new(it.title).size(15.5).color(theme::TEXT));
                        ui.label(RichText::new(format!("· {}", it.hint)).color(theme::DIM));
                        if n > 0 {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Άνοιγμα εργαλείου").clicked() {
                                    scoped = Some((it.goto, it.title.to_string(), it.paths.clone()));
                                }
                                if ui.button(if self.open.contains(it.id) { "Απόκρυψη" } else { "Λίστα" }).clicked() {
                                    toggle = Some(it.id);
                                }
                            });
                        }
                    });
                    if self.open.contains(it.id) {
                        egui::Frame::none().fill(theme::PANEL).rounding(8.0).inner_margin(egui::Margin::same(8.0)).show(ui, |ui| {
                            for p in it.paths.iter().take(100) {
                                ui.label(RichText::new(p.display().to_string()).color(theme::TEXT_SOFT));
                            }
                            if n > 100 {
                                theme::muted(ui, &format!("… και {} ακόμα (δες το CSV)", n - 100));
                            }
                        });
                    }
                }
                if let Some(id) = toggle {
                    if !self.open.remove(id) {
                        self.open.insert(id);
                    }
                }
            });
        });
        if let Some((key, label, paths)) = scoped {
            cx.actions.push(AppAction::GotoScoped { key, label, paths });
        }
        if let Some((key, preset)) = goto {
            if let Some(k) = preset {
                cx.settings.edit.kind = k;
            }
            cx.actions.push(AppAction::Goto(key));
        }
    }
}

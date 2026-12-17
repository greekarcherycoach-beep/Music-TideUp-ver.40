//! Small shared widgets.
use crate::theme;
use eframe::egui::{self, RichText};

/// A pill-shaped toggle used for tabs / mode choices. Returns true when clicked.
pub fn pill(ui: &mut egui::Ui, selected: bool, text: &str) -> bool {
    let (fill, col) = if selected { (theme::GREEN, egui::Color32::WHITE) } else { (egui::Color32::from_rgb(0x2b, 0x30, 0x48), theme::TEXT) };
    ui.add(egui::Button::new(RichText::new(text).color(col).strong()).fill(fill).rounding(16.0).stroke(egui::Stroke::new(1.0, if selected { theme::GREEN } else { theme::BORDER }))).clicked()
}

/// Progress bar with a text label.
pub fn progress(ui: &mut egui::Ui, done: usize, total: usize, label: &str) {
    crate::jobs::seen(label, done, total);
    let f = if total == 0 { 0.0 } else { done as f32 / total as f32 };
    let pausable = crate::jobs::pausable(label) && done < total;
    let paused = pausable && crate::jobs::paused();
    ui.horizontal(|ui| {
        ui.add(egui::ProgressBar::new(f).text(format!("{label}  {done}/{total}")).desired_width((ui.available_width() - 260.0).clamp(200.0, 520.0)));
        if paused {
            ui.label(RichText::new("⏸ σε παύση").color(theme::WARN));
        } else if let Some(e) = crate::jobs::eta_for(label) {
            ui.label(RichText::new(format!("⏱ ~{} ακόμα", crate::jobs::fmt_eta(e))).color(theme::MUTED));
        } else if total > 0 && done < total {
            ui.label(RichText::new("⏱ υπολογισμός χρόνου…").color(theme::DIM));
        }
        if pausable && ui.button(if paused { "▶ Συνέχεια" } else { "⏸ Παύση" }).clicked() {
            crate::jobs::toggle_pause();
        }
    });
    if paused {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
    }
}

/// Card container.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::none()
        .fill(theme::CARD)
        .rounding(12.0)
        .stroke(egui::Stroke::new(1.0, theme::BORDER))
        .inner_margin(egui::Margin::same(16.0))
        .show(ui, add)
        .inner
}

/// Big coloured tab button: coloured icon + title. Returns true when clicked.
pub fn tab_button(ui: &mut egui::Ui, selected: bool, icon: &str, title: &str, color: egui::Color32) -> bool {
    use egui::text::{LayoutJob, TextFormat};
    use egui::{FontFamily, FontId};
    let mut job = LayoutJob::default();
    let (icon_col, text_col) = if selected { (egui::Color32::WHITE, egui::Color32::WHITE) } else { (color, theme::TEXT) };
    job.append(&format!("{icon}  "), 0.0, TextFormat { font_id: FontId::new(19.0, FontFamily::Proportional), color: icon_col, ..Default::default() });
    job.append(title, 0.0, TextFormat { font_id: FontId::new(16.0, FontFamily::Proportional), color: text_col, ..Default::default() });
    let fill = if selected { color } else { egui::Color32::from_rgb(0x24, 0x29, 0x3e) };
    let stroke = if selected { egui::Stroke::new(1.5, egui::Color32::WHITE.gamma_multiply(0.6)) } else { egui::Stroke::new(1.0, color.gamma_multiply(0.55)) };
    ui.add(egui::Button::new(job).fill(fill).stroke(stroke).rounding(10.0).min_size(egui::vec2(0.0, 36.0))).clicked()
}

/// Section title inside a card: coloured icon + bold text.
pub fn section(ui: &mut egui::Ui, icon: &str, text: &str, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).size(20.0).color(color));
        ui.label(RichText::new(text).size(17.0).strong().color(theme::TEXT));
    });
}

/// Options card that can be collapsed (state is remembered per page while the app runs).
pub fn settings_card<R>(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> Option<R> {
    let mut out = None;
    card(ui, |ui| {
        let title = RichText::new("⚙  Ρυθμίσεις (πάτα για κλείσιμο / άνοιγμα)").size(16.0).strong().color(theme::TEXT_SOFT);
        egui::CollapsingHeader::new(title).id_salt(("settings_card", id)).default_open(true).show(ui, |ui| {
            ui.add_space(4.0);
            out = Some(add(ui));
        });
    });
    out
}

/// Selection command from the right-click menu (applied by the tab to the rows it currently shows).
#[derive(Clone, Copy)]
pub enum SelCmd {
    All,
    None,
    Invert,
}

/// Right-click menu with file-manager actions. When the clicked row is one of the checked rows (`sel`), every action
/// applies to all checked rows. Every destructive action is undoable (quarantine / journal) except «Κάδος ανακύκλωσης».
pub fn file_menu(resp: &egui::Response, path: &std::path::Path, sel: &[std::path::PathBuf], actions: &mut Vec<crate::ui::AppAction>) -> Option<SelCmd> {
    use crate::ui::{AppAction, FileOp};
    let mut cmd = None;
    resp.context_menu(|ui| {
        let multi = sel.len() > 1 && sel.iter().any(|p| p == path);
        let p: Vec<std::path::PathBuf> = if multi { sel.to_vec() } else { vec![path.to_path_buf()] };
        let title = if multi { format!("{} επιλεγμένα αρχεία", p.len()) } else { path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() };
        let mut go = |ui: &mut egui::Ui, op: FileOp| {
            actions.push(AppAction::File { op, paths: p.clone() });
            ui.close_menu();
        };
        ui.label(RichText::new(title).strong().color(theme::TEXT_SOFT));
        ui.separator();
        if !multi && ui.button("▶  Άνοιγμα / αναπαραγωγή").clicked() {
            go(ui, FileOp::Open);
        }
        if !multi && ui.button("📂  Εμφάνιση στον φάκελο").clicked() {
            go(ui, FileOp::Reveal);
        }
        if ui.button("📋  Αντιγραφή διαδρομής").clicked() {
            go(ui, FileOp::CopyPath);
        }
        ui.separator();
        if ui.button("⇥  Αντιγραφή σε φάκελο…").clicked() {
            go(ui, FileOp::CopyTo);
        }
        if ui.button("➜  Μετακίνηση σε φάκελο…").clicked() {
            go(ui, FileOp::MoveTo);
        }
        ui.separator();
        if ui.button("🎯  Εστίαση μόνο σε αυτά").clicked() {
            go(ui, FileOp::Focus);
        }
        ui.separator();
        if ui.button(RichText::new("🗑  Διαγραφή στην καραντίνα (αναιρείται)").color(theme::WARN)).clicked() {
            go(ui, FileOp::Quarantine);
        }
        if ui.button(RichText::new("🗑  Στον κάδο ανακύκλωσης του συστήματος").color(theme::DANGER)).clicked() {
            go(ui, FileOp::Recycle);
        }
        ui.separator();
        ui.label(RichText::new("Επιλογή (στις ορατές γραμμές)").small().color(theme::MUTED));
        ui.horizontal(|ui| {
            if ui.button("☑ Όλα").clicked() {
                cmd = Some(SelCmd::All);
                ui.close_menu();
            }
            if ui.button("☐ Κανένα").clicked() {
                cmd = Some(SelCmd::None);
                ui.close_menu();
            }
            if ui.button("⇄ Αντιστροφή").clicked() {
                cmd = Some(SelCmd::Invert);
                ui.close_menu();
            }
        });
    });
    cmd
}

/// Sort key of one table cell.
pub enum Key {
    N(f64),
    S(String),
}

impl Key {
    pub fn s(v: &str) -> Key {
        Key::S(v.to_lowercase())
    }
    pub fn n(v: Option<f64>) -> Key {
        Key::N(v.unwrap_or(f64::NAN))
    }
}

/// Click-to-sort state of one table: click a header to sort, click again to reverse, a third click removes the sorting.
#[derive(Default, Clone)]
pub struct Sort {
    pub col: Option<usize>,
    pub desc: bool,
}

impl Sort {
    pub fn header(&mut self, ui: &mut egui::Ui, idx: usize, label: &str) {
        if label.is_empty() || label == "✔" {
            ui.label(RichText::new(label).strong().color(theme::MUTED));
            return;
        }
        let active = self.col == Some(idx);
        let arrow = if !active { "" } else if self.desc { "  ▼" } else { "  ▲" };
        let text = RichText::new(format!("{label}{arrow}")).strong().color(if active { theme::ACCENT } else { theme::MUTED });
        let r = ui.add(egui::Label::new(text).sense(egui::Sense::click())).on_hover_text("Κλικ: ταξινόμηση");
        if r.clicked() {
            if !active {
                self.col = Some(idx);
                self.desc = false;
            } else if !self.desc {
                self.desc = true;
            } else {
                self.col = None;
            }
        }
    }

    /// Sorts `view` (indices) by the column's key; empty values always go last.
    pub fn apply(&self, view: &mut Vec<usize>, key: impl Fn(usize, usize) -> Key) {
        let Some(c) = self.col else { return };
        let desc = self.desc;
        let mut keyed: Vec<(Key, usize)> = view.iter().map(|&i| (key(i, c), i)).collect();
        keyed.sort_by(|(a, _), (b, _)| {
            use std::cmp::Ordering::*;
            let o = match (a, b) {
                (Key::N(x), Key::N(y)) => match (x.is_nan(), y.is_nan()) {
                    (true, true) => return Equal,
                    (true, false) => return Greater,
                    (false, true) => return Less,
                    _ => x.partial_cmp(y).unwrap_or(Equal),
                },
                (Key::S(x), Key::S(y)) => match (x.is_empty(), y.is_empty()) {
                    (true, true) => return Equal,
                    (true, false) => return Greater,
                    (false, true) => return Less,
                    _ => x.cmp(y),
                },
                _ => Equal,
            };
            if desc { o.reverse() } else { o }
        });
        *view = keyed.into_iter().map(|(_, i)| i).collect();
    }
}

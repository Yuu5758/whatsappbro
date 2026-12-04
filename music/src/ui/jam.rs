//! Inert stub for Listen Together (excluded from embedded WhatsappBro build).

pub type Session = crate::jam::Session;

pub const DEFAULT_MEMBERS: usize = 0;

pub fn dev_hooks(_app: &mut super::App) {}
pub fn dev_script(_app: &mut super::App, _ctx: &egui::Context, _now: f64) {}
pub fn tick(_app: &mut super::App, _ctx: &egui::Context) {}
pub fn open_link(_app: &mut super::App, _code: String, _server: Option<String>) {}
pub fn refused(_app: &super::App, _a: &super::Action) -> bool { false }
pub fn start(_app: &mut super::App) {}
pub fn leave(_app: &mut super::App) {}
pub fn hand_picked(_app: &mut super::App) {}
pub fn rejoin(_app: &mut super::App) {}

pub fn page(_app: &mut super::App, ui: &mut egui::Ui) {
    ui.label("Listen together is disabled in embedded mode.");
}

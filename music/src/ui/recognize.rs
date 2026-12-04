//! Inert stub for Song Recognition / Shazam (excluded from embedded WhatsappBro build).

pub type Recognizing = crate::recognize::Recognizing;

pub fn tick(_app: &mut super::App, _ctx: &egui::Context) {}
pub fn popout(_app: &mut super::App, _ctx: &egui::Context) {}
pub fn inline(_app: &mut super::App, _ctx: &egui::Context) {}
pub fn toggle(_app: &mut super::App) {}
pub fn start(_app: &mut super::App) {}

//! Inert stub for Discord Rich Presence settings (excluded from embedded WhatsappBro build).

pub fn settings(_app: &mut super::App, ui: &mut egui::Ui) {
    ui.label("Discord integration is disabled in embedded mode.");
}

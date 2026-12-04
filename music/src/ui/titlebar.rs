//! Embedded titlebar adapter: WhatsappBro owns the outer OS window frame and
//! caption buttons, so the Music sub-app keeps clean internal spacing and no extra
//! minimize/maximize/close controls.

use egui::{Color32, Id, Pos2, Rect, ResizeDirection, Response, Sense, Ui};

pub const HEIGHT: f32 = 46.0;
pub const NOTCH_BUTTON: egui::Vec2 = egui::vec2(30.0, 24.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Start,
    End,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Choice {
    #[default]
    Custom,
    System,
}

impl Choice {
    pub const ALL: [Self; 2] = [Self::Custom, Self::System];
    pub fn load(_dir: &std::path::Path) -> Self { Self::Custom }
    pub fn save(self, _dir: &std::path::Path) -> std::io::Result<()> { Ok(()) }
    pub fn label(self) -> &'static str {
        match self {
            Self::Custom => "Embedded",
            Self::System => "System",
        }
    }
    pub fn own_here(self) -> bool {
        false
    }
}

pub fn init(_dir: &std::path::Path) {}
pub fn custom() -> bool { false }
pub fn inset() -> bool { false }
pub fn set_hwnd(_hwnd: *mut std::ffi::c_void, _vendor: Option<&str>) {}
#[cfg(target_os = "macos")]
pub fn set_view(_ns_view: *mut std::ffi::c_void) {}
pub fn set_fullscreen(_ctx: &egui::Context, _on: bool) {}
pub fn drop_caption() {}
pub fn dragging() -> bool { false }
pub fn sync(_ctx: &egui::Context, _full: Option<bool>) {}
pub fn window_buttons(_ctx: &egui::Context) {}
pub fn resize_edges(_ctx: &egui::Context) {}
pub fn resize_sides(_ctx: &egui::Context) {}
pub fn drag_area(_ui: &mut Ui, _rect: Rect, _salt: &str) {}
pub fn drag_strip(ui: &Ui, rect: Rect, salt: &str) -> Response {
    ui.interact(rect, Id::new(("music-drag-strip", salt)), Sense::click())
}
pub fn mini_buttons(_ui: &mut Ui, _ctx: &egui::Context, _color: Color32, _pos: Pos2) {}
pub fn below_lights(_ctx: &egui::Context) -> f32 { 0.0 }
pub fn top_margin(normal: i8, _tall: f32) -> i8 { normal }
pub fn edge_inset() -> f32 { 14.0 }
pub fn right_gap(_ctx: &egui::Context, _row: Rect, min: f32) -> f32 { min }
pub fn left_gap(_ctx: &egui::Context, _row: Rect, min: f32) -> f32 { min }
pub fn notch_right(_ctx: &egui::Context) -> f32 { 0.0 }
pub fn notch_shown(_ctx: &egui::Context) -> bool { false }
pub fn notch_slot(_ctx: &egui::Context, _width: f32) -> Option<Rect> { None }
pub fn notch_ui(_ui: &mut Ui, _side: Side, _width: f32) -> Option<Ui> { None }
pub fn notch_button(ui: &mut Ui, _glyph: char, _size: f32, name: &str, _active: bool) -> Response {
    ui.allocate_response(egui::Vec2::ZERO, Sense::click()).on_hover_text(name)
}
pub fn notch_highlight(_ui: &Ui, _rect: Rect, _hover: f32, _down: bool) {}
pub fn buttons_rect(_ctx: &egui::Context) -> Option<Rect> { None }
pub fn rail_min() -> f32 { 0.0 }
pub fn paint_notch(_painter: &egui::Painter, _rect: Rect, _fill: Color32) {}
pub fn begin_resize(_ctx: &egui::Context, _dir: ResizeDirection) {}
pub fn is_dragging_id(_id: Id) -> bool { false }

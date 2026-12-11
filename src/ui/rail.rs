//! The navigation rail on the left of the chat list, as WhatsApp's desktop
//! clients have it: Chats and Calls at the top; Starred, Archived and Locked
//! chats (while there are any), Settings and our own avatar (the account
//! switcher) at the bottom. While the chat list is hidden, the chats'
//! avatars fill the rail between the two, so every chat is still one click
//! away. Beside the list they would only repeat it.

use egui::{Frame, Margin, Rect, Sense, Vec2, pos2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Page};
use crate::theme::{self, Icon, Palette};

use super::focus::{Stop, TabStop};
use super::widgets;

/// Width of the compact icon/avatar rail when the chat list is collapsed.
pub const WIDTH: f32 = 52.0;
/// Width of the Apple macOS/iOS frosted sidebar showing icons, labels, and counts.
pub const WIDE_WIDTH: f32 = 194.0;
/// Height of one compact destination cell.
const CELL: f32 = 48.0;
/// Height of one wide sidebar row pill.
const WIDE_ROW: f32 = 40.0;
/// The lit square behind a compact destination's icon.
const PLATE: f32 = 36.0;
/// A destination's icon.
const ICON: f32 = 21.0;
/// Our avatar at the foot of the compact rail.
const AVATAR: f32 = 30.0;
/// Space between groups/buttons.
const GAP: f32 = 8.0;
/// The least height the chats' avatars take in compact mode.
const MIN_AVATARS: f32 = 64.0;
/// Width of the line between the destinations and the chats' avatars.
const DIVIDER: f32 = 24.0;
/// How far below the window's top the macOS traffic lights end.
const LIGHTS_CLEARANCE: f32 = theme::TOP_BAR_HEIGHT / 2.0 + 12.0;

/// Active width of the navigation sidebar (`WIDE_WIDTH` when expanded alongside
/// the chat list, `WIDTH` when collapsed to icons + avatars).
pub fn current_width(hidden: bool) -> f32 {
    if hidden { WIDTH } else { WIDE_WIDTH }
}

/// Where the rail was laid out, for layout tests.
pub(crate) fn rect_id() -> egui::Id {
    egui::Id::new("nav-rail")
}

/// Stable id of a destination's button, for tests and the demo.
pub fn destination_id(destination: Destination) -> egui::Id {
    egui::Id::new(("nav-rail-destination", destination as u8))
}

/// How far the macOS traffic lights reach past the rail: what a header
/// beside the rail leaves free at its left. Zero elsewhere and in full
/// screen. The caption buttons WhatsappBro draws on the left (GNOME) are not
/// counted here: headers measure their room from `ui::caption_room`.
pub fn lights_overhang(ctx: &egui::Context) -> f32 {
    if !theme::macos_chrome(ctx) {
        return 0.0;
    }
    (theme::traffic_light_inset(ctx) - WIDTH).max(0.0)
}

/// A place the rail leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Chats,
    Calls,
    Status,
    Music,
    Ai,
    Starred,
    Archived,
    Locked,
    Settings,
}

impl Destination {
    /// Whether the window shows this destination now: its icon is lit.
    pub fn lit(self, app: &App) -> bool {
        let chats = app.page == Page::Chats && !app.show_starred;
        match self {
            Self::Chats => chats && !app.show_archived && !app.locked_folder_open(),
            Self::Calls => app.page == Page::Calls,
            Self::Status => app.page == Page::Status,
            Self::Music => app.page == Page::Music,
            Self::Ai => app.page == Page::Ai,
            Self::Starred => app.page == Page::Chats && app.show_starred,
            Self::Archived => chats && app.show_archived,
            Self::Locked => chats && app.locked_folder_open(),
            Self::Settings => matches!(app.page, Page::Settings | Page::Wallpaper),
        }
    }

    /// Whether the rail offers this destination: Archived while chats are
    /// archived and Locked while chats are locked, as their chips used to.
    pub fn offered(self, app: &App) -> bool {
        match self {
            Self::Archived => app.archived_count() > 0 || app.show_archived,
            Self::Locked => app.locked_count() > 0 || app.locked_folder_open(),
            _ => true,
        }
    }

    /// The actions that bring the window here. None of the destinations is
    /// a toggle but Settings, whose button closes it again as Escape does.
    pub fn actions(self, app: &App) -> Vec<Action> {
        let mut actions = Vec::new();
        let to_chats = |actions: &mut Vec<Action>| {
            if app.page != Page::Chats {
                actions.push(Action::Open(Page::Chats));
            }
            if app.show_starred {
                actions.push(Action::ToggleStarred);
            }
        };
        match self {
            Self::Chats => {
                to_chats(&mut actions);
                if app.show_archived {
                    actions.push(Action::ShowArchived(false));
                }
                if app.locked_folder {
                    actions.push(Action::CloseLockedFolder);
                }
            }
            Self::Calls => {
                if app.page != Page::Calls {
                    actions.push(Action::Open(Page::Calls));
                }
            }
            Self::Status => {
                if app.page != Page::Status {
                    actions.push(Action::Open(Page::Status));
                }
            }
            Self::Music => {
                if app.page != Page::Music {
                    actions.push(Action::Open(Page::Music));
                }
            }
            Self::Ai => {
                if app.page != Page::Ai {
                    actions.push(Action::Open(Page::Ai));
                }
            }
            Self::Starred => {
                if app.page != Page::Chats {
                    actions.push(Action::Open(Page::Chats));
                }
                if !app.show_starred {
                    actions.push(Action::ToggleStarred);
                }
            }
            Self::Archived => {
                if !self.lit(app) {
                    to_chats(&mut actions);
                    // The archive opens in the list column, as it did.
                    if !app.sidebar_visible {
                        actions.push(Action::ToggleSidebar);
                    }
                    actions.push(Action::ShowArchived(true));
                }
            }
            Self::Locked => {
                if !self.lit(app) {
                    to_chats(&mut actions);
                    actions.push(Action::OpenLockedFolder);
                }
            }
            Self::Settings => actions.push(Action::ToggleSettings),
        }
        actions
    }
}

/// The Apple macOS/iOS frosted sidebar on the left (`WIDE_WIDTH`) with Phosphor
/// icons, labels, green Updates dot, and tabular counts when `hidden` is false,
/// or the compact 52pt icon/avatar rail (`WIDTH`) when the chat list is hidden.
pub fn show(app: &mut App, ui: &mut egui::Ui, hidden: bool) {
    let palette = app.palette;
    let rail_width = current_width(hidden);
    let panel = egui::Panel::left("chat-rail")
        .resizable(false)
        .exact_size(rail_width)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(if hidden {
                    palette.rail()
                } else {
                    egui::Color32::TRANSPARENT
                })
                .inner_margin(Margin::ZERO),
        );
    let response = panel.show(ui, |ui| {
        if !hidden {
            let full = ui.max_rect();
            ui.painter().add(super::glass::shape(full, 0.0));
            ui.painter()
                .rect_filled(full, 0.0, palette.rail().gamma_multiply(0.92));
        }
        let row_gap = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = ui.available_width();
        let caption_room = super::caption_room(ui.ctx(), ui.max_rect(), 0.0);
        if super::macos_title_strip(app, ui.ctx()) {
            let below = (LIGHTS_CLEARANCE - super::title_strip_height(ui.ctx())).max(GAP);
            let (strip, _) = ui.allocate_exact_size(vec2(width, below), Sense::hover());
            super::titlebar_drag(ui, strip);
        } else if theme::traffic_light_inset(ui.ctx()) > 0.0 {
            let (strip, _) = ui.allocate_exact_size(vec2(width, LIGHTS_CLEARANCE), Sense::hover());
            super::titlebar_drag(ui, strip);
        } else if caption_room.left > 0.0 {
            let (strip, _) = ui.allocate_exact_size(vec2(width, 44.0), Sense::hover());
            super::caption_drag(ui, strip);
        } else {
            ui.add_space(if hidden { GAP } else { 14.0 });
        }

        if hidden {
            let bottom: Vec<Destination> = [
                Destination::Starred,
                Destination::Archived,
                Destination::Locked,
                Destination::Settings,
            ]
            .into_iter()
            .filter(|destination| destination.offered(app))
            .collect();
            let foot = bottom.len() as f32 * (PLATE + GAP) + GAP + AVATAR + GAP;
            let minimum = 5.0 * CELL + foot + CELL + GAP + MIN_AVATARS;
            let height = ui.available_height().max(minimum);
            egui::ScrollArea::vertical()
                .id_salt("navigation-rail")
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .show(ui, |ui| {
                    ui.set_height(height);
                    for destination in [
                        Destination::Chats,
                        Destination::Status,
                        Destination::Calls,
                        Destination::Music,
                        Destination::Ai,
                    ] {
                        destination_button(app, ui, &palette, destination, CELL);
                    }
                    show_list_button(app, ui, &palette);
                    ui.add_space(GAP / 2.0);
                    let line = Rect::from_center_size(
                        ui.cursor().min + vec2(width / 2.0, 0.0),
                        vec2(DIVIDER, 1.0),
                    );
                    ui.painter().rect_filled(line, 0.0, palette.outline);
                    ui.add_space(GAP / 2.0);
                    let middle = (ui.available_height() - foot).max(MIN_AVATARS);
                    ui.allocate_ui_with_layout(
                        vec2(width, middle),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = row_gap;
                            super::chats::compact_list(app, ui);
                        },
                    );
                    let rest = (ui.available_height() - foot).max(0.0);
                    ui.add_space(rest);
                    for destination in bottom {
                        ui.add_space(GAP);
                        destination_button(app, ui, &palette, destination, PLATE);
                    }
                    ui.add_space(GAP);
                    ui.vertical_centered(|ui| {
                        super::accounts::avatar_button(app, ui, AVATAR).tab_stop(Stop::Profile);
                    });
                });
        } else {
            let more: Vec<Destination> = [
                Destination::Archived,
                Destination::Starred,
                Destination::Locked,
            ]
            .into_iter()
            .filter(|destination| destination.offered(app))
            .collect();
            let foot = (WIDE_ROW + 4.0) + 40.0 + 10.0;
            let more_h = if more.is_empty() {
                0.0
            } else {
                28.0 + more.len() as f32 * (WIDE_ROW + 2.0)
            };
            let minimum = 5.0 * (WIDE_ROW + 2.0) + more_h + foot + 12.0;
            let height = ui.available_height().max(minimum);
            egui::ScrollArea::vertical()
                .id_salt("navigation-rail")
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .show(ui, |ui| {
                    ui.set_height(height);
                    // Exact Apple macOS/iOS WhatsApp order: Chats, Updates, Calls, Music, Meta AI
                    for destination in [
                        Destination::Chats,
                        Destination::Status,
                        Destination::Calls,
                        Destination::Music,
                        Destination::Ai,
                    ] {
                        wide_destination_row(app, ui, &palette, destination);
                        ui.add_space(2.0);
                    }
                    if !more.is_empty() {
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.add_space(16.0);
                            theme::text(
                                ui,
                                gettext(app.locale, "More").as_ref(),
                                theme::semibold(11.5),
                                palette.dim,
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.add_space(14.0);
                                    theme::icon(ui, Icon::ChevronDown, 12.0, palette.dim);
                                },
                            );
                        });
                        ui.add_space(6.0);
                        for destination in more {
                            wide_destination_row(app, ui, &palette, destination);
                            ui.add_space(2.0);
                        }
                    }
                    let rest = (ui.available_height() - foot).max(8.0);
                    ui.add_space(rest);
                    wide_destination_row(app, ui, &palette, Destination::Settings);
                    ui.add_space(4.0);
                    super::accounts::sidebar_profile_row(app, ui, 32.0).tab_stop(Stop::Profile);
                    ui.add_space(8.0);
                });
        }
    });
    let rect = response.response.rect;
    ui.ctx().data_mut(|data| data.insert_temp(rect_id(), rect));
    widgets::paint_edge_beside(ui, &palette, rect);
}

/// Wide Apple macOS/iOS sidebar capsule row: `[Icon]  Label          count`.
fn wide_destination_row(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &Palette,
    destination: Destination,
) {
    let lit = destination.lit(app);
    let mut count: usize = 0;
    let mut status_dot = false;
    let (icon, stop, label, tooltip) = match destination {
        Destination::Chats => {
            count = app.unread_chat_count() as usize;
            let name = gettext(app.locale, "Chats").into_owned();
            let tip = format!("{name} ({})", super::keys::label("Ctrl+Shift+1"));
            (Icon::MessageCircle, Stop::Chats, name, tip)
        }
        Destination::Status => {
            status_dot = app.unviewed_status_authors() > 0;
            let name = gettext(app.locale, "Updates").into_owned();
            (Icon::Status, Stop::Status, name.clone(), name)
        }
        Destination::Calls => {
            let name = gettext(app.locale, "Calls").into_owned();
            let tip = format!("{name} ({})", super::keys::label("Ctrl+Shift+2"));
            (Icon::Phone, Stop::Calls, name, tip)
        }
        Destination::Music => {
            let name = gettext(app.locale, "Music").into_owned();
            (Icon::Music, Stop::Music, name.clone(), name)
        }
        Destination::Ai => {
            let name = gettext(app.locale, "Meta AI").into_owned();
            (Icon::AiRing, Stop::Ai, name.clone(), name)
        }
        Destination::Starred => {
            let name = gettext(app.locale, "Starred").into_owned();
            (Icon::Star, Stop::Starred, name.clone(), name)
        }
        Destination::Archived => {
            count = app.archived_count();
            let name = gettext(app.locale, "Archived").into_owned();
            (Icon::Archive, Stop::Archived, name.clone(), name)
        }
        Destination::Locked => {
            let name = gettext(app.locale, "Locked").into_owned();
            (Icon::Lock, Stop::Locked, name.clone(), name)
        }
        Destination::Settings => {
            let name = gettext(app.locale, "Settings").into_owned();
            let tip = super::keys::label("Settings (Ctrl+,)");
            (Icon::Settings, Stop::Settings, name, tip)
        }
    };
    let width = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(vec2(width, WIDE_ROW), Sense::hover());
    let pill = outer.shrink2(vec2(8.0, 0.0));
    let response = ui
        .interact(pill, destination_id(destination), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, pill, 10.0);
    let spoken = match destination {
        Destination::Settings => super::keys::label(if lit {
            "Close settings (Ctrl+,)"
        } else {
            "Settings (Ctrl+,)"
        }),
        _ if count > 0 => format!("{label}, {count}"),
        _ => label.clone(),
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            lit,
            spoken.as_str(),
        )
    });
    if ui.is_rect_visible(pill) {
        let hovered = response.hovered() || response.has_focus();
        let hover_t = crate::motion::hover(ui.ctx(), response.id.with("hover"), hovered);
        let active_t = crate::motion::hover(ui.ctx(), response.id.with("active"), lit);
        if active_t > 0.001 || hover_t > 0.001 {
            let bg = if lit {
                palette.surface_active
            } else {
                palette.surface_hover.gamma_multiply(hover_t.max(active_t))
            };
            ui.painter()
                .rect_filled(pill, egui::CornerRadius::same(12), bg);
            if lit {
                ui.painter().rect_stroke(
                    pill,
                    egui::CornerRadius::same(12),
                    palette.glass_border(),
                    egui::StrokeKind::Inside,
                );
            }
        }
        let icon_center = pos2(pill.left() + 22.0, pill.center().y);
        let icon_rect = Rect::from_center_size(icon_center, Vec2::splat(ICON));
        let fg = if lit {
            palette.text
        } else {
            theme::blend(palette.secondary, palette.text, hover_t)
        };
        let press = if response.is_pointer_button_down_on() {
            0.93
        } else {
            1.0 + 0.03 * hover_t
        };
        theme::paint_icon(ui, icon, icon_rect, ICON * press, fg);
        // Apple macOS/iOS WhatsApp green dot on Updates icon when unviewed statuses exist
        if status_dot {
            let dot_at = pos2(icon_rect.right() - 1.0, icon_rect.top() + 2.0);
            ui.painter().circle_filled(dot_at, 5.0, palette.rail());
            ui.painter().circle_filled(dot_at, 3.6, palette.accent);
        }

        let count_galley = (count > 0).then(|| {
            ui.painter().layout_no_wrap(
                count.to_string(),
                theme::tabular(fastframe_fonts::Weight::Medium, 13.5),
                if lit { palette.text } else { palette.dim },
            )
        });
        let right_margin = count_galley.as_ref().map_or(12.0, |g| g.size().x + 18.0);
        let text_x = pill.left() + 42.0;
        let max_label_w = (pill.right() - right_margin - text_x).max(0.0);
        let galley = super::accounts::single_line(
            ui,
            &label,
            if lit {
                theme::semibold(14.5)
            } else {
                theme::medium(14.5)
            },
            fg,
            max_label_w,
        );
        ui.painter().galley(
            pos2(text_x, pill.center().y - galley.size().y / 2.0),
            galley,
            fg,
        );
        if let Some(cg) = count_galley {
            ui.painter().galley(
                pos2(
                    pill.right() - 10.0 - cg.size().x,
                    pill.center().y - cg.size().y / 2.0,
                ),
                cg,
                if lit { palette.text } else { palette.dim },
            );
        }
    }
    let response = response.on_hover_text(tooltip).tab_stop(stop);
    if response.clicked() {
        let actions = destination.actions(app);
        app.actions.extend(actions);
    }
}

/// The button that brings the hidden chat list back.
fn show_list_button(app: &mut App, ui: &mut egui::Ui, palette: &Palette) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CELL),
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            if theme::icon_button(
                ui,
                Icon::PanelLeft,
                18.0,
                palette.secondary,
                palette.text,
                &super::keys::label("Show the chat list (Ctrl+B)"),
            )
            .tab_stop(Stop::Sidebar)
            .clicked()
            {
                app.actions.push(Action::ToggleSidebar);
            }
        },
    );
}

/// One WhatsApp Web rail destination: circular active/hover disc, crisp icon,
/// unread pill badge on Chats/Archived, and green dot on Status when unviewed
/// updates exist.
fn destination_button(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &Palette,
    destination: Destination,
    height: f32,
) {
    let lit = destination.lit(app);
    let mut badge: u32 = 0;
    let mut dot = false;
    let (icon, stop, label) = match destination {
        Destination::Chats => {
            badge = app.unread_chat_count();
            (
                Icon::MessageCircle,
                Stop::Chats,
                format!(
                    "{} ({})",
                    gettext(app.locale, "Chats"),
                    super::keys::label("Ctrl+Shift+1")
                ),
            )
        }
        Destination::Calls => (
            Icon::Phone,
            Stop::Calls,
            format!(
                "{} ({})",
                gettext(app.locale, "Calls"),
                super::keys::label("Ctrl+Shift+2")
            ),
        ),
        Destination::Status => {
            dot = app.unviewed_status_authors() > 0;
            (
                Icon::Status,
                Stop::Status,
                gettext(app.locale, "Status").into_owned(),
            )
        }
        Destination::Music => (
            Icon::Music,
            Stop::Music,
            gettext(app.locale, "Music").into_owned(),
        ),
        Destination::Ai => (
            Icon::AiRing,
            Stop::Ai,
            gettext(app.locale, "Meta AI").into_owned(),
        ),
        Destination::Starred => (
            Icon::Star,
            Stop::Starred,
            gettext(app.locale, "Starred messages").into_owned(),
        ),
        Destination::Archived => {
            badge = app.archived_unread() as u32;
            (
                Icon::Archive,
                Stop::Archived,
                gettext(app.locale, "Archived").into_owned(),
            )
        }
        Destination::Locked => (
            Icon::Lock,
            Stop::Locked,
            gettext(app.locale, "Locked").into_owned(),
        ),
        Destination::Settings => (
            Icon::Settings,
            Stop::Settings,
            super::keys::label(if lit {
                "Close settings (Ctrl+,)"
            } else {
                "Settings (Ctrl+,)"
            }),
        ),
    };
    let (cell, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let plate = Rect::from_center_size(cell.center(), Vec2::splat(PLATE));
    let response = ui
        .interact(plate, destination_id(destination), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    theme::focus_outline(ui, response.id, plate, PLATE / 2.0);
    let spoken = if badge > 0 {
        format!("{label}, {badge}")
    } else {
        label.clone()
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            lit,
            spoken.as_str(),
        )
    });
    if ui.is_rect_visible(plate) {
        let hovered = response.hovered() || response.has_focus();
        let hover_t = crate::motion::hover(ui.ctx(), response.id.with("hover"), hovered);
        if lit {
            let active_fill = if palette.dark {
                palette.surface_active
            } else {
                egui::Color32::from_rgb(0xe7, 0xe5, 0xe3)
            };
            ui.painter()
                .circle_filled(plate.center(), PLATE / 2.0, active_fill);
        } else if hover_t > 0.001 {
            ui.painter().circle_filled(
                plate.center(),
                PLATE / 2.0,
                palette.surface_hover.gamma_multiply(hover_t),
            );
        }
        let tint = if destination == Destination::Ai {
            if palette.dark {
                egui::Color32::from_rgb(0x9b, 0x87, 0xff)
            } else {
                egui::Color32::from_rgb(0x6c, 0x5c, 0xe7)
            }
        } else if lit {
            palette.text
        } else {
            theme::blend(palette.secondary, palette.text, hover_t)
        };
        let scale = if response.is_pointer_button_down_on() {
            0.92
        } else {
            1.0
        };
        theme::paint_icon(ui, icon, plate, ICON * scale, tint);
        if badge > 0 {
            let text = if badge > 99 {
                "99+".to_owned()
            } else {
                badge.to_string()
            };
            let fg = if palette.dark {
                palette.on_accent
            } else {
                egui::Color32::WHITE
            };
            let galley = ui
                .painter()
                .layout_no_wrap(text, theme::bold(10.0), fg);
            let pill_w = (galley.size().x + 9.0).max(17.0);
            let pill_h = 16.0;
            let center = pos2(plate.right() - 4.0, plate.top() + 6.0);
            let pill = Rect::from_center_size(center, vec2(pill_w, pill_h));
            ui.painter().rect_filled(
                pill.expand(1.5),
                (pill_h + 3.0) / 2.0,
                palette.rail(),
            );
            ui.painter()
                .rect_filled(pill, pill_h / 2.0, palette.wa_brand());
            ui.painter()
                .galley(pill.center() - galley.size() / 2.0, galley, fg);
        } else if dot {
            let at = pos2(plate.right() - 6.0, plate.top() + 8.0);
            ui.painter().circle_filled(at, 5.5, palette.rail());
            ui.painter().circle_filled(at, 3.8, palette.wa_brand());
        }
    }
    let response = response.on_hover_text(label).tab_stop(stop);
    if response.clicked() {
        let actions = destination.actions(app);
        app.actions.extend(actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> (tempfile::TempDir, App) {
        let root = tempfile::tempdir().unwrap();
        let app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        (root, app)
    }

    #[test]
    fn one_destination_is_lit_at_a_time() {
        let (_root, mut app) = app();
        let lit = |app: &App| {
            [
                Destination::Chats,
                Destination::Calls,
                Destination::Status,
                Destination::Music,
                Destination::Ai,
                Destination::Starred,
                Destination::Archived,
                Destination::Locked,
                Destination::Settings,
            ]
            .into_iter()
            .filter(|destination| destination.lit(app))
            .collect::<Vec<_>>()
        };
        assert_eq!(lit(&app), [Destination::Chats]);
        app.show_archived = true;
        assert_eq!(lit(&app), [Destination::Archived]);
        app.show_archived = false;
        app.show_starred = true;
        assert_eq!(lit(&app), [Destination::Starred]);
        app.page = Page::Calls;
        assert_eq!(lit(&app), [Destination::Calls]);
        app.page = Page::Status;
        assert_eq!(lit(&app), [Destination::Status]);
        app.page = Page::Music;
        assert_eq!(lit(&app), [Destination::Music]);
        app.page = Page::Ai;
        assert_eq!(lit(&app), [Destination::Ai]);
        app.page = Page::Wallpaper;
        assert_eq!(lit(&app), [Destination::Settings]);
    }

    #[test]
    fn calls_and_starred_are_left_through_chats_not_toggled() {
        let (_root, mut app) = app();
        app.page = Page::Calls;
        assert!(
            Destination::Calls.actions(&app).is_empty(),
            "Calls is not a toggle"
        );
        assert!(matches!(
            Destination::Chats.actions(&app).as_slice(),
            [Action::Open(Page::Chats)]
        ));
        assert!(matches!(
            Destination::Starred.actions(&app).as_slice(),
            [Action::Open(Page::Chats), Action::ToggleStarred]
        ));
        app.page = Page::Chats;
        app.show_starred = true;
        assert!(Destination::Starred.actions(&app).is_empty());
        assert!(matches!(
            Destination::Chats.actions(&app).as_slice(),
            [Action::ToggleStarred]
        ));
    }

    /// Archived opens the archive in the list column, bringing a hidden
    /// list back, and Chats leaves it; it is offered only while chats are
    /// archived.
    #[test]
    fn archived_opens_in_the_list_and_chats_leaves_it() {
        let (_root, mut app) = app();
        assert!(!Destination::Archived.offered(&app));
        assert!(!Destination::Locked.offered(&app));
        let mut chat = crate::model::Chat::new("1@s.whatsapp.net".into(), "Ada".into());
        chat.archived = true;
        chat.last_activity = 1;
        app.chats.push(chat);
        assert!(Destination::Archived.offered(&app));
        app.sidebar_visible = false;
        assert!(matches!(
            Destination::Archived.actions(&app).as_slice(),
            [Action::ToggleSidebar, Action::ShowArchived(true)]
        ));
        app.sidebar_visible = true;
        app.show_archived = true;
        assert!(Destination::Archived.actions(&app).is_empty());
        assert!(matches!(
            Destination::Chats.actions(&app).as_slice(),
            [Action::ShowArchived(false)]
        ));
    }
}

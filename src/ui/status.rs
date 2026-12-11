//! WhatsApp Web-style Status page:
//! - Left column: "My status", "Recent" (unviewed, green segmented rings),
//!   "Viewed" (grey segmented rings), and E2EE footer.
//! - Right pane: Empty "Share status updates" view, full-canvas Text / Media
//!   status composer, or cinematic dark Status Viewer with segmented progress
//!   bar, auto-advance, pause/play, navigation, quick reactions, and DM reply.

use std::collections::BTreeMap;
use std::f32::consts::{FRAC_PI_2, TAU};

use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, Sense, Stroke, TextEdit,
    Vec2, pos2, vec2,
};

use crate::account::{StatusComposerState, StatusViewerState};
use crate::app::App;
use crate::i18n::gettext;
use crate::model::{
    Action, ChatId, Content, MediaState, STATUS_LIFETIME_SECS, StatusItem, StatusPrivacyMode,
};
use crate::theme::{self, Icon};
use crate::ui::widgets;

/// Classic WhatsApp Status background palette (`0xAARRGGBB`).
pub const STATUS_COLORS: [u32; 7] = [
    0xFF1E6E4F, // WhatsApp teal green
    0xFF2B5C8F, // Deep blue
    0xFF7B4397, // Royal purple
    0xFFC94A4A, // Warm coral
    0xFFB86B14, // Amber gold
    0xFF3B4A54, // Slate
    0xFFA8335B, // Berry rose
];

const STATUS_FONTS: [(i32, &str); 4] = [(0, "Sans"), (1, "Serif"), (6, "Bold"), (10, "Mono")];
const AUTO_ADVANCE_SECS: f64 = 6.0;

fn argb_color(argb: u32) -> Color32 {
    let r = ((argb >> 16) & 0xFF) as u8;
    let g = ((argb >> 8) & 0xFF) as u8;
    let b = (argb & 0xFF) as u8;
    Color32::from_rgb(r, g, b)
}

#[derive(Clone)]
struct AuthorReel {
    author: ChatId,
    author_name: Option<String>,
    items: Vec<StatusItem>,
    latest_ts: i64,
}

fn active_statuses(app: &App) -> Vec<StatusItem> {
    let cutoff = crate::util::now().saturating_sub(STATUS_LIFETIME_SECS);
    app.statuses
        .iter()
        .filter(|s| s.timestamp >= cutoff)
        .cloned()
        .collect()
}

fn grouped_reels(app: &App) -> (Vec<StatusItem>, Vec<AuthorReel>, Vec<AuthorReel>) {
    let all = active_statuses(app);
    let mut mine = Vec::new();
    let mut by_author: BTreeMap<String, Vec<StatusItem>> = BTreeMap::new();
    for item in all {
        if item.from_me {
            mine.push(item);
        } else {
            by_author.entry(item.author.clone()).or_default().push(item);
        }
    }
    mine.sort_by_key(|s| (s.timestamp, s.id.clone()));

    let mut recent = Vec::new();
    let mut viewed = Vec::new();
    for (author, mut items) in by_author {
        items.sort_by_key(|s| (s.timestamp, s.id.clone()));
        let latest_ts = items.last().map(|s| s.timestamp).unwrap_or(0);
        let has_unviewed = items.iter().any(|s| !s.viewed);
        let author_name = items
            .iter()
            .rev()
            .find_map(|s| s.author_name.clone());
        let reel = AuthorReel {
            author,
            author_name,
            items,
            latest_ts,
        };
        if has_unviewed {
            recent.push(reel);
        } else {
            viewed.push(reel);
        }
    }
    recent.sort_by(|a, b| b.latest_ts.cmp(&a.latest_ts));
    viewed.sort_by(|a, b| b.latest_ts.cmp(&a.latest_ts));
    (mine, recent, viewed)
}

fn format_status_time(ts: i64) -> String {
    let now = crate::util::now();
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        return "Just now".to_owned();
    }
    if diff < 3600 {
        return format!("{}m ago", diff / 60);
    }
    let clock = crate::util::clock(ts);
    let today_day = now / 86_400;
    let item_day = ts / 86_400;
    if item_day == today_day {
        format!("Today at {clock}")
    } else {
        format!("Yesterday at {clock}")
    }
}

fn privacy_label(app: &App) -> String {
    match app.status_privacy.mode {
        StatusPrivacyMode::Contacts => "Status (My contacts)".to_owned(),
        StatusPrivacyMode::AllowList => {
            format!("Status ({} selected)", app.status_privacy.list_count)
        }
        StatusPrivacyMode::DenyList => {
            format!("Status (Except {})", app.status_privacy.list_count)
        }
        StatusPrivacyMode::Unknown => "Status (Syncing privacy…)".to_owned(),
    }
}

/// Popup menu attached to the `+` button in the Status list header, matching
/// WhatsApp Web ("Photos & videos" / "Text").
pub fn add_status_menu(app: &mut App, ui: &mut egui::Ui, anchor: &egui::Response) {
    let palette = app.palette;
    let media_label = gettext(app.locale, "Photos & videos");
    let text_label = gettext(app.locale, "Text");
    let menu_w = widgets::menu_width(ui, &[media_label.as_ref(), text_label.as_ref()], true);
    egui::Popup::menu(anchor)
        .gap(8.0)
        .width(menu_w)
        .frame(widgets::glass_menu_frame(&palette, 8, 16))
        .show(|ui| {
            widgets::with_glass_popup(ui, &palette, 8.0, 16.0, |ui| {
                if widgets::menu_item(ui, &palette, Some(Icon::Image), media_label.as_ref()) {
                    pick_media_status(app);
                }
                if widgets::menu_item(ui, &palette, Some(Icon::Pencil), text_label.as_ref()) {
                    open_text_composer(app);
                }
            });
        });
}

fn open_text_composer(app: &mut App) {
    app.status_viewer = None;
    app.status_composer = Some(StatusComposerState::Text {
        text: String::new(),
        color_idx: 0,
        font_idx: 0,
    });
}

fn pick_media_status(app: &mut App) {
    let picked = rfd::FileDialog::new()
        .add_filter(
            "Photos & videos",
            &["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "m4v", "webm"],
        )
        .pick_file();
    if let Some(path) = picked {
        app.status_viewer = None;
        app.status_composer = Some(StatusComposerState::Media {
            path,
            caption: String::new(),
        });
    }
}

fn open_viewer(app: &mut App, ctx: &egui::Context, author: ChatId, index: usize) {
    app.status_composer = None;
    app.actions.push(Action::StopStatusVideo);
    let now = ctx.input(|i| i.time);
    app.status_viewer = Some(StatusViewerState {
        author,
        index,
        started_at: now,
        elapsed_before_pause: 0.0,
        paused: false,
        reply_text: String::new(),
        reply_sent_flash: None,
        video_started_id: None,
        video_had_session: false,
        show_reactions: false,
        menu_open: false,
        liked: false,
    });
}

/// Draws the WhatsApp Web segmented status ring around `center` (1 arc per
/// status update; green for unviewed, grey for viewed).
fn paint_status_ring(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    statuses: &[StatusItem],
    accent: Color32,
    viewed_color: Color32,
) {
    if statuses.is_empty() {
        return;
    }
    let count = statuses.len().min(18);
    let gap = if count == 1 { 0.0 } else { 0.14_f32 };
    let sweep = (TAU / count as f32 - gap).max(0.08);
    let steps_per_arc = if count == 1 { 48 } else { 14 };
    for (i, item) in statuses.iter().take(count).enumerate() {
        let color = if item.viewed { viewed_color } else { accent };
        let start = -FRAC_PI_2 + i as f32 * (TAU / count as f32) + gap * 0.5;
        let points: Vec<Pos2> = (0..=steps_per_arc)
            .map(|step| {
                let t = step as f32 / steps_per_arc as f32;
                let angle = start + sweep * t;
                pos2(center.x + radius * angle.cos(), center.y + radius * angle.sin())
            })
            .collect();
        painter.add(egui::Shape::line(points, Stroke::new(2.4, color)));
    }
}

/// Left sidebar column for `Page::Status` ("My status", "Recent", "Viewed").
pub fn list(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let (mine, recent, viewed) = grouped_reels(app);
    let ctx = ui.ctx().clone();

    egui::ScrollArea::vertical()
        .id_salt("status-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.0);

            // "My status" row
            let my_id = app.me.clone().unwrap_or_default();
            my_status_row(app, ui, &ctx, &my_id, &mine);

            // Subtle divider matching WhatsApp Web
            ui.add_space(6.0);
            let div = Rect::from_min_size(
                pos2(ui.cursor().min.x + 16.0, ui.cursor().min.y),
                vec2((ui.available_width() - 32.0).max(0.0), 1.0),
            );
            ui.painter().rect_filled(div, 0.0, palette.outline);
            ui.add_space(10.0);

            if !recent.is_empty() {
                section_heading(ui, &palette, gettext(app.locale, "Recent").as_ref());
                for reel in &recent {
                    reel_row(app, ui, &ctx, reel);
                }
            }

            if !viewed.is_empty() {
                if !recent.is_empty() {
                    ui.add_space(10.0);
                }
                section_heading(ui, &palette, gettext(app.locale, "Viewed").as_ref());
                for reel in &viewed {
                    reel_row(app, ui, &ctx, reel);
                }
            }

            if recent.is_empty() && viewed.is_empty() {
                ui.add_space(28.0);
                ui.vertical_centered(|ui| {
                    theme::text(
                        ui,
                        gettext(app.locale, "No recent updates").as_ref(),
                        theme::medium(13.5),
                        palette.secondary,
                    );
                    ui.add_space(4.0);
                    theme::text(
                        ui,
                        gettext(
                            app.locale,
                            "Status updates from your contacts will appear here.",
                        )
                        .as_ref(),
                        theme::regular(12.0),
                        palette.dim,
                    );
                });
            }

            // E2EE footer matching WhatsApp Web
            ui.add_space(24.0);
            ui.horizontal(|ui| {
                ui.add_space(18.0);
                theme::icon(ui, Icon::Lock, 12.0, palette.dim);
                ui.add_space(4.0);
                theme::text(
                    ui,
                    gettext(app.locale, "Your status updates are end-to-end encrypted").as_ref(),
                    theme::regular(11.0),
                    palette.dim,
                );
            });
            ui.add_space(18.0);
        });
}

fn section_heading(ui: &mut egui::Ui, palette: &theme::Palette, title: &str) {
    ui.horizontal(|ui| {
        ui.add_space(18.0);
        theme::text(
            ui,
            &title.to_uppercase(),
            theme::medium(11.5),
            palette.secondary,
        );
    });
    ui.add_space(6.0);
}

fn my_status_row(
    app: &mut App,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    my_id: &str,
    mine: &[StatusItem],
) {
    let palette = app.palette;
    let selected = app
        .status_viewer
        .as_ref()
        .is_some_and(|v| v.author == my_id && !my_id.is_empty());
    let width = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(vec2(width, 68.0), Sense::hover());
    let card = outer.shrink2(vec2(8.0, 2.0));
    let response = ui
        .interact(card, ui.id().with("my-status-row"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);

    if ui.is_rect_visible(card) {
        let hovered = response.hovered() || response.has_focus();
        let hover_t = crate::motion::hover(ui.ctx(), response.id.with("hover"), hovered);
        if selected || hover_t > 0.001 {
            let bg = if selected {
                palette.surface_active
            } else {
                palette.surface_hover.gamma_multiply(hover_t)
            };
            ui.painter().rect_filled(card, CornerRadius::same(12), bg);
        }

        let avatar_size = 44.0;
        let center = pos2(card.left() + 14.0 + avatar_size / 2.0, card.center().y);
        let avatar_rect = Rect::from_center_size(center, Vec2::splat(avatar_size));
        let avatar = (!my_id.is_empty())
            .then(|| app.avatar(my_id).map(|p| p.to_path_buf()))
            .flatten();
        let my_name = app
            .me_name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or("You");
        widgets::paint_avatar(
            ui,
            &palette,
            avatar_rect,
            my_name,
            my_id,
            avatar.as_deref(),
        );

        if !mine.is_empty() {
            paint_status_ring(
                ui.painter(),
                center,
                avatar_size / 2.0 + 3.5,
                mine,
                palette.accent,
                palette.accent,
            );
        } else {
            // WhatsApp Web green `+` badge at bottom-right of avatar
            let badge_center = pos2(avatar_rect.right() - 4.0, avatar_rect.bottom() - 4.0);
            ui.painter()
                .circle_filled(badge_center, 9.5, palette.panel);
            ui.painter()
                .circle_filled(badge_center, 8.0, palette.accent);
            let s = Stroke::new(1.8, palette.on_accent);
            ui.painter().line_segment(
                [
                    pos2(badge_center.x - 3.5, badge_center.y),
                    pos2(badge_center.x + 3.5, badge_center.y),
                ],
                s,
            );
            ui.painter().line_segment(
                [
                    pos2(badge_center.x, badge_center.y - 3.5),
                    pos2(badge_center.x, badge_center.y + 3.5),
                ],
                s,
            );
        }

        let text_left = avatar_rect.right() + 14.0;
        let text_width = (card.right() - 12.0 - text_left).max(0.0);
        let title_galley = super::accounts::single_line(
            ui,
            gettext(app.locale, "My status").as_ref(),
            theme::semibold(14.5),
            palette.text,
            text_width,
        );
        let subtitle = if let Some(last) = mine.last() {
            if mine.len() == 1 {
                format_status_time(last.timestamp)
            } else {
                format!("{} updates · {}", mine.len(), format_status_time(last.timestamp))
            }
        } else {
            gettext(app.locale, "Click to add status update").into_owned()
        };
        let sub_galley = super::accounts::single_line(
            ui,
            &subtitle,
            theme::regular(12.5),
            palette.secondary,
            text_width,
        );
        let total_h = title_galley.size().y + 2.0 + sub_galley.size().y;
        let top = card.center().y - total_h / 2.0;
        ui.painter()
            .galley(pos2(text_left, top), title_galley, palette.text);
        ui.painter()
            .galley(pos2(text_left, top + 19.0), sub_galley, palette.secondary);
    }

    if response.clicked() {
        if !mine.is_empty() && !my_id.is_empty() {
            open_viewer(app, ctx, my_id.to_owned(), 0);
        } else {
            open_text_composer(app);
        }
    }
}

fn reel_row(app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context, reel: &AuthorReel) {
    let palette = app.palette;
    let selected = app
        .status_viewer
        .as_ref()
        .is_some_and(|v| v.author == reel.author);
    let width = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(vec2(width, 64.0), Sense::hover());
    let card = outer.shrink2(vec2(8.0, 2.0));
    let response = ui
        .interact(card, ui.id().with(("status-reel", &reel.author)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);

    if ui.is_rect_visible(card) {
        let hovered = response.hovered() || response.has_focus();
        let hover_t = crate::motion::hover(ui.ctx(), response.id.with("hover"), hovered);
        if selected || hover_t > 0.001 {
            let bg = if selected {
                palette.surface_active
            } else {
                palette.surface_hover.gamma_multiply(hover_t)
            };
            ui.painter().rect_filled(card, CornerRadius::same(12), bg);
        }

        let avatar_size = 42.0;
        let center = pos2(card.left() + 14.0 + avatar_size / 2.0, card.center().y);
        let avatar_rect = Rect::from_center_size(center, Vec2::splat(avatar_size));
        let display_name = app.display_name_or(&reel.author, reel.author_name.as_deref());
        let avatar = app.avatar(&reel.author).map(|p| p.to_path_buf());
        widgets::paint_avatar(
            ui,
            &palette,
            avatar_rect,
            &display_name,
            &reel.author,
            avatar.as_deref(),
        );
        paint_status_ring(
            ui.painter(),
            center,
            avatar_size / 2.0 + 3.5,
            &reel.items,
            palette.accent,
            palette.dim,
        );

        let text_left = avatar_rect.right() + 14.0;
        let text_width = (card.right() - 12.0 - text_left).max(0.0);
        let name_galley = super::accounts::single_line(
            ui,
            &display_name,
            theme::semibold(14.0),
            palette.text,
            text_width,
        );
        let subtitle = format_status_time(reel.latest_ts);
        let sub_galley = super::accounts::single_line(
            ui,
            &subtitle,
            theme::regular(12.5),
            palette.secondary,
            text_width,
        );
        let total_h = name_galley.size().y + 2.0 + sub_galley.size().y;
        let top = card.center().y - total_h / 2.0;
        ui.painter()
            .galley(pos2(text_left, top), name_galley, palette.text);
        ui.painter()
            .galley(pos2(text_left, top + 19.0), sub_galley, palette.secondary);
    }

    if response.clicked() {
        let start_idx = reel
            .items
            .iter()
            .position(|s| !s.viewed)
            .unwrap_or(0);
        open_viewer(app, ctx, reel.author.clone(), start_idx);
    }
}

/// Right pane for `Page::Status`: WhatsApp Web-style centered "Share status updates" view.
/// When a status or composer is opened, [`show_overlay`] covers the full window.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    show_empty(app, ui);
}

fn status_modal_id() -> egui::Id {
    egui::Id::new("status-fullscreen-overlay")
}

/// Full-screen overlay covering the entire window (sidebar, rail, list, and
/// music bar) whenever the user is viewing a status or composing one, matching
/// WhatsApp Web's full-screen Status Viewer and Status Composer.
pub fn show_overlay(app: &mut App, ctx: &egui::Context) {
    if app.status_composer.is_none() && app.status_viewer.is_none() {
        return;
    }
    let screen = ctx.content_rect();
    let area = egui::Area::new(status_modal_id())
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min);
    egui::Modal::new(status_modal_id())
        .area(area)
        .frame(Frame::NONE.fill(Color32::TRANSPARENT))
        .backdrop_color(Color32::TRANSPARENT)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.set_max_size(screen.size());
            let window = Rect::from_min_size(screen.min, screen.size());
            if app.status_composer.is_some() {
                show_composer_fullscreen(app, ui, window);
            } else if app.status_viewer.is_some() {
                show_viewer_fullscreen(app, ui, window);
            }
        });
}

/// Paints WhatsApp Web's centered empty-state status emblem: a 3-arc outer ring
/// with a solid muted inner disc.
fn paint_status_emblem(painter: &egui::Painter, center: Pos2, color: Color32) {
    let outer_r = 28.0_f32;
    let gap = 0.28_f32;
    let sweep = TAU / 3.0 - gap;
    let steps = 20;
    for i in 0..3 {
        let start = -FRAC_PI_2 + i as f32 * (TAU / 3.0) + gap * 0.5;
        let points: Vec<Pos2> = (0..=steps)
            .map(|step| {
                let t = step as f32 / steps as f32;
                let angle = start + sweep * t;
                pos2(
                    center.x + outer_r * angle.cos(),
                    center.y + outer_r * angle.sin(),
                )
            })
            .collect();
        painter.add(egui::Shape::line(points, Stroke::new(4.2, color)));
    }
    painter.circle_filled(center, 16.5, color);
}

fn empty_circle_action(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    icon: Icon,
    label: &str,
) -> bool {
    let mut clicked = false;
    ui.allocate_ui_with_layout(
        vec2(108.0, 90.0),
        Layout::top_down(Align::Center),
        |ui| {
            let btn = theme::circle_button(
                ui,
                icon,
                56.0,
                palette.surface,
                palette.surface_hover,
                palette.text,
                label,
            );
            if btn.clicked() {
                clicked = true;
            }
            ui.add_space(10.0);
            theme::text(ui, label, theme::regular(12.5), palette.secondary);
        },
    );
    clicked
}

fn show_empty(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let full = ui.available_rect_before_wrap();
    let _ = ui.allocate_rect(full, Sense::hover());

    // Dead-center block (horizontally & vertically) matching WhatsApp Web
    let content_h = 264.0_f32;
    let footer_h = 44.0_f32;
    let usable_h = (full.height() - footer_h).max(content_h);
    let top_y = full.top() + ((usable_h - content_h) * 0.5).max(16.0);
    let center_rect = Rect::from_min_max(
        pos2(full.left() + 24.0, top_y),
        pos2(
            full.right() - 24.0,
            (top_y + content_h + 24.0).min(full.bottom() - footer_h),
        ),
    );

    let mut center_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(center_rect)
            .layout(Layout::top_down(Align::Center)),
    );
    center_ui.vertical_centered(|ui| {
        let (emblem_rect, _) = ui.allocate_exact_size(vec2(68.0, 68.0), Sense::hover());
        paint_status_emblem(
            ui.painter(),
            emblem_rect.center(),
            palette.dim.gamma_multiply(0.85),
        );
        ui.add_space(18.0);
        theme::text(
            ui,
            gettext(app.locale, "Share status updates").as_ref(),
            theme::semibold(28.0),
            palette.text,
        );
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(
                    gettext(
                        app.locale,
                        "Share photos, videos and text that disappear after 24 hours.",
                    )
                    .as_ref(),
                )
                .font(theme::regular(13.5))
                .color(palette.secondary),
            )
            .wrap()
            .selectable(false),
        );
        ui.add_space(28.0);

        let tiles_w = 108.0 * 2.0 + 20.0;
        let (tiles_rect, _) = ui.allocate_exact_size(vec2(tiles_w, 90.0), Sense::hover());
        let mut tiles_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(tiles_rect)
                .layout(Layout::left_to_right(Align::Min)),
        );
        if empty_circle_action(
            &mut tiles_ui,
            &palette,
            Icon::Pencil,
            gettext(app.locale, "Text status").as_ref(),
        ) {
            open_text_composer(app);
        }
        tiles_ui.add_space(20.0);
        if empty_circle_action(
            &mut tiles_ui,
            &palette,
            Icon::Camera,
            gettext(app.locale, "Photos & videos").as_ref(),
        ) {
            pick_media_status(app);
        }
    });

    // Bottom-center E2EE notice matching WhatsApp Web
    let footer_rect = Rect::from_min_max(
        pos2(full.left() + 16.0, (full.bottom() - 36.0).max(full.top())),
        pos2(full.right() - 16.0, full.bottom() - 12.0),
    );
    let msg = gettext(app.locale, "Your status updates are end-to-end encrypted");
    let galley = ui
        .painter()
        .layout_no_wrap(msg.into_owned(), theme::regular(11.5), palette.dim);
    let total_w = 12.0 + 5.0 + galley.size().x;
    let start_x = footer_rect.center().x - total_w * 0.5;
    let cy = footer_rect.center().y;
    let lock_rect = Rect::from_center_size(pos2(start_x + 6.0, cy), Vec2::splat(12.0));
    theme::paint_icon(ui, Icon::Lock, lock_rect, 12.0, palette.dim);
    ui.painter().galley(
        pos2(start_x + 17.0, cy - galley.size().y * 0.5),
        galley,
        palette.dim,
    );
}

fn show_composer_fullscreen(app: &mut App, ui: &mut egui::Ui, window: Rect) {
    let palette = app.palette;
    let privacy = privacy_label(app);
    let posting = app.status_posting;
    let Some(mut composer) = app.status_composer.clone() else {
        return;
    };

    let mut close = false;
    let top_h = 64.0_f32;
    let bottom_h = 72.0_f32;
    let header_rect = Rect::from_min_size(window.min, vec2(window.width(), top_h));
    let room = super::caption_room(ui.ctx(), header_rect, 0.0);

    match &mut composer {
        StatusComposerState::Text {
            text,
            color_idx,
            font_idx,
        } => {
            let bg_argb = STATUS_COLORS[*color_idx % STATUS_COLORS.len()];
            let bg = argb_color(bg_argb);
            let (font_id, font_name) = STATUS_FONTS[*font_idx % STATUS_FONTS.len()];

            ui.painter().rect_filled(window, 0.0, bg);
            let _ = ui.allocate_rect(window, Sense::hover());
            super::caption_drag(ui, header_rect);

            // Top bar (clear of window caption buttons)
            let inset_header = Rect::from_min_max(
                pos2(header_rect.left() + 18.0 + room.left, header_rect.top() + 12.0),
                pos2(
                    header_rect.right() - 18.0 - room.right,
                    header_rect.bottom() - 8.0,
                ),
            );
            let mut head = ui.new_child(egui::UiBuilder::new().max_rect(inset_header));
            head.horizontal_centered(|ui| {
                if theme::circle_button(
                    ui,
                    Icon::X,
                    38.0,
                    Color32::from_black_alpha(65),
                    Color32::from_black_alpha(110),
                    Color32::WHITE,
                    "Close",
                )
                .clicked()
                {
                    close = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // Font pill
                    let font_btn = egui::Button::new(
                        egui::RichText::new(format!("T  {font_name}"))
                            .font(theme::semibold(13.0))
                            .color(Color32::WHITE),
                    )
                    .fill(Color32::from_black_alpha(65))
                    .corner_radius(CornerRadius::same(18));
                    if ui.add(font_btn).on_hover_text("Change font").clicked() {
                        *font_idx = (*font_idx + 1) % STATUS_FONTS.len();
                    }
                    ui.add_space(12.0);
                    // Color swatches
                    for (idx, &argb) in STATUS_COLORS.iter().enumerate().rev() {
                        let c = argb_color(argb);
                        let selected = idx == *color_idx % STATUS_COLORS.len();
                        let (r, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                        ui.painter().circle_filled(r.center(), 10.0, c);
                        ui.painter().circle_stroke(
                            r.center(),
                            10.0,
                            Stroke::new(
                                if selected { 2.5 } else { 1.0 },
                                if selected {
                                    Color32::WHITE
                                } else {
                                    Color32::from_white_alpha(120)
                                },
                            ),
                        );
                        if resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            *color_idx = idx;
                        }
                        ui.add_space(4.0);
                    }
                });
            });

            // Dead-center text editor
            let stage_rect = Rect::from_min_max(
                pos2(window.left() + 48.0, window.top() + top_h),
                pos2(window.right() - 48.0, window.bottom() - bottom_h),
            );
            let editor_w = stage_rect.width().clamp(260.0, 620.0);
            let editor_h = stage_rect.height().clamp(140.0, 260.0);
            let editor_rect = Rect::from_center_size(stage_rect.center(), vec2(editor_w, editor_h));
            let mut center_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(editor_rect)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
            );
            let font = match font_id {
                10 => egui::FontId::monospace(32.0),
                6 => theme::semibold(34.0),
                _ => theme::regular(32.0),
            };
            center_ui.add_sized(
                vec2(editor_w, editor_h),
                TextEdit::multiline(text)
                    .frame(Frame::NONE)
                    .font(font)
                    .text_color(Color32::WHITE)
                    .horizontal_align(Align::Center)
                    .hint_text(
                        egui::RichText::new("Type a status")
                            .color(Color32::from_white_alpha(150)),
                    ),
            );

            // Bottom bar: privacy pill + Send button
            let bottom_rect = Rect::from_min_max(
                pos2(window.left(), window.bottom() - bottom_h),
                window.max,
            );
            ui.painter()
                .rect_filled(bottom_rect, 0.0, Color32::from_black_alpha(75));
            let mut foot = ui.new_child(
                egui::UiBuilder::new().max_rect(bottom_rect.shrink2(vec2(24.0, 14.0))),
            );
            foot.horizontal_centered(|ui| {
                Frame::NONE
                    .fill(Color32::from_black_alpha(70))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::symmetric(14, 7))
                    .show(ui, |ui| {
                        theme::text(
                            ui,
                            &privacy,
                            theme::medium(12.5),
                            Color32::from_white_alpha(230),
                        );
                    });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if posting {
                        ui.spinner();
                    } else {
                        let can_send = !text.trim().is_empty();
                        let btn = theme::circle_button(
                            ui,
                            Icon::Send,
                            44.0,
                            if can_send {
                                palette.accent
                            } else {
                                Color32::from_white_alpha(45)
                            },
                            palette.accent_hover,
                            Color32::WHITE,
                            "Send status",
                        );
                        if can_send && btn.clicked() {
                            app.actions.push(Action::PostTextStatus {
                                text: text.clone(),
                                background_argb: bg_argb,
                                font: font_id,
                            });
                        }
                    }
                });
            });
        }
        StatusComposerState::Media { path, caption } => {
            let dark = Color32::from_rgb(11, 20, 26);
            ui.painter().rect_filled(window, 0.0, dark);
            let _ = ui.allocate_rect(window, Sense::hover());
            super::caption_drag(ui, header_rect);

            let inset_header = Rect::from_min_max(
                pos2(header_rect.left() + 18.0 + room.left, header_rect.top() + 12.0),
                pos2(
                    header_rect.right() - 18.0 - room.right,
                    header_rect.bottom() - 8.0,
                ),
            );
            let mut head = ui.new_child(egui::UiBuilder::new().max_rect(inset_header));
            head.horizontal_centered(|ui| {
                if theme::circle_button(
                    ui,
                    Icon::X,
                    38.0,
                    Color32::from_white_alpha(25),
                    Color32::from_white_alpha(50),
                    Color32::WHITE,
                    "Close",
                )
                .clicked()
                {
                    close = true;
                }
                ui.add_space(12.0);
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Media");
                theme::text(ui, name, theme::medium(14.5), Color32::WHITE);
            });

            // Dead-center media preview
            let stage_rect = Rect::from_min_max(
                pos2(window.left() + 36.0, window.top() + top_h),
                pos2(window.right() - 36.0, window.bottom() - bottom_h - 12.0),
            );
            let mut stage = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(stage_rect)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
            );
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            let is_video = matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "webm" | "mkv");
            if is_video {
                stage.vertical_centered(|ui| {
                    theme::icon(ui, Icon::Video, 60.0, palette.accent);
                    ui.add_space(12.0);
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("Video");
                    theme::text(ui, name, theme::medium(15.5), Color32::WHITE);
                });
            } else {
                let uri = crate::util::image_uri(path);
                let max_size = vec2(
                    (stage_rect.width() - 32.0).max(160.0),
                    (stage_rect.height() - 16.0).max(160.0),
                );
                stage.add(
                    egui::Image::from_uri(uri)
                        .max_size(max_size)
                        .corner_radius(CornerRadius::same(12)),
                );
            }

            // Bottom bar: centered caption pill + privacy + Send button
            let bottom_rect = Rect::from_min_max(
                pos2(window.left(), window.bottom() - bottom_h - 8.0),
                window.max,
            );
            ui.painter()
                .rect_filled(bottom_rect, 0.0, Color32::from_rgb(17, 27, 33));
            let mut foot = ui.new_child(
                egui::UiBuilder::new().max_rect(bottom_rect.shrink2(vec2(24.0, 14.0))),
            );
            foot.horizontal_centered(|ui| {
                Frame::NONE
                    .fill(Color32::from_white_alpha(18))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        theme::text(
                            ui,
                            &privacy,
                            theme::regular(11.5),
                            Color32::from_white_alpha(200),
                        );
                    });
                ui.add_space(12.0);
                let input_w = (ui.available_width() - 78.0).clamp(180.0, 560.0);
                Frame::NONE
                    .fill(Color32::from_rgb(32, 44, 51))
                    .corner_radius(CornerRadius::same(22))
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.add_sized(
                            vec2(input_w, 22.0),
                            TextEdit::singleline(caption)
                                .frame(Frame::NONE)
                                .text_color(Color32::WHITE)
                                .hint_text("Add a caption…"),
                        );
                    });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if posting {
                        ui.spinner();
                    } else if theme::circle_button(
                        ui,
                        Icon::Send,
                        44.0,
                        palette.accent,
                        palette.accent_hover,
                        Color32::WHITE,
                        "Send status",
                    )
                    .clicked()
                    {
                        app.actions.push(Action::PostMediaStatus {
                            path: path.clone(),
                            caption: caption.clone(),
                        });
                    }
                });
            });
        }
    }

    if close {
        app.status_composer = None;
    } else {
        app.status_composer = Some(composer);
    }
}

fn show_viewer_fullscreen(app: &mut App, ui: &mut egui::Ui, window: Rect) {
    let palette = app.palette;
    let ctx = ui.ctx().clone();
    let (mine, recent, viewed) = grouped_reels(app);
    let my_id = app.me.clone().unwrap_or_default();

    // Build ordered author list for seamless next/prev author transitions
    let mut ordered_reels: Vec<AuthorReel> = Vec::new();
    if !mine.is_empty() && !my_id.is_empty() {
        ordered_reels.push(AuthorReel {
            author: my_id.clone(),
            author_name: app.me_name.clone(),
            latest_ts: mine.last().map(|s| s.timestamp).unwrap_or(0),
            items: mine,
        });
    }
    ordered_reels.extend(recent);
    ordered_reels.extend(viewed);

    let Some(mut viewer) = app.status_viewer.clone() else {
        return;
    };
    let Some(reel_pos) = ordered_reels.iter().position(|r| r.author == viewer.author) else {
        app.status_viewer = None;
        return;
    };
    let reel = &ordered_reels[reel_pos];
    if reel.items.is_empty() {
        app.status_viewer = None;
        return;
    }
    if viewer.index >= reel.items.len() {
        viewer.index = reel.items.len() - 1;
    }
    let current = reel.items[viewer.index].clone();

    // Auto-mark viewed + auto-download image/video media
    if !current.from_me && !current.viewed {
        app.actions.push(Action::MarkStatusViewed {
            author: current.author.clone(),
            id: current.id.clone(),
        });
    }
    if let Some(media) = current.content.media()
        && matches!(media.state, MediaState::Idle)
        && media.path.is_none()
    {
        app.actions.push(Action::DownloadStatusMedia {
            id: current.id.clone(),
        });
    }

    // Inline auto-play video handling
    let now = ctx.input(|i| i.time);
    let reply_focused = ui.memory(|m| m.focused().is_some());
    let menu_open = viewer.menu_open || viewer.show_reactions || egui::Popup::is_any_open(&ctx);
    let effectively_paused = viewer.paused || reply_focused || menu_open;

    let video_path = match &current.content {
        Content::Video { media, .. } => media.path.as_ref().filter(|p| p.exists()).cloned(),
        _ => None,
    };
    let is_video = matches!(current.content, Content::Video { .. });
    let is_audio = matches!(current.content, Content::Audio { .. });
    let video_key = format!("status:{}", current.id);

    let mut step_delta: i32 = 0;
    let mut close = false;
    let mut toggle_pause = false;

    let mut video_status: Option<crate::video::Status> = None;
    if is_video {
        if let Some(path) = video_path.as_ref() {
            if viewer.video_started_id.as_deref() != Some(current.id.as_str()) {
                viewer.video_started_id = Some(current.id.clone());
                viewer.video_had_session = false;
                app.actions.push(Action::PlayStatusVideo {
                    id: current.id.clone(),
                    path: path.clone(),
                });
            }
            app.video.saw(&video_key);
            video_status = app.video.status(&video_key);
            if let Some(vs) = video_status.as_ref() {
                viewer.video_had_session = true;
                let playing = matches!(vs.state, crate::video::State::Playing);
                if effectively_paused && playing {
                    app.actions.push(Action::SetStatusVideoPaused(true));
                } else if !effectively_paused && matches!(vs.state, crate::video::State::Paused) {
                    app.actions.push(Action::SetStatusVideoPaused(false));
                }
            } else if viewer.video_had_session && !effectively_paused {
                // Video reached the end: auto-advance to next status
                step_delta = 1;
            }
        }
    } else if viewer.video_started_id.is_some() {
        viewer.video_started_id = None;
        viewer.video_had_session = false;
        app.actions.push(Action::StopStatusVideo);
    }

    // Compute progress & auto-advance
    let elapsed = if effectively_paused {
        viewer.elapsed_before_pause
    } else {
        viewer.elapsed_before_pause + (now - viewer.started_at).max(0.0)
    };
    let progress = if is_video {
        if let Some(vs) = video_status.as_ref() {
            if !effectively_paused {
                ctx.request_repaint_after(std::time::Duration::from_millis(33));
            }
            vs.fraction()
        } else {
            // Keep bar at 0 while downloading / loading first frame
            0.0
        }
    } else {
        if !effectively_paused {
            if elapsed >= AUTO_ADVANCE_SECS {
                step_delta = 1;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(33));
            }
        }
        (elapsed / AUTO_ADVANCE_SECS).clamp(0.0, 1.0) as f32
    };

    if !reply_focused && !menu_open {
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
            step_delta = 1;
        } else if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
            step_delta = -1;
        } else if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            toggle_pause = true;
        }
    }

    // Full-screen dark backdrop matching WhatsApp Web
    let dark = Color32::from_rgb(11, 20, 26);
    ui.painter().rect_filled(window, 0.0, dark);
    let _ = ui.allocate_rect(window, Sense::hover());

    // Drag region along the very top, keeping clear of native caption controls
    let top_chrome = Rect::from_min_size(window.min, vec2(window.width(), 56.0));
    super::caption_drag(ui, top_chrome);
    let room = super::caption_room(ui.ctx(), top_chrome, 0.0);

    // Corner Back (left) and Close (right) buttons — clean borderless WA Web icons
    let top_inset = 18.0_f32.max(if room.right > 0.0 || room.left > 0.0 {
        theme::TOP_BAR_HEIGHT + 6.0
    } else {
        18.0
    });
    let back_rect = Rect::from_min_size(
        pos2(window.left() + 20.0, window.top() + top_inset),
        vec2(40.0, 40.0),
    );
    let mut back_ui = ui.new_child(egui::UiBuilder::new().max_rect(back_rect));
    if theme::circle_button(
        &mut back_ui,
        Icon::ArrowLeft,
        40.0,
        Color32::TRANSPARENT,
        Color32::from_white_alpha(28),
        Color32::WHITE,
        "Back",
    )
    .clicked()
    {
        close = true;
    }

    let close_rect = Rect::from_min_size(
        pos2(window.right() - 60.0, window.top() + top_inset),
        vec2(40.0, 40.0),
    );
    let mut close_ui = ui.new_child(egui::UiBuilder::new().max_rect(close_rect));
    if theme::circle_button(
        &mut close_ui,
        Icon::X,
        40.0,
        Color32::TRANSPARENT,
        Color32::from_white_alpha(28),
        Color32::WHITE,
        "Close",
    )
    .clicked()
    {
        close = true;
    }

    // Centered WhatsApp Web vertical story column
    let is_text = matches!(current.content, Content::Text { .. });
    let col_max_w = if is_text { 460.0 } else { 620.0 };
    let col_w = (window.width() - 160.0).clamp(280.0, col_max_w);
    let col_left = window.center().x - col_w * 0.5;
    let bottom_h = if current.from_me { 28.0 } else { 76.0 };
    let header_top = window.top() + top_inset;
    let header_h = 64.0_f32;

    // 1. Segmented progress bar + WhatsApp Web author header
    let story_head_rect = Rect::from_min_size(pos2(col_left, header_top), vec2(col_w, header_h));
    let mut head_ui = ui.new_child(egui::UiBuilder::new().max_rect(story_head_rect));
    let mut more_btn_rect = Rect::NOTHING;
    head_ui.vertical(|ui| {
        let count = reel.items.len().max(1);
        let gap = 4.5;
        let seg_w = ((col_w - gap * (count - 1) as f32) / count as f32).max(4.0);
        let (bar_rect, _) = ui.allocate_exact_size(vec2(col_w, 3.0), Sense::hover());
        for i in 0..count {
            let x = bar_rect.left() + i as f32 * (seg_w + gap);
            let r = Rect::from_min_size(pos2(x, bar_rect.top()), vec2(seg_w, 3.0));
            ui.painter()
                .rect_filled(r, CornerRadius::same(2), Color32::from_white_alpha(75));
            let fill_frac = if i < viewer.index {
                1.0
            } else if i == viewer.index {
                progress
            } else {
                0.0
            };
            if fill_frac > 0.0 {
                let fr = Rect::from_min_size(r.min, vec2((seg_w * fill_frac).max(2.0), 3.0));
                ui.painter()
                    .rect_filled(fr, CornerRadius::same(2), Color32::WHITE);
            }
        }

        ui.add_space(10.0);

        ui.horizontal(|ui| {
            let avatar_rect = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover()).0;
            let display_name = if current.from_me {
                gettext(app.locale, "My status").into_owned()
            } else {
                app.display_name_or(&reel.author, reel.author_name.as_deref())
            };
            let avatar = app.avatar(&reel.author).map(|p| p.to_path_buf());
            widgets::paint_avatar(
                ui,
                &palette,
                avatar_rect,
                &display_name,
                &reel.author,
                avatar.as_deref(),
            );
            ui.add_space(10.0);
            ui.vertical(|ui| {
                theme::text(ui, &display_name, theme::semibold(14.5), Color32::WHITE);
                theme::text(
                    ui,
                    &format_status_time(current.timestamp),
                    theme::regular(12.0),
                    Color32::from_white_alpha(180),
                );
            });

            // Right header icons matching WhatsApp Web: Pause/Play, Mute/Unmute, More (...)
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more_fill = if viewer.menu_open {
                    Color32::from_rgba_unmultiplied(64, 78, 86, 185)
                } else {
                    Color32::TRANSPARENT
                };
                let more_btn = theme::circle_button(
                    ui,
                    Icon::Ellipsis,
                    36.0,
                    more_fill,
                    Color32::from_white_alpha(38),
                    Color32::WHITE,
                    "Menu",
                );
                more_btn_rect = more_btn.rect;
                if more_btn.clicked() {
                    viewer.menu_open = !viewer.menu_open;
                    if viewer.menu_open {
                        viewer.show_reactions = false;
                    }
                }

                ui.add_space(6.0);
                if is_video || is_audio {
                    let muted = app.video.muted();
                    let vol_icon = if muted { Icon::VolumeX } else { Icon::Volume2 };
                    if theme::circle_button(
                        ui,
                        vol_icon,
                        36.0,
                        Color32::TRANSPARENT,
                        Color32::from_white_alpha(38),
                        Color32::WHITE,
                        if muted { "Unmute" } else { "Mute" },
                    )
                    .clicked()
                    {
                        app.actions.push(Action::ToggleVideoSound);
                    }
                    ui.add_space(6.0);
                }

                let pause_icon = if viewer.paused {
                    Icon::Play
                } else {
                    Icon::Pause
                };
                if theme::circle_button(
                    ui,
                    pause_icon,
                    36.0,
                    Color32::TRANSPARENT,
                    Color32::from_white_alpha(38),
                    Color32::WHITE,
                    if viewer.paused { "Play" } else { "Pause" },
                )
                .clicked()
                {
                    toggle_pause = true;
                }
            });
        });
    });

    // 2. Centered story content stage (full height, inline auto-playing video!)
    let stage_top = header_top + header_h + 8.0;
    let stage_bottom = (window.bottom() - bottom_h - 8.0).max(stage_top + 180.0);
    let stage_rect = Rect::from_min_max(
        pos2(col_left, stage_top),
        pos2(col_left + col_w, stage_bottom),
    );
    let mut stage_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(stage_rect)
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
    );
    if render_status_content(
        &mut stage_ui,
        &current,
        stage_rect,
        video_status.as_ref(),
        viewer.paused,
    ) {
        toggle_pause = true;
    }

    // 3. Far-left and far-right floating navigation chevrons (WhatsApp Web style)
    let nav_y = stage_rect.center().y;
    let has_prev = viewer.index > 0 || reel_pos > 0;
    if has_prev {
        let prev_rect =
            Rect::from_center_size(pos2(window.left() + 42.0, nav_y), vec2(44.0, 44.0));
        let mut prev_ui = ui.new_child(egui::UiBuilder::new().max_rect(prev_rect));
        if theme::circle_button(
            &mut prev_ui,
            Icon::ChevronLeft,
            44.0,
            Color32::from_white_alpha(22),
            Color32::from_white_alpha(48),
            Color32::WHITE,
            "Previous",
        )
        .clicked()
        {
            step_delta = -1;
        }
    }
    let has_next = viewer.index + 1 < reel.items.len() || reel_pos + 1 < ordered_reels.len();
    if has_next {
        let next_rect =
            Rect::from_center_size(pos2(window.right() - 42.0, nav_y), vec2(44.0, 44.0));
        let mut next_ui = ui.new_child(egui::UiBuilder::new().max_rect(next_rect));
        if theme::circle_button(
            &mut next_ui,
            Icon::ChevronRight,
            44.0,
            Color32::from_white_alpha(22),
            Color32::from_white_alpha(48),
            Color32::WHITE,
            "Next",
        )
        .clicked()
        {
            step_delta = 1;
        }
    }

    // 4. Bottom reply bar: frameless Smile emoji modal toggle + Liquid Glass
    // "Type a reply…" pill + Liquid Glass Heart / Send orb
    let mut emoji_anchor = Rect::NOTHING;
    if !current.from_me {
        let bar_w = (window.width() - 48.0).clamp(280.0, 560.0);
        let reply_rect = Rect::from_min_max(
            pos2(window.center().x - bar_w * 0.5, window.bottom() - bottom_h),
            pos2(window.center().x + bar_w * 0.5, window.bottom() - 12.0),
        );
        let mut reply_ui = ui.new_child(egui::UiBuilder::new().max_rect(reply_rect));
        reply_ui.vertical_centered(|ui| {
            // Main reply row
            ui.horizontal(|ui| {
                let mut send_reply = false;
                let pill_w = (bar_w - 54.0).max(200.0);
                let pill_slot = ui.painter().add(egui::Shape::Noop);
                let pill_frame = Frame::NONE
                    .fill(Color32::TRANSPARENT)
                    .corner_radius(CornerRadius::same(22))
                    .inner_margin(Margin::symmetric(12, 7))
                    .show(ui, |ui| {
                        ui.set_min_width(pill_w);
                        ui.set_min_height(30.0);
                        ui.horizontal_centered(|ui| {
                            let smile_color = if viewer.show_reactions {
                                palette.accent
                            } else {
                                Color32::from_white_alpha(195)
                            };
                            let emoji_btn = theme::icon_button(
                                ui,
                                Icon::Smile,
                                20.0,
                                smile_color,
                                Color32::WHITE,
                                "Emoji",
                            );
                            emoji_anchor = emoji_btn.rect;
                            if emoji_btn.clicked() {
                                viewer.show_reactions = !viewer.show_reactions;
                                if viewer.show_reactions {
                                    viewer.menu_open = false;
                                    app.picker_search.clear();
                                    app.picker_focus = true;
                                }
                            }
                            ui.add_space(6.0);
                            let resp = ui.add_sized(
                                vec2((pill_w - 54.0).max(120.0), 24.0),
                                TextEdit::singleline(&mut viewer.reply_text)
                                    .frame(Frame::NONE)
                                    .font(theme::regular(14.5))
                                    .text_color(Color32::WHITE)
                                    .hint_text(
                                        egui::RichText::new("Type a reply…")
                                            .font(theme::regular(14.5))
                                            .color(Color32::from_white_alpha(140)),
                                    ),
                            );
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                send_reply = true;
                            }
                        });
                    });
                let pill_rect = pill_frame.response.rect;
                ui.painter().set(
                    pill_slot,
                    super::glass::surface(
                        &palette,
                        pill_rect,
                        pill_rect.height() / 2.0,
                        Color32::from_rgba_unmultiplied(30, 40, 46, 152),
                    ),
                );

                ui.add_space(10.0);
                let has_text = !viewer.reply_text.trim().is_empty();
                if has_text {
                    if theme::circle_button(
                        ui,
                        Icon::Send,
                        44.0,
                        palette.accent,
                        palette.accent_hover,
                        Color32::WHITE,
                        "Reply",
                    )
                    .clicked()
                    {
                        send_reply = true;
                    }
                } else {
                    let heart_tint = if viewer.liked {
                        Color32::from_rgb(37, 211, 102)
                    } else {
                        Color32::WHITE
                    };
                    if theme::circle_button(
                        ui,
                        Icon::Heart,
                        44.0,
                        Color32::from_rgb(32, 44, 51),
                        Color32::from_rgb(44, 58, 67),
                        heart_tint,
                        "Like status",
                    )
                    .clicked()
                    {
                        viewer.liked = true;
                        app.actions.push(Action::ReplyToStatus {
                            author: current.author.clone(),
                            status_id: current.id.clone(),
                            text: "❤️".to_owned(),
                        });
                        viewer.reply_sent_flash = Some(now);
                    }
                }

                if send_reply && has_text {
                    app.actions.push(Action::ReplyToStatus {
                        author: current.author.clone(),
                        status_id: current.id.clone(),
                        text: std::mem::take(&mut viewer.reply_text),
                    });
                    viewer.show_reactions = false;
                    viewer.reply_sent_flash = Some(now);
                }
            });

            if let Some(sent_at) = viewer.reply_sent_flash
                && now - sent_at < 2.2
            {
                ui.add_space(2.0);
                theme::text(ui, "Reply sent", theme::medium(11.5), palette.accent);
            }
        });
    }

    // 5. Floating Liquid Glass Emoji Picker modal above the reply pill
    // (rendered on Order::Tooltip so it always sits cleanly above the viewer).
    if !current.from_me && emoji_anchor.is_positive() {
        let (picked, should_close) =
            super::picker::show_status_emoji_picker(app, &ctx, viewer.show_reactions, emoji_anchor);
        if let Some(emoji) = picked {
            viewer.reply_text.push_str(&emoji);
        }
        if should_close {
            viewer.show_reactions = false;
        }
    }

    // 6. Floating Liquid Glass `•••` menu anchored right-aligned under the
    // header More button (Order::Tooltip so it always paints ON TOP of status
    // photos/videos and matches the chat list `•••` menu!).
    let more_fade = crate::motion::fade(
        &ctx,
        egui::Id::new("status-viewer-more-fade"),
        viewer.menu_open,
        0.16,
        0.11,
    );
    if (viewer.menu_open || more_fade > 0.005) && more_btn_rect.is_positive() {
        let delete_label = gettext(app.locale, "Delete");
        let open_chat_label = gettext(app.locale, "Open chat");
        let download_label = gettext(app.locale, "Download");
        let menu_w = widgets::menu_width(
            ui,
            &[
                delete_label.as_ref(),
                open_chat_label.as_ref(),
                download_label.as_ref(),
            ],
            true,
        )
        .max(192.0);
        let menu_x = (more_btn_rect.right() - menu_w)
            .clamp(window.left() + 8.0, (window.right() - menu_w - 8.0).max(window.left() + 8.0));
        let glide = (1.0 - more_fade) * -6.0;
        let menu_y = (more_btn_rect.bottom() + 8.0 + glide)
            .clamp(window.top() + 8.0, (window.bottom() - 110.0).max(window.top() + 8.0));
        let area = egui::Area::new(egui::Id::new("status-viewer-more-menu"))
            .fixed_pos(pos2(menu_x, menu_y))
            .order(egui::Order::Tooltip)
            .show(&ctx, |ui| {
                ui.multiply_opacity(more_fade);
                let bg_slot = ui.painter().add(egui::Shape::Noop);
                let framed = Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width((menu_w - 16.0).max(160.0));
                        if current.from_me {
                            if widgets::menu_item_danger(
                                ui,
                                &palette,
                                Some(Icon::Trash),
                                delete_label.as_ref(),
                            ) {
                                app.actions.push(Action::DeleteStatus {
                                    id: current.id.clone(),
                                });
                                viewer.menu_open = false;
                                if reel.items.len() <= 1 {
                                    close = true;
                                } else {
                                    step_delta = 0;
                                    viewer.index = viewer.index.saturating_sub(1);
                                    viewer.started_at = now;
                                    viewer.elapsed_before_pause = 0.0;
                                    viewer.video_started_id = None;
                                    viewer.video_had_session = false;
                                }
                            }
                        } else if widgets::menu_item(
                            ui,
                            &palette,
                            Some(Icon::MessageCircle),
                            open_chat_label.as_ref(),
                        ) {
                            app.actions.push(Action::OpenChat(current.author.clone()));
                            viewer.menu_open = false;
                            close = true;
                        }
                        if let Some(path) = current
                            .content
                            .media()
                            .and_then(|m| m.path.as_ref())
                            .filter(|p| p.exists())
                        {
                            if widgets::menu_item(
                                ui,
                                &palette,
                                Some(Icon::Download),
                                download_label.as_ref(),
                            ) {
                                let name = path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| {
                                        let ext = path
                                            .extension()
                                            .and_then(|e| e.to_str())
                                            .unwrap_or("bin");
                                        format!("status.{ext}")
                                    });
                                app.actions.push(Action::SaveAttachmentAs {
                                    path: path.clone(),
                                    name,
                                });
                                viewer.menu_open = false;
                            }
                        }
                    });
                let rect = framed.response.rect;
                if rect.is_positive() {
                    ui.painter().set(
                        bg_slot,
                        super::glass::surface_faded(
                            &palette,
                            rect,
                            16.0,
                            palette.glass_popup(),
                            more_fade,
                        ),
                    );
                }
            });
        let menu_rect = area.response.rect;
        if viewer.menu_open
            && ctx.input(|input| {
                input.pointer.any_pressed()
                    && input
                        .pointer
                        .interact_pos()
                        .is_some_and(|pos| !menu_rect.contains(pos) && !more_btn_rect.contains(pos))
            })
        {
            viewer.menu_open = false;
        }
    }

    // Apply pause toggle
    if toggle_pause {
        if viewer.paused {
            viewer.paused = false;
            viewer.started_at = now;
            if is_video {
                app.actions.push(Action::SetStatusVideoPaused(false));
            }
        } else {
            viewer.elapsed_before_pause = elapsed;
            viewer.paused = true;
            if is_video {
                app.actions.push(Action::SetStatusVideoPaused(true));
            }
        }
    }

    // Apply navigation step
    if close {
        app.actions.push(Action::StopStatusVideo);
        app.status_viewer = None;
        return;
    }
    if step_delta > 0 {
        app.actions.push(Action::StopStatusVideo);
        if viewer.index + 1 < reel.items.len() {
            viewer.index += 1;
            viewer.started_at = now;
            viewer.elapsed_before_pause = 0.0;
            viewer.paused = false;
            viewer.video_started_id = None;
            viewer.video_had_session = false;
            viewer.show_reactions = false;
            viewer.menu_open = false;
            viewer.liked = false;
            app.status_viewer = Some(viewer);
        } else if reel_pos + 1 < ordered_reels.len() {
            let next_reel = &ordered_reels[reel_pos + 1];
            let next_idx = next_reel.items.iter().position(|s| !s.viewed).unwrap_or(0);
            open_viewer(app, &ctx, next_reel.author.clone(), next_idx);
        } else {
            app.status_viewer = None;
        }
    } else if step_delta < 0 {
        app.actions.push(Action::StopStatusVideo);
        if viewer.index > 0 {
            viewer.index -= 1;
            viewer.started_at = now;
            viewer.elapsed_before_pause = 0.0;
            viewer.paused = false;
            viewer.video_started_id = None;
            viewer.video_had_session = false;
            viewer.show_reactions = false;
            viewer.menu_open = false;
            viewer.liked = false;
            app.status_viewer = Some(viewer);
        } else if reel_pos > 0 {
            let prev_reel = &ordered_reels[reel_pos - 1];
            open_viewer(
                app,
                &ctx,
                prev_reel.author.clone(),
                prev_reel.items.len().saturating_sub(1),
            );
        } else {
            viewer.started_at = now;
            viewer.elapsed_before_pause = 0.0;
            viewer.video_started_id = None;
            viewer.video_had_session = false;
            app.status_viewer = Some(viewer);
        }
    } else {
        app.status_viewer = Some(viewer);
    }
}

fn fit_aspect(aspect: Vec2, bounds: Vec2) -> Vec2 {
    if aspect.x <= 0.0 || aspect.y <= 0.0 || bounds.x <= 0.0 || bounds.y <= 0.0 {
        return bounds.max(Vec2::splat(1.0));
    }
    let scale = (bounds.x / aspect.x).min(bounds.y / aspect.y);
    vec2((aspect.x * scale).max(1.0), (aspect.y * scale).max(1.0))
}

fn paint_caption_overlay(ui: &mut egui::Ui, media_rect: Rect, caption: &str) {
    let cap = caption.trim();
    if cap.is_empty() {
        return;
    }
    let max_w = media_rect.width().clamp(220.0, 520.0) - 24.0;
    let galley = ui.painter().layout(
        cap.to_owned(),
        theme::regular(14.5),
        Color32::WHITE,
        max_w.max(120.0),
    );
    let pad = vec2(16.0, 8.0);
    let box_size = galley.size() + pad * 2.0;
    let pill = Rect::from_center_size(
        pos2(media_rect.center().x, media_rect.bottom() - box_size.y * 0.5 - 12.0),
        box_size,
    );
    ui.painter()
        .rect_filled(pill, CornerRadius::same(10), Color32::from_black_alpha(165));
    ui.painter().galley(
        pos2(pill.center().x - galley.size().x * 0.5, pill.top() + pad.y),
        galley,
        Color32::WHITE,
    );
}

/// Draws the status body inside `stage_rect`. Returns `true` if the user clicked
/// the media/card to toggle Pause/Play.
fn render_status_content(
    ui: &mut egui::Ui,
    item: &StatusItem,
    stage_rect: Rect,
    video_status: Option<&crate::video::Status>,
    paused: bool,
) -> bool {
    let mut toggled = false;
    let max_w = stage_rect.width();
    let max_h = stage_rect.height();
    match &item.content {
        Content::Text { text, .. } => {
            let bg = argb_color(item.background_argb.unwrap_or(STATUS_COLORS[0]));
            let card_w = max_w.min(460.0);
            let card_h = max_h.min(720.0);
            let card_rect = Rect::from_center_size(stage_rect.center(), vec2(card_w, card_h));
            ui.painter()
                .rect_filled(card_rect, CornerRadius::same(16), bg);
            let resp = ui
                .interact(card_rect, ui.id().with("status-text-stage"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                toggled = true;
            }
            let inner = card_rect.shrink(28.0);
            let mut text_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(inner)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
            );
            let font = match item.font {
                Some(10) => egui::FontId::monospace(25.0),
                Some(6) => theme::semibold(27.0),
                _ => theme::medium(25.0),
            };
            text_ui.add(
                egui::Label::new(egui::RichText::new(text).font(font).color(Color32::WHITE))
                    .wrap()
                    .selectable(false),
            );
        }
        Content::Image { caption, media, .. } => {
            let aspect = match (media.width, media.height) {
                (Some(w), Some(h)) if w > 0 && h > 0 => vec2(w as f32, h as f32),
                _ => vec2(9.0, 16.0),
            };
            let size = fit_aspect(aspect, vec2(max_w, max_h));
            let media_rect = Rect::from_center_size(stage_rect.center(), size);
            if let Some(path) = media.path.as_ref().filter(|p| p.exists()) {
                let uri = crate::util::image_uri(path);
                egui::Image::from_uri(uri)
                    .fit_to_exact_size(media_rect.size())
                    .corner_radius(CornerRadius::same(12))
                    .paint_at(ui, media_rect);
            } else {
                ui.painter()
                    .rect_filled(media_rect, CornerRadius::same(12), Color32::from_rgb(20, 30, 36));
                if let Some(thumb) = item.thumbnail.as_deref() {
                    egui::Image::from_bytes(
                        format!("bytes://status-thumb-{}", item.id),
                        thumb.to_vec(),
                    )
                    .fit_to_exact_size(media_rect.size())
                    .corner_radius(CornerRadius::same(12))
                    .paint_at(ui, media_rect);
                }
                let mut spin_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(media_rect)
                        .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
                );
                match &media.state {
                    MediaState::Failed(err) => {
                        theme::text(
                            &mut spin_ui,
                            err,
                            theme::regular(12.5),
                            Color32::from_rgb(255, 130, 130),
                        );
                    }
                    _ => {
                        spin_ui.spinner();
                    }
                }
            }
            let resp = ui
                .interact(media_rect, ui.id().with("status-img-stage"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                toggled = true;
            }
            if let Some(cap) = caption.as_deref() {
                paint_caption_overlay(ui, media_rect, cap);
            }
        }
        Content::Video { caption, media, .. } => {
            let aspect = video_status
                .and_then(|s| s.frame.as_ref())
                .map(|f| f.size())
                .filter(|sz| sz[0] > 0 && sz[1] > 0)
                .map(|sz| vec2(sz[0] as f32, sz[1] as f32))
                .or_else(|| match (media.width, media.height) {
                    (Some(w), Some(h)) if w > 0 && h > 0 => Some(vec2(w as f32, h as f32)),
                    _ => None,
                })
                .unwrap_or_else(|| vec2(9.0, 16.0));
            let size = fit_aspect(aspect, vec2(max_w, max_h));
            let media_rect = Rect::from_center_size(stage_rect.center(), size);

            let has_frame = if let Some(frame) = video_status.and_then(|s| s.frame.as_ref()) {
                // Paint crisp inline decoded video frame with rounded mask feel
                ui.painter().image(
                    frame.id(),
                    media_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                true
            } else {
                ui.painter()
                    .rect_filled(media_rect, CornerRadius::same(12), Color32::from_rgb(20, 30, 36));
                if let Some(thumb) = item.thumbnail.as_deref() {
                    egui::Image::from_bytes(
                        format!("bytes://status-vthumb-{}", item.id),
                        thumb.to_vec(),
                    )
                    .fit_to_exact_size(media_rect.size())
                    .corner_radius(CornerRadius::same(12))
                    .paint_at(ui, media_rect);
                }
                false
            };

            let resp = ui
                .interact(media_rect, ui.id().with("status-vid-stage"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                toggled = true;
            }

            if !has_frame {
                let mut spin_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(media_rect)
                        .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
                );
                match &media.state {
                    MediaState::Failed(err) => {
                        theme::text(
                            &mut spin_ui,
                            err,
                            theme::regular(12.5),
                            Color32::from_rgb(255, 130, 130),
                        );
                    }
                    _ => {
                        spin_ui.spinner();
                    }
                }
            } else if paused {
                // Subtle center Play indicator when paused (matching WhatsApp Web)
                ui.painter().circle_filled(
                    media_rect.center(),
                    30.0,
                    Color32::from_black_alpha(135),
                );
                let icon_rect = Rect::from_center_size(media_rect.center(), Vec2::splat(26.0));
                theme::paint_icon(ui, Icon::Play, icon_rect, 26.0, Color32::WHITE);
            }

            if let Some(cap) = caption.as_deref() {
                paint_caption_overlay(ui, media_rect, cap);
            }
        }
        other => {
            theme::text(
                ui,
                &other.summary(),
                theme::medium(16.0),
                Color32::from_white_alpha(200),
            );
        }
    }
    toggled
}

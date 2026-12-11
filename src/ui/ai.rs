//! The Muse AI / Meta AI tab: lists the account's Muse AI (WASS) agents and
//! Meta AI assistants in the left column while keeping the open conversation
//! beside it on wide windows.

use egui::{Frame, Layout, Margin, Rect, Sense, Vec2, pos2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, AiBot};
use crate::theme::{self, Icon};
use crate::ui::widgets;

/// The AI bots list drawn in the sidebar column when `Page::Ai` is active.
pub fn list(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let query = app.ai_search.trim().to_lowercase();
    let bots: Vec<AiBot> = app
        .ai_bots
        .iter()
        .filter(|bot| {
            query.is_empty()
                || bot.name.to_lowercase().contains(&query)
                || bot.product.to_lowercase().contains(&query)
                || bot
                    .description
                    .as_deref()
                    .is_some_and(|desc| desc.to_lowercase().contains(&query))
        })
        .cloned()
        .collect();

    egui::ScrollArea::vertical()
        .id_salt("ai-bots-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.0);
            if app.ai_bots_loading && bots.is_empty() {
                ui.add_space(28.0);
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.add_space(8.0);
                    theme::text(
                        ui,
                        gettext(app.locale, "Loading AI assistants…").as_ref(),
                        theme::regular(13.0),
                        palette.secondary,
                    );
                });
                return;
            }
            if bots.is_empty() {
                ui.add_space(28.0);
                ui.vertical_centered(|ui| {
                    theme::text(
                        ui,
                        if query.is_empty() {
                            gettext(app.locale, "No AI assistants found").into_owned()
                        } else {
                            gettext(app.locale, "No matching AI assistants").into_owned()
                        },
                        theme::regular(13.5),
                        palette.secondary,
                    );
                    if let Some(err) = app.ai_bots_error.as_deref() {
                        ui.add_space(6.0);
                        theme::text(ui, err, theme::regular(11.5), palette.dim);
                    }
                    ui.add_space(12.0);
                    if theme::soft_button(
                        ui,
                        &palette,
                        Some(Icon::Refresh),
                        gettext(app.locale, "Refresh").as_ref(),
                        false,
                    )
                    .clicked()
                    {
                        app.actions.push(Action::RefreshAiBots);
                    }
                });
                return;
            }

            let muse_bots: Vec<&AiBot> = bots.iter().filter(|b| b.is_muse).collect();
            let other_bots: Vec<&AiBot> = bots.iter().filter(|b| !b.is_muse).collect();

            if !muse_bots.is_empty() {
                section_heading(ui, &palette, "Muse AI");
                for bot in muse_bots {
                    bot_row(app, ui, bot);
                }
            }
            if !other_bots.is_empty() {
                if !app.ai_bots.iter().all(|b| !b.is_muse) && !bots.iter().all(|b| !b.is_muse) {
                    ui.add_space(10.0);
                }
                section_heading(ui, &palette, "Meta AI");
                for bot in other_bots {
                    bot_row(app, ui, bot);
                }
            }
            ui.add_space(16.0);
        });
}

fn section_heading(ui: &mut egui::Ui, palette: &theme::Palette, title: &str) {
    ui.horizontal(|ui| {
        ui.add_space(18.0);
        theme::text(ui, title, theme::semibold(11.5), palette.dim);
    });
    ui.add_space(4.0);
}

fn bot_row(app: &mut App, ui: &mut egui::Ui, bot: &AiBot) {
    let palette = app.palette;
    let selected = app.open_chat.as_deref() == Some(bot.jid.as_str());
    let width = ui.available_width();
    let row_h = 62.0;
    let (outer, _) = ui.allocate_exact_size(vec2(width, row_h), Sense::hover());
    let card = outer.shrink2(vec2(8.0, 2.0));
    let response = ui
        .interact(card, ui.id().with(("ai-bot-row", &bot.jid)), Sense::click())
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
            ui.painter()
                .rect_filled(card, egui::CornerRadius::same(12), bg);
        }

        let avatar_size = 42.0;
        let avatar_rect = Rect::from_center_size(
            pos2(card.left() + 12.0 + avatar_size / 2.0, card.center().y),
            Vec2::splat(avatar_size),
        );
        let avatar = app.avatar(&bot.jid).map(|path| path.to_path_buf());
        widgets::paint_avatar(
            ui,
            &palette,
            avatar_rect,
            &bot.name,
            &bot.jid,
            avatar.as_deref(),
        );

        let text_left = avatar_rect.right() + 12.0;
        let text_width = (card.right() - 12.0 - text_left).max(0.0);

        let name_galley = super::accounts::single_line(
            ui,
            &bot.name,
            theme::semibold(14.0),
            palette.text,
            text_width,
        );
        let subtitle = bot
            .description
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&bot.product);
        let sub_galley = super::accounts::single_line(
            ui,
            subtitle,
            theme::regular(12.5),
            palette.secondary,
            text_width,
        );
        let total_h = name_galley.size().y + 2.0 + sub_galley.size().y;
        let top = card.center().y - total_h / 2.0;
        ui.painter()
            .galley(pos2(text_left, top), name_galley, palette.text);
        ui.painter().galley(
            pos2(text_left, top + 19.0),
            sub_galley,
            palette.secondary,
        );
    }
    if response.clicked() {
        app.actions.push(Action::PickAiBot {
            id: bot.jid.clone(),
            name: bot.name.clone(),
        });
    }
}

/// Empty right-hand state on the Muse AI page when no conversation is open.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    Frame::NONE
        .inner_margin(Margin::symmetric(32, 24))
        .show(ui, |ui| {
            ui.with_layout(Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                ui.vertical_centered(|ui| {
                    theme::icon(ui, Icon::AiRing, 44.0, palette.accent);
                    ui.add_space(14.0);
                    theme::text(
                        ui,
                        "Meta AI",
                        theme::semibold(20.0),
                        palette.text,
                    );
                    ui.add_space(6.0);
                    theme::text(
                        ui,
                        gettext(
                            app.locale,
                            "Select an AI assistant from the list to start chatting.",
                        )
                        .as_ref(),
                        theme::regular(13.5),
                        palette.secondary,
                    );
                    if app.ai_bots.is_empty() && !app.ai_bots_loading {
                        ui.add_space(16.0);
                        if theme::soft_button(
                            ui,
                            &palette,
                            Some(Icon::Refresh),
                            gettext(app.locale, "Refresh AI list").as_ref(),
                            false,
                        )
                        .clicked()
                        {
                            app.actions.push(Action::RefreshAiBots);
                        }
                    }
                });
            });
        });
}

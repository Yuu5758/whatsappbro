use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Vec2};

use crate::app::App;
use crate::model::Action;
use crate::theme::{self, Icon};
use crate::updates::DownloadState;

fn modal_id() -> egui::Id {
    egui::Id::new("whatsappbro-update")
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let fade_id = modal_id().with("apple-fade");
    if !app.show_update {
        let fade = crate::motion::fade(ctx, fade_id, false, 0.18, 0.14);
        if fade > 0.01 {
            let screen = ctx.content_rect();
            egui::Area::new(fade_id.with("backdrop"))
                .order(egui::Order::Foreground)
                .fixed_pos(screen.min)
                .interactable(false)
                .show(ctx, |ui| {
                    ui.painter().rect_filled(
                        screen,
                        0.0,
                        app.palette.shadow.gamma_multiply(0.72 * fade),
                    );
                });
        }
        return;
    }
    let Some(release) = app.update.clone() else {
        app.actions.push(Action::CloseUpdate);
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let fade = crate::motion::fade(ctx, fade_id, true, 0.20, 0.14);
    let margin = 22_i8;
    let frame = Frame::new()
        .fill(egui::Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::same(margin));
    let mut close = false;
    let installing = matches!(app.update_download, DownloadState::Installing);
    let response = egui::Modal::new(modal_id())
        .frame(frame)
        .backdrop_color(palette.shadow.gamma_multiply(0.72 * fade))
        .show(ctx, |ui| {
            ui.multiply_opacity(fade);
            let glass_bg = ui.painter().add(egui::Shape::Noop);
            ui.set_width(420.0_f32.min((ctx.content_rect().width() - 64.0).max(260.0)));
            ui.horizontal(|ui| {
                let (logo, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                theme::mark(ui, logo.center(), 36.0);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    theme::text(
                        ui,
                        crate::i18n::gettext(locale, "Update WhatsappBro"),
                        theme::bold(18.0),
                        palette.text,
                    );
                    theme::text(
                        ui,
                        format!("v{} → v{}", env!("CARGO_PKG_VERSION"), release.version),
                        theme::medium(13.0),
                        palette.accent,
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !installing {
                        close |= theme::icon_button(
                            ui,
                            Icon::X,
                            18.0,
                            palette.secondary,
                            palette.text,
                            &crate::i18n::gettext(locale, "Close update"),
                        )
                        .clicked();
                    }
                });
            });
            ui.add_space(16.0);
            enum Primary {
                Action(String, Option<Icon>, Action),
                OpenUrl(String, Option<Icon>),
            }
            let mut primary: Option<Primary> = None;
            let mut show_notes_link = true;
            match &app.update_download {
                DownloadState::Downloading { received, total } => {
                    let checking = *total > 0 && received == total;
                    theme::text(
                        ui,
                        if checking {
                            crate::i18n::gettext(locale, "Checking download…")
                        } else {
                            crate::i18n::gettext(locale, "Downloading update…")
                        },
                        theme::medium(14.0),
                        palette.text,
                    );
                    ui.add_space(8.0);
                    if *total > 0 {
                        ui.add(
                            egui::ProgressBar::new(*received as f32 / *total as f32)
                                .fill(palette.accent)
                                .desired_height(6.0),
                        );
                        ui.add_space(6.0);
                        let progress_text = crate::i18n::gettext(locale, "{received} of {total} MB")
                            .replace(
                                "{received}",
                                &format!("{:.1}", *received as f64 / 1_000_000.0),
                            )
                            .replace("{total}", &format!("{:.1}", *total as f64 / 1_000_000.0));
                        theme::text(
                            ui,
                            progress_text,
                            theme::regular(12.0),
                            palette.secondary,
                        );
                    } else {
                        theme::spinner(ui, 16.0, palette.accent);
                    }
                }
                DownloadState::Ready(_) => {
                    theme::text(
                        ui,
                        crate::i18n::gettext(locale, "Ready to install"),
                        theme::semibold(14.0),
                        palette.text,
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(crate::i18n::gettext(
                                locale,
                                "Finish any unsent messages or recordings before restarting. WhatsappBro will briefly disconnect, then reconnect automatically.",
                            ))
                            .font(theme::regular(14.0))
                            .color(palette.secondary),
                        )
                        .wrap(),
                    );
                    primary = Some(Primary::Action(
                        crate::i18n::gettext(locale, "Restart to update").into_owned(),
                        Some(Icon::Refresh),
                        Action::InstallUpdate,
                    ));
                }
                DownloadState::Installing => {
                    ui.horizontal(|ui| {
                        theme::spinner(ui, 16.0, palette.accent);
                        ui.add_space(6.0);
                        theme::text(
                            ui,
                            crate::i18n::gettext(locale, "Preparing to restart…"),
                            theme::regular(14.0),
                            palette.text,
                        );
                    });
                }
                DownloadState::Idle | DownloadState::Failed(_) => {
                    if let DownloadState::Failed(error) = &app.update_download {
                        message(ui, error, palette.danger);
                        ui.add_space(8.0);
                    }
                    match &app.update_support {
                        None => {
                            ui.horizontal(|ui| {
                                theme::spinner(ui, 16.0, palette.accent);
                                ui.add_space(6.0);
                                theme::text(
                                    ui,
                                    crate::i18n::gettext(locale, "Checking installation…"),
                                    theme::regular(13.5),
                                    palette.secondary,
                                );
                            });
                        }
                        Some(Err(reason)) => {
                            message(
                                ui,
                                &crate::i18n::gettext(
                                    locale,
                                    "A new version of WhatsappBro is available on GitHub.",
                                ),
                                palette.text,
                            );
                            ui.add_space(6.0);
                            message(ui, reason, palette.secondary);
                            show_notes_link = false;
                            primary = Some(Primary::OpenUrl(
                                crate::i18n::gettext(locale, "Download from GitHub").into_owned(),
                                Some(Icon::ExternalLink),
                            ));
                        }
                        Some(Ok(_)) => {
                            if !matches!(app.update_download, DownloadState::Failed(_)) {
                                message(
                                    ui,
                                    &crate::i18n::gettext(
                                        locale,
                                        "A new version of WhatsappBro is available on GitHub.",
                                    ),
                                    palette.secondary,
                                );
                            }
                            let label = if matches!(app.update_download, DownloadState::Failed(_)) {
                                crate::i18n::gettext(locale, "Retry download")
                            } else {
                                crate::i18n::gettext(locale, "Download update")
                            };
                            primary = Some(Primary::Action(
                                label.into_owned(),
                                Some(Icon::Download),
                                Action::DownloadUpdate,
                            ));
                        }
                    }
                }
            }
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if show_notes_link {
                    ui.add(egui::Hyperlink::from_label_and_url(
                        RichText::new(crate::i18n::gettext(locale, "Release notes"))
                            .font(theme::medium(13.0))
                            .color(palette.secondary),
                        &release.url,
                    ));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(button) = primary {
                        match button {
                            Primary::Action(label, icon, action) => {
                                if theme::soft_button(ui, &palette, icon, &label, true).clicked() {
                                    app.actions.push(action);
                                }
                            }
                            Primary::OpenUrl(label, icon) => {
                                if theme::soft_button(ui, &palette, icon, &label, true).clicked() {
                                    ctx.open_url(egui::OpenUrl::new_tab(&release.url));
                                }
                            }
                        }
                        ui.add_space(6.0);
                    }
                    if !installing
                        && theme::soft_button(
                            ui,
                            &palette,
                            None,
                            &crate::i18n::gettext(locale, "Later"),
                            false,
                        )
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
            let outer = ui.min_rect().expand(f32::from(margin));
            if outer.is_positive() {
                ui.painter().set(
                    glass_bg,
                    super::glass::surface_faded(&palette, outer, 20.0, palette.glass_popup(), fade),
                );
            }
        });
    if close || (!installing && response.should_close()) {
        app.actions.push(Action::CloseUpdate);
    }
}

fn message(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    let line = super::widgets::line(
        ui,
        text,
        theme::regular(13.5),
        color,
        ui.available_width(),
        usize::MAX,
    );
    let (rect, _) = ui.allocate_exact_size(line.size(), Sense::hover());
    line.paint(ui, rect.min, color);
}

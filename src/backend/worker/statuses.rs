//! WhatsApp Status (`status@broadcast`) ingestion, history sync, media
//! downloads, read receipts, posting (text/photo/video), revokes, and DM
//! replies quoting a status.

use std::collections::HashSet;
use std::path::PathBuf;

use whatsapp_rust::download::MediaType;
use whatsapp_rust::prelude::{Jid, MessageField, wa};
use whatsapp_rust::upload::UploadOptions;
use whatsapp_rust::wacore::download::Downloadable;
use whatsapp_rust::waproto::protobuf::EnumValue;
use whatsapp_rust::{MessageId, StatusPrivacySetting, StatusSendOptions};

use super::*;
use crate::model::{
    MediaState, STATUS_LIFETIME_SECS, StatusItem, StatusPrivacyMode, StatusPrivacySummary,
};

fn status_cutoff() -> i64 {
    crate::util::now().saturating_sub(STATUS_LIFETIME_SECS)
}

fn font_from_i32(font: i32) -> wa::message::extended_text_message::FontType {
    use wa::message::extended_text_message::FontType;
    match font {
        1 => FontType::SYSTEM_TEXT,
        2 => FontType::FB_SCRIPT,
        6 => FontType::SYSTEM_BOLD,
        7 => FontType::MORNINGBREEZE_REGULAR,
        8 => FontType::CALISTOGA_REGULAR,
        9 => FontType::EXO2_EXTRABOLD,
        10 => FontType::COURIERPRIME_BOLD,
        _ => FontType::SYSTEM,
    }
}

fn font_to_i32(font: wa::message::extended_text_message::FontType) -> i32 {
    use wa::message::extended_text_message::FontType;
    match font {
        FontType::SYSTEM_TEXT => 1,
        FontType::FB_SCRIPT => 2,
        FontType::SYSTEM_BOLD => 6,
        FontType::MORNINGBREEZE_REGULAR => 7,
        FontType::CALISTOGA_REGULAR => 8,
        FontType::EXO2_EXTRABOLD => 9,
        FontType::COURIERPRIME_BOLD => 10,
        _ => 0,
    }
}

pub(super) fn summarize_privacy(
    action: Option<&wa::sync_action_value::StatusPrivacyAction>,
) -> StatusPrivacySummary {
    use wa::sync_action_value::status_privacy_action::StatusDistributionMode;
    let Some(action) = action else {
        return StatusPrivacySummary::default();
    };
    let mode = match action.mode {
        Some(EnumValue::Known(StatusDistributionMode::CONTACTS)) => StatusPrivacyMode::Contacts,
        Some(EnumValue::Known(StatusDistributionMode::ALLOW_LIST)) => StatusPrivacyMode::AllowList,
        Some(EnumValue::Known(StatusDistributionMode::DENY_LIST)) => StatusPrivacyMode::DenyList,
        _ => StatusPrivacyMode::Unknown,
    };
    StatusPrivacySummary {
        mode,
        list_count: action.user_jid.len(),
    }
}

/// Peels every wrapper WhatsApp uses around a Status payload (including
/// `associatedChildMessage`, `statusMentionMessage`, `statusAddYours`, and
/// `groupStatusMessage{,V2}`), which `MessageExt::get_base_message` does not
/// unwrap.
pub(super) fn unwrap_status_message<'a>(message: &'a wa::Message) -> &'a wa::Message {
    let mut current = message;
    for _ in 0..8 {
        let next = current
            .device_sent_message
            .as_option()
            .and_then(|w| w.message.as_option())
            .or_else(|| {
                current
                    .ephemeral_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .view_once_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .view_once_message_v2
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .view_once_message_v2_extension
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .document_with_caption_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .edited_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .associated_child_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .status_mention_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .group_status_mention_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .status_add_yours
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .group_status_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .group_status_message_v2
                    .as_option()
                    .and_then(|w| w.message.as_option())
            });
        match next {
            Some(inner) => current = inner,
            None => break,
        }
    }
    current
}

fn status_style(base: &wa::Message) -> (Option<u32>, Option<i32>) {
    let Some(ext) = base.extended_text_message.as_option() else {
        return (None, None);
    };
    (ext.background_argb, ext.font.map(font_to_i32))
}

impl Worker {
    /// Prunes expired (>24h) statuses and emits all active statuses to the UI.
    pub(super) fn emit_statuses(&mut self) {
        let cutoff = status_cutoff();
        let _ = self.archive.prune_expired_statuses(cutoff);
        if let Ok(statuses) = self.archive.active_statuses(cutoff) {
            self.emit(Event::Statuses(statuses));
        }
    }

    /// Reads the latest synced status audience from `whatsapp-rust` and informs
    /// the UI so the composer shows the real privacy mode.
    pub(super) fn emit_status_privacy(&mut self) {
        let summary = self
            .client
            .as_ref()
            .and_then(|c| c.status().audience())
            .as_deref()
            .map(|a| summarize_privacy(Some(a)))
            .unwrap_or_default();
        self.emit(Event::StatusPrivacy(summary));
    }

    /// Handles one live incoming or own-device `status@broadcast` or `<status>` stanza.
    pub(super) fn ingest_status(&mut self, message: &Arc<wa::Message>, info: &MessageInfo) {
        let base = unwrap_status_message(message);
        if let Some(protocol) = base.protocol_message.as_option() {
            use wa::message::protocol_message::Type;
            if protocol.r#type == Some(Type::REVOKE)
                && let Some(target) = protocol.key.as_option().and_then(|key| key.id.clone())
                && self.archive.delete_status(&target).unwrap_or(false)
            {
                self.emit(Event::StatusRemoved(target));
            }
            return;
        }
        // Ignore status reactions/addons that target another status instead of
        // representing a status post themselves.
        if base.reaction_message.is_set() || base.enc_reaction_message.is_set() {
            return;
        }
        let timestamp = info.timestamp.as_secs();
        if timestamp < status_cutoff() {
            return;
        }
        let Some(content) = classify_base(base) else {
            log::debug!("status: skipped unclassified live status stanza");
            return;
        };
        if matches!(content, Content::Revoked | Content::DisappearingTimer { .. }) {
            return;
        }
        let from_me = info.source.is_from_me;
        let author = if from_me {
            self.me()
        } else {
            self.canonical(&info.source.sender)
        };
        if author.is_empty() {
            return;
        }
        let author_name =
            (!from_me && !info.push_name.is_empty()).then(|| info.push_name.to_string());
        let (background_argb, font) = status_style(base);
        let item = StatusItem {
            id: info.id.to_string(),
            author: author.clone(),
            author_name,
            from_me,
            timestamp,
            content,
            background_argb,
            font,
            thumbnail: thumbnail_of(base),
            viewed: from_me,
        };
        let raw = message.encode_to_vec();
        match self.archive.insert_status(&item, Some(&raw)) {
            Ok(()) => {
                log::info!("status: stored live update (from_me={from_me})");
                if let Ok(Some(stored)) = self.archive.status_by_id(&item.id) {
                    self.emit(Event::StatusUpdated(stored));
                } else {
                    self.emit(Event::StatusUpdated(item));
                }
            }
            Err(error) => {
                log::warn!("status: could not store live update: {error}");
            }
        }
    }

    /// Ingests `status_v3_messages` from a `HistorySync` payload.
    pub(super) fn ingest_history_statuses(&mut self, entries: Vec<wa::WebMessageInfo>) {
        if entries.is_empty() {
            return;
        }
        let cutoff = status_cutoff();
        let mut imported = 0usize;
        let mut changed = false;
        for info in entries {
            let Some(key) = info.key.as_option() else {
                continue;
            };
            let Some(id) = key.id.clone().filter(|id| !id.is_empty()) else {
                continue;
            };
            let timestamp = info.message_timestamp.unwrap_or(0) as i64;
            if timestamp < cutoff {
                continue;
            }
            let Some(message) = info.message.as_option() else {
                continue;
            };
            let base = unwrap_status_message(message);
            if let Some(protocol) = base.protocol_message.as_option() {
                if protocol.r#type == Some(wa::message::protocol_message::Type::REVOKE)
                    && let Some(target) = protocol.key.as_option().and_then(|k| k.id.clone())
                {
                    let _ = self.archive.delete_status(&target);
                    changed = true;
                }
                continue;
            }
            if base.reaction_message.is_set() || base.enc_reaction_message.is_set() {
                continue;
            }
            let Some(content) = classify_base(base) else {
                continue;
            };
            if matches!(content, Content::Revoked | Content::DisappearingTimer { .. }) {
                continue;
            }
            let from_me = key.from_me.unwrap_or(false);
            let raw_author = info
                .participant
                .as_deref()
                .or(key.participant.as_deref())
                .or_else(|| {
                    key.remote_jid
                        .as_deref()
                        .filter(|jid| !jid.is_empty() && *jid != "status@broadcast")
                })
                .filter(|s| !s.is_empty());
            let author = if from_me {
                self.me()
            } else if let Some(raw) = raw_author {
                self.canonical_str(raw)
            } else {
                continue;
            };
            if author.is_empty() {
                continue;
            }
            let author_name = info
                .push_name
                .clone()
                .filter(|name| !from_me && !name.is_empty());
            let (background_argb, font) = status_style(base);
            let viewed = from_me
                || matches!(
                    info.status,
                    Some(wa::web_message_info::Status::READ | wa::web_message_info::Status::PLAYED)
                );
            let item = StatusItem {
                id,
                author,
                author_name,
                from_me,
                timestamp,
                content,
                background_argb,
                font,
                thumbnail: thumbnail_of(base),
                viewed,
            };
            match self
                .archive
                .insert_status(&item, Some(&message.encode_to_vec()))
            {
                Ok(()) => {
                    imported += 1;
                    changed = true;
                }
                Err(error) => {
                    log::warn!("status: could not store history update: {error}");
                }
            }
        }
        if imported > 0 {
            log::info!("status: imported {imported} active updates from history sync");
        }
        if changed {
            self.emit_statuses();
        }
    }

    /// Marks one status viewed locally and sends a WhatsApp read receipt.
    pub(super) fn mark_status_viewed(&mut self, author: ChatId, id: String) {
        let changed = self.archive.mark_status_viewed(&id).unwrap_or(false);
        if changed && let Ok(Some(item)) = self.archive.status_by_id(&id) {
            self.emit(Event::StatusUpdated(item));
        }
        if !changed || self.is_me(&author) || author == self.me() {
            return;
        }
        let Some(client) = self.connected_client() else {
            return;
        };
        let sender = Self::jid_of(&author);
        tokio::spawn(async move {
            let to = Jid::status_broadcast();
            if let Err(error) = client.mark_as_read(&to, sender.as_ref(), &[id.as_str()]).await {
                log::debug!("status read receipt failed: {error}");
            }
        });
    }

    /// Downloads the encrypted photo or video for a status update into the cache.
    pub(super) fn download_status_media(&mut self, id: String) {
        let Some(client) = self.connected_client() else {
            return;
        };
        let Ok(Some(mut item)) = self.archive.status_by_id(&id) else {
            return;
        };
        if let Some(media) = item.content.media_mut() {
            if media.path.as_ref().is_some_and(|p| p.exists()) {
                return;
            }
            media.state = MediaState::Downloading;
            self.emit(Event::StatusUpdated(item.clone()));
        } else {
            return;
        }
        let Ok(Some(raw)) = self.archive.status_raw(&id) else {
            return;
        };
        let Ok(message) = wa::Message::decode_from_slice(&raw) else {
            return;
        };
        let base = unwrap_status_message(&message);
        let (downloadable, mime): (Box<dyn Downloadable>, String) =
            if let Some(image) = base.image_message.as_option() {
                (
                    Box::new(image.clone()),
                    image.mimetype.clone().unwrap_or_else(|| "image/jpeg".into()),
                )
            } else if let Some(video) = base
                .video_message
                .as_option()
                .or(base.ptv_message.as_option())
            {
                (
                    Box::new(video.clone()),
                    video.mimetype.clone().unwrap_or_else(|| "video/mp4".into()),
                )
            } else if let Some(audio) = base.audio_message.as_option() {
                (
                    Box::new(audio.clone()),
                    audio.mimetype.clone().unwrap_or_else(|| "audio/ogg".into()),
                )
            } else {
                return;
            };
        let dir = self.dirs.media_cache_dir();
        let path = media_path(&dir, "status@broadcast", &id, &mime, None);
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let result = download_attachment(
                &client,
                &*downloadable,
                &dir,
                &path,
                ATTACHMENT_DOWNLOAD_LIMIT,
            )
            .await;
            let _ = commands.send(Command::StatusMediaDownloaded { id, result });
        });
    }

    pub(super) fn status_media_downloaded(&mut self, id: String, result: Result<PathBuf, String>) {
        let Ok(Some(mut item)) = self.archive.status_by_id(&id) else {
            return;
        };
        if let Some(media) = item.content.media_mut() {
            match result {
                Ok(path) => {
                    media.path = Some(path);
                    media.state = MediaState::Idle;
                }
                Err(error) => {
                    media.state = MediaState::Failed(error);
                }
            }
        }
        let _ = self.archive.set_status_content(&id, &item.content);
        self.emit(Event::StatusUpdated(item));
    }

    /// Computes `(StatusPrivacySetting, recipients)` from the phone's synced
    /// status privacy setting and known contacts. Never guesses all contacts
    /// when the audience has not synced yet.
    fn resolve_status_audience(&self) -> Result<(StatusPrivacySetting, Vec<Jid>), String> {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode;
        let client = self
            .connected_client()
            .ok_or_else(|| "Not connected to WhatsApp".to_owned())?;
        let audience = client.status().audience().ok_or_else(|| {
            "Status privacy settings have not synced from your phone yet. Wait a moment and try again."
                .to_owned()
        })?;
        let mode = audience.mode.ok_or_else(|| {
            "Status privacy mode is unknown; open Status privacy on your phone to sync it."
                .to_owned()
        })?;
        let all_contacts = || -> Vec<Jid> {
            let mut seen = HashSet::new();
            let mut list = Vec::new();
            for contact in self.contacts.values() {
                if self.is_me(&contact.id) || contact.id == self.me() {
                    continue;
                }
                if let Some(jid) = Self::jid_of(&contact.id)
                    && (jid.is_pn() || jid.is_lid())
                    && seen.insert(jid.to_non_ad_string())
                {
                    list.push(jid.to_non_ad());
                }
            }
            list
        };
        match mode {
            EnumValue::Known(StatusDistributionMode::ALLOW_LIST) => {
                let recipients: Vec<Jid> = audience
                    .user_jid
                    .iter()
                    .filter_map(|raw| Self::jid_of(raw))
                    .map(|j| j.to_non_ad())
                    .collect();
                Ok((StatusPrivacySetting::AllowList, recipients))
            }
            EnumValue::Known(StatusDistributionMode::DENY_LIST) => {
                let denied: HashSet<String> = audience
                    .user_jid
                    .iter()
                    .map(|raw| self.canonical_str(raw))
                    .collect();
                let recipients = all_contacts()
                    .into_iter()
                    .filter(|j| !denied.contains(&self.canonical(j)))
                    .collect();
                Ok((StatusPrivacySetting::DenyList, recipients))
            }
            EnumValue::Known(StatusDistributionMode::CONTACTS) => {
                Ok((StatusPrivacySetting::Contacts, all_contacts()))
            }
            _ => Err("Unsupported status privacy mode on this account.".to_owned()),
        }
    }

    /// Posts a new text status update.
    pub(super) fn post_text_status(&mut self, text: String, background_argb: u32, font: i32) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let (privacy, recipients) = match self.resolve_status_audience() {
            Ok(pair) => pair,
            Err(error) => {
                self.emit(Event::Error(error));
                return;
            }
        };
        let me = self.me();
        let id = client.generate_message_id().into_string();
        let commands = self.commands.clone();
        self.emit(Event::StatusPosting(true));
        tokio::spawn(async move {
            let font_enum = font_from_i32(font);
            let options = match MessageId::new(&id) {
                Ok(mid) => StatusSendOptions::default()
                    .with_privacy(privacy)
                    .with_message_id(mid),
                Err(_) => StatusSendOptions::default().with_privacy(privacy),
            };
            match client
                .status()
                .send_text(&text, background_argb, font_enum, &recipients, options)
                .await
            {
                Ok(sent) => {
                    let msg_id = sent.message_id.to_string();
                    let mut proto = wa::Message::default();
                    proto.extended_text_message = MessageField::some({
                        let mut ext = wa::message::ExtendedTextMessage::default();
                        ext.text = Some(text.clone());
                        ext.background_argb = Some(background_argb);
                        ext.font = Some(font_enum);
                        ext
                    });
                    let item = StatusItem {
                        id: msg_id,
                        author: me,
                        author_name: None,
                        from_me: true,
                        timestamp: crate::util::now(),
                        content: Content::Text {
                            text,
                            preview: None,
                        },
                        background_argb: Some(background_argb),
                        font: Some(font),
                        thumbnail: None,
                        viewed: true,
                    };
                    let _ = commands.send(Command::StatusPosted {
                        item,
                        raw: proto.encode_to_vec(),
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::StatusPostFailed {
                        error: format!("Could not post status: {error}"),
                    });
                }
            }
        });
    }

    /// Posts a photo or video status from a local file.
    pub(super) fn post_media_status(&mut self, path: PathBuf, caption: String) {
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let (privacy, recipients) = match self.resolve_status_audience() {
            Ok(pair) => pair,
            Err(error) => {
                self.emit(Event::Error(error));
                return;
            }
        };
        let me = self.me();
        let id = client.generate_message_id().into_string();
        let caption_opt = (!caption.trim().is_empty()).then(|| caption.trim().to_owned());
        let commands = self.commands.clone();
        self.emit(Event::StatusPosting(true));
        tokio::spawn(async move {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            let is_video = matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "webm" | "mkv");
            let bytes = match tokio::fs::read(&path).await {
                Ok(b) => b,
                Err(error) => {
                    let _ = commands.send(Command::StatusPostFailed {
                        error: format!("Could not read file: {error}"),
                    });
                    return;
                }
            };
            let file_len = bytes.len() as u64;
            let options = match MessageId::new(&id) {
                Ok(mid) => StatusSendOptions::default()
                    .with_privacy(privacy)
                    .with_message_id(mid),
                Err(_) => StatusSendOptions::default().with_privacy(privacy),
            };
            if is_video {
                let upload = match client
                    .upload(bytes, MediaType::Video, UploadOptions::default())
                    .await
                {
                    Ok(u) => u,
                    Err(error) => {
                        let _ = commands.send(Command::StatusPostFailed {
                            error: format!("Could not upload video status: {error}"),
                        });
                        return;
                    }
                };
                match client
                    .status()
                    .send_video(upload.clone(), Vec::new(), 0, caption_opt.as_deref(), &recipients, options)
                    .await
                {
                    Ok(sent) => {
                        let proto = video_message(
                            upload,
                            VideoOptions::default(),
                        );
                        let item = StatusItem {
                            id: sent.message_id.to_string(),
                            author: me,
                            author_name: None,
                            from_me: true,
                            timestamp: crate::util::now(),
                            content: Content::Video {
                                caption: caption_opt,
                                media: Media {
                                    mime: "video/mp4".to_owned(),
                                    size: file_len,
                                    width: None,
                                    height: None,
                                    path: Some(path),
                                    state: MediaState::Idle,
                                    album: None,
                                },
                                seconds: None,
                                gif: false,
                                note: false,
                            },
                            background_argb: None,
                            font: None,
                            thumbnail: None,
                            viewed: true,
                        };
                        let _ = commands.send(Command::StatusPosted {
                            item,
                            raw: proto.encode_to_vec(),
                        });
                    }
                    Err(error) => {
                        let _ = commands.send(Command::StatusPostFailed {
                            error: format!("Could not post video status: {error}"),
                        });
                    }
                }
            } else {
                let (thumb, width, height) = tokio::task::spawn_blocking({
                    let bytes = bytes.clone();
                    move || match image::load_from_memory(&bytes) {
                        Ok(img) => {
                            let (w, h) = (img.width(), img.height());
                            let small = img.thumbnail(THUMBNAIL_SIDE, THUMBNAIL_SIDE);
                            let mut buf = Vec::new();
                            let _ = small.write_to(
                                &mut std::io::Cursor::new(&mut buf),
                                image::ImageFormat::Jpeg,
                            );
                            (buf, Some(w), Some(h))
                        }
                        Err(_) => (Vec::new(), None, None),
                    }
                })
                .await
                .unwrap_or_default();
                let upload = match client
                    .upload(bytes, MediaType::Image, UploadOptions::default())
                    .await
                {
                    Ok(u) => u,
                    Err(error) => {
                        let _ = commands.send(Command::StatusPostFailed {
                            error: format!("Could not upload photo status: {error}"),
                        });
                        return;
                    }
                };
                match client
                    .status()
                    .send_image(
                        upload.clone(),
                        thumb.clone(),
                        caption_opt.as_deref(),
                        &recipients,
                        options,
                    )
                    .await
                {
                    Ok(sent) => {
                        let proto = image_message(upload, ImageOptions::default());
                        let mime = mime_guess2::from_path(&path)
                            .first_or_octet_stream()
                            .essence_str()
                            .to_owned();
                        let item = StatusItem {
                            id: sent.message_id.to_string(),
                            author: me,
                            author_name: None,
                            from_me: true,
                            timestamp: crate::util::now(),
                            content: Content::Image {
                                caption: caption_opt,
                                media: Media {
                                    mime,
                                    size: file_len,
                                    width,
                                    height,
                                    path: Some(path),
                                    state: MediaState::Idle,
                                    album: None,
                                },
                                motion: None,
                            },
                            background_argb: None,
                            font: None,
                            thumbnail: (!thumb.is_empty()).then_some(thumb),
                            viewed: true,
                        };
                        let _ = commands.send(Command::StatusPosted {
                            item,
                            raw: proto.encode_to_vec(),
                        });
                    }
                    Err(error) => {
                        let _ = commands.send(Command::StatusPostFailed {
                            error: format!("Could not post photo status: {error}"),
                        });
                    }
                }
            }
        });
    }

    pub(super) fn status_posted(&mut self, item: StatusItem, raw: Vec<u8>) {
        self.emit(Event::StatusPosting(false));
        let _ = self.archive.insert_status(&item, Some(&raw));
        self.emit(Event::StatusUpdated(item));
    }

    pub(super) fn status_post_failed(&mut self, error: String) {
        self.emit(Event::StatusPosting(false));
        self.emit(Event::Error(error));
    }

    /// Revokes one of our own active status updates.
    pub(super) fn delete_status(&mut self, id: String) {
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let (privacy, recipients) = match self.resolve_status_audience() {
            Ok(pair) => pair,
            Err(error) => {
                self.emit(Event::Error(error));
                return;
            }
        };
        let _ = self.archive.delete_status(&id);
        self.emit(Event::StatusRemoved(id.clone()));
        tokio::spawn(async move {
            let Ok(mid) = MessageId::new(&id) else {
                return;
            };
            let options = StatusSendOptions::default().with_privacy(privacy);
            if let Err(error) = client.status().revoke(mid, &recipients, options).await {
                log::warn!("could not revoke status {id}: {error}");
            }
        });
    }

    /// Replies to a contact's status by sending a DM to `author` quoting the status.
    pub(super) fn reply_to_status(&mut self, author: ChatId, status_id: String, text: String) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let Some(client) = self.connected_client() else {
            self.emit(Event::Error("Not connected to WhatsApp".to_owned()));
            return;
        };
        let Some(jid) = Self::jid_of(&author) else {
            return;
        };
        let status_item = self.archive.status_by_id(&status_id).ok().flatten();
        let status_proto = self
            .archive
            .status_raw(&status_id)
            .ok()
            .flatten()
            .and_then(|raw| wa::Message::decode_from_slice(&raw).ok());

        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some(status_id.clone());
        context.participant = Some(author.clone());
        context.remote_jid = Some("status@broadcast".to_owned());
        if let Some(quoted_msg) = status_proto {
            context.quoted_message = MessageField::some(quoted_msg);
        }

        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some({
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some(text.clone());
            ext.context_info = MessageField::some(context);
            ext
        });
        let expiration = self.apply_ephemeral(&author, &mut message);
        let id = client.generate_message_id().into_string();
        let quoted = status_item.map(|s| Quoted {
            labelled: Some(s.content.labelled()),
            chat: Some("status@broadcast".to_owned()),
            mentions: Vec::new(),
            id: status_id,
            sender_name: s.author_name.or_else(|| self.name_for(&author)),
            sender: author.clone(),
            summary: s.content.summary(),
        });
        let row = Message {
            id: id.clone(),
            chat: author.clone(),
            sender: self.me(),
            sender_name: None,
            from_me: true,
            timestamp: crate::util::now(),
            content: Content::Text {
                text,
                preview: None,
            },
            status: Delivery::Pending,
            delivered_at: None,
            read_at: None,
            quoted,
            reactions: Vec::new(),
            history_order: None,
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        };
        self.ensure_chat(&author, None);
        self.store_message(row, Some(message.encode_to_vec()), None);
        let extra = self.outgoing_options_for(&author);
        tokio::spawn(send_outgoing(
            client,
            self.commands.clone(),
            author,
            jid,
            id,
            message,
            expiration,
            None,
            extra,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::wacore::types::message::{MessageInfo, MessageSource};

    fn make_text_status_proto(text: &str, bg: u32, font: i32) -> wa::Message {
        let mut msg = wa::Message::default();
        msg.extended_text_message = MessageField::some({
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some(text.to_owned());
            ext.background_argb = Some(bg);
            ext.font = Some(font_from_i32(font));
            ext
        });
        msg
    }

    #[test]
    fn summarize_privacy_maps_modes_and_counts() {
        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;

        let none = summarize_privacy(None);
        assert_eq!(none.mode, StatusPrivacyMode::Unknown);
        assert_eq!(none.list_count, 0);

        let mut action = wa::sync_action_value::StatusPrivacyAction::default();
        action.mode = Some(Mode::DENY_LIST.into());
        action.user_jid = vec!["1@s.whatsapp.net".into(), "2@s.whatsapp.net".into()];
        let deny = summarize_privacy(Some(&action));
        assert_eq!(deny.mode, StatusPrivacyMode::DenyList);
        assert_eq!(deny.list_count, 2);

        action.mode = Some(Mode::CONTACTS.into());
        let contacts = summarize_privacy(Some(&action));
        assert_eq!(contacts.mode, StatusPrivacyMode::Contacts);

        action.mode = Some(Mode::ALLOW_LIST.into());
        let allow = summarize_privacy(Some(&action));
        assert_eq!(allow.mode, StatusPrivacyMode::AllowList);
    }

    #[test]
    fn archive_statuses_crud_preserves_viewed_and_prunes_expired() {
        let archive = Archive::in_memory().unwrap();
        let now = crate::util::now();
        let fresh = StatusItem {
            id: "st-fresh".to_owned(),
            author: "628111@s.whatsapp.net".to_owned(),
            author_name: Some("Budi".to_owned()),
            from_me: false,
            timestamp: now - 60,
            content: Content::Text {
                text: "Hello status".to_owned(),
                preview: None,
            },
            background_argb: Some(0xFF1E6E4F),
            font: Some(6),
            thumbnail: None,
            viewed: false,
        };
        let old = StatusItem {
            id: "st-old".to_owned(),
            timestamp: now - STATUS_LIFETIME_SECS - 120,
            ..fresh.clone()
        };

        archive.insert_status(&fresh, Some(&[1, 2, 3])).unwrap();
        archive.insert_status(&old, None).unwrap();

        assert!(archive.mark_status_viewed("st-fresh").unwrap());
        // Re-inserting (e.g. from history resync) must keep viewed = true.
        archive.insert_status(&fresh, Some(&[1, 2, 3])).unwrap();
        let stored = archive.status_by_id("st-fresh").unwrap().unwrap();
        assert!(stored.viewed);
        assert_eq!(stored.background_argb, Some(0xFF1E6E4F));
        assert_eq!(stored.font, Some(6));
        assert_eq!(archive.status_raw("st-fresh").unwrap(), Some(vec![1, 2, 3]));

        let cutoff = now - STATUS_LIFETIME_SECS;
        let pruned = archive.prune_expired_statuses(cutoff).unwrap();
        assert_eq!(pruned, 1);
        let active = archive.active_statuses(cutoff).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "st-fresh");

        assert!(archive.delete_status("st-fresh").unwrap());
        assert!(archive.active_statuses(cutoff).unwrap().is_empty());
    }

    #[test]
    fn ingest_status_stores_styled_text_ignores_expired_and_handles_revoke() {
        let (mut worker, events_rx, _cmd_rx, _wa_rx) =
            crate::backend::worker::receipt_tests::worker();
        worker.me_pn = Some("628999@s.whatsapp.net".to_owned());
        let now = crate::util::now();

        let make_info = |id: &str, ts: i64| MessageInfo {
            source: MessageSource {
                chat: Jid::status_broadcast(),
                sender: "628111@s.whatsapp.net".parse().unwrap(),
                is_from_me: false,
                is_group: false,
                broadcast_list_owner: None,
                sender_alt: None,
                recipient: None,
                recipient_alt: None,
                addressing_mode: None,
            },
            id: id.into(),
            push_name: "Ayu".into(),
            timestamp: whatsapp_rust::wacore::time::from_secs(ts).unwrap(),
            ..Default::default()
        };

        // Expired status (>24h) is ignored.
        let expired_msg = Arc::new(make_text_status_proto("Too old", 0xFF1E6E4F, 0));
        worker.ingest_status(
            &expired_msg,
            &make_info("st-expired", now - STATUS_LIFETIME_SECS - 30),
        );
        assert!(worker.archive.status_by_id("st-expired").unwrap().is_none());

        // Fresh styled text status is persisted and emitted.
        let live_msg = Arc::new(make_text_status_proto("Halo semua", 0xFF7B4397, 10));
        worker.ingest_status(&live_msg, &make_info("st-live", now - 10));
        let stored = worker.archive.status_by_id("st-live").unwrap().unwrap();
        assert_eq!(stored.author, "628111@s.whatsapp.net");
        assert_eq!(stored.author_name.as_deref(), Some("Ayu"));
        assert_eq!(stored.background_argb, Some(0xFF7B4397));
        assert_eq!(stored.font, Some(10));
        assert!(!stored.viewed);

        // Revoke deletes it and emits StatusRemoved.
        let mut revoke = wa::Message::default();
        revoke.protocol_message = MessageField::some({
            let mut p = wa::message::ProtocolMessage::default();
            p.r#type = Some(wa::message::protocol_message::Type::REVOKE);
            p.key = MessageField::some({
                let mut k = wa::MessageKey::default();
                k.id = Some("st-live".to_owned());
                k
            });
            p
        });
        worker.ingest_status(&Arc::new(revoke), &make_info("st-revoke", now));
        assert!(worker.archive.status_by_id("st-live").unwrap().is_none());

        let events: Vec<Event> = events_rx.try_iter().collect();
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::StatusUpdated(s) if s.id == "st-live")));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::StatusRemoved(id) if id == "st-live")));
    }

    #[test]
    fn ingest_history_statuses_imports_active_entries_and_applies_revokes() {
        let (mut worker, events_rx, _cmd_rx, _wa_rx) =
            crate::backend::worker::receipt_tests::worker();
        worker.me_pn = Some("628999@s.whatsapp.net".to_owned());
        let now = crate::util::now() as u64;

        let make_web_info = |id: &str, from_me: bool, participant: &str, ts: u64, msg: wa::Message| {
            let mut info = wa::WebMessageInfo::default();
            info.key = MessageField::some({
                let mut k = wa::MessageKey::default();
                k.id = Some(id.to_owned());
                k.remote_jid = Some("status@broadcast".to_owned());
                k.from_me = Some(from_me);
                if !participant.is_empty() {
                    k.participant = Some(participant.to_owned());
                }
                k
            });
            info.message_timestamp = Some(ts);
            info.push_name = Some("Dina".to_owned());
            info.message = MessageField::some(msg);
            info
        };

        let entries = vec![
            make_web_info(
                "hist-1",
                false,
                "628222@s.whatsapp.net",
                now - 300,
                make_text_status_proto("Morning", 0xFF2B5C8F, 6),
            ),
            make_web_info(
                "hist-own",
                true,
                "",
                now - 100,
                make_text_status_proto("My own status", 0xFF1E6E4F, 0),
            ),
        ];

        worker.ingest_history_statuses(entries);
        let active = worker.archive.active_statuses(status_cutoff()).unwrap();
        assert_eq!(active.len(), 2);
        let own = active.iter().find(|s| s.id == "hist-own").unwrap();
        assert!(own.from_me);
        assert!(own.viewed);
        assert_eq!(own.author, "628999@s.whatsapp.net");

        let events: Vec<Event> = events_rx.try_iter().collect();
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Statuses(list) if list.len() == 2)));
    }

    #[test]
    fn ingest_routes_direct_status_stanza_and_unwraps_status_mention_wrapper() {
        let (mut worker, _events_rx, _cmd_rx, _wa_rx) =
            crate::backend::worker::receipt_tests::worker();
        worker.me_pn = Some("628999@s.whatsapp.net".to_owned());
        let now = crate::util::now();

        let inner = make_text_status_proto("Mentioned status", 0xFFC94A4A, 6);
        let mut wrapped = wa::Message::default();
        wrapped.status_mention_message = MessageField::some({
            let mut fp = wa::message::FutureProofMessage::default();
            fp.message = MessageField::some(inner);
            fp
        });
        let info = MessageInfo {
            is_status_stanza: true,
            source: MessageSource {
                chat: "628333@s.whatsapp.net".parse().unwrap(),
                sender: "628333@s.whatsapp.net".parse().unwrap(),
                is_from_me: false,
                is_group: false,
                ..Default::default()
            },
            id: "st-direct-mention".into(),
            push_name: "Zia".into(),
            timestamp: whatsapp_rust::wacore::time::from_secs(now - 5).unwrap(),
            ..Default::default()
        };

        // Call Worker::ingest() directly to verify `<status>` stanzas with a
        // non-broadcast `chat` JID route to statuses, NOT to DM chats.
        worker.ingest(&Arc::new(wrapped), &info);
        let stored = worker
            .archive
            .status_by_id("st-direct-mention")
            .unwrap()
            .expect("wrapped <status> stanza should be archived as status");
        assert_eq!(stored.author, "628333@s.whatsapp.net");
        assert_eq!(stored.background_argb, Some(0xFFC94A4A));
        assert!(matches!(
            stored.content,
            Content::Text { ref text, .. } if text == "Mentioned status"
        ));
        // Must not leak into the 1:1 DM transcript.
        assert!(worker
            .archive
            .message("628333@s.whatsapp.net", "st-direct-mention")
            .unwrap()
            .is_none());
    }

    #[test]
    fn read_self_receipt_on_status_broadcast_marks_status_viewed() {
        let (mut worker, events_rx, _cmd_rx, _wa_rx) =
            crate::backend::worker::receipt_tests::worker();
        worker.me_pn = Some("628999@s.whatsapp.net".to_owned());
        let now = crate::util::now();

        let msg = Arc::new(make_text_status_proto("Viewed on phone", 0xFF1E6E4F, 0));
        let info = MessageInfo {
            source: MessageSource {
                chat: Jid::status_broadcast(),
                sender: "628444@s.whatsapp.net".parse().unwrap(),
                is_from_me: false,
                is_group: true,
                ..Default::default()
            },
            id: "st-phone-viewed".into(),
            push_name: "Salam".into(),
            timestamp: whatsapp_rust::wacore::time::from_secs(now - 20).unwrap(),
            ..Default::default()
        };
        worker.ingest(&msg, &info);
        assert!(!worker
            .archive
            .status_by_id("st-phone-viewed")
            .unwrap()
            .unwrap()
            .viewed);

        let receipt = wa_events::Receipt::builder()
            .message_ids(vec!["st-phone-viewed".into()])
            .source(MessageSource {
                chat: Jid::status_broadcast(),
                sender: "628444@s.whatsapp.net".parse().unwrap(),
                ..Default::default()
            })
            .timestamp(whatsapp_rust::wacore::time::now_utc())
            .r#type(ReceiptType::ReadSelf)
            .offline(false)
            .build();
        worker.on_receipt(&receipt);
        assert!(worker
            .archive
            .status_by_id("st-phone-viewed")
            .unwrap()
            .unwrap()
            .viewed);
        let events: Vec<Event> = events_rx.try_iter().collect();
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::StatusUpdated(s) if s.id == "st-phone-viewed" && s.viewed)));
    }
}

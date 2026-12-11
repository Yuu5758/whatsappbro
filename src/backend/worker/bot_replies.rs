//! Meta AI and Muse AI messages, directory hydration, and outbound framing.
//!
//! A message that invokes Meta AI arrives wrapped in `bot_invoke_message`, and
//! AI bots answer with a `rich_response_message`: either structured
//! `submessages` (text, code, table, formula, image, map) or a JSON
//! `unified_response` payload. Readable parts become one text message, code in
//! a WhatsApp monospace block; a reply with none of them shows as an
//! unsupported message rather than vanishing.

use std::collections::HashSet;

use super::*;
use whatsapp_rust::mex_operation;
use whatsapp_rust::wacore::iq::mex_operations::{
    fetch_bot_profiles_gql, fetch_wass_bot_list_profiles_gql,
};
use whatsapp_rust::wacore_binary::Node;
use whatsapp_rust::wacore_binary::builder::NodeBuilder;
use whatsapp_rust::waproto::whatsapp::AIRichResponseMessage;
use whatsapp_rust::waproto::whatsapp::AIRichResponseSubMessage;
use whatsapp_rust::waproto::whatsapp::bot_capability_metadata::BotCapabilityType;

/// Default Meta AI FBID JID (`WAWebBotUtils.META_BOT_FBID_WID`).
pub(super) const META_AI_FBID_JID: &str = "867051314767696@bot";
/// Legacy Meta AI phone-number JID (`WAWebBotUtils.META_BOT_PN_WID`).
pub(super) const META_AI_PN_JID: &str = "13135550002@s.whatsapp.net";
/// SMB Meta AI FBID JID (`WAWebBotUtils.META_BOT_SMB_FBID_WID`).
pub(super) const META_AI_SMB_FBID_JID: &str = "718584497008509@bot";
/// Legacy SMB Meta AI phone-number JID (`WAWebBotUtils.META_BOT_SMB_PN_WID`).
pub(super) const META_AI_SMB_PN_JID: &str = "13135550202@s.whatsapp.net";
/// Meta Hatch personal assistant JID (`WAWebBotUtils.HATCH_BOT_FBID_WID`).
pub(super) const HATCH_BOT_FBID_JID: &str = "1807055946647697@bot";

/// What an unreadable reply is called in its placeholder.
const UNREADABLE: &str = "Meta AI reply";

/// Rewrites legacy Meta AI PN JIDs to their `@bot` FBIDs for sending, matching
/// `WAWebSimpleSignalPNToFBIDMigration.maybeReplaceWidWithFbIdForBotSend`.
pub(super) fn wire_jid_for_send(jid: &Jid) -> Jid {
    match jid.to_non_ad_string().as_str() {
        META_AI_PN_JID => META_AI_FBID_JID.parse().unwrap_or_else(|_| jid.clone()),
        META_AI_SMB_PN_JID => META_AI_SMB_FBID_JID.parse().unwrap_or_else(|_| jid.clone()),
        _ => jid.clone(),
    }
}

/// `persona_type` attribute for `<bot>` on 1:1 bot sends, matching
/// `WAWebSimpleSignalPNToFBIDMigration.genFbidBotPersonaType`.
pub(super) fn persona_type_for(jid: &Jid, is_muse: bool) -> Option<&'static str> {
    let bare = jid.to_non_ad_string();
    if bare == HATCH_BOT_FBID_JID {
        None
    } else if bare == META_AI_FBID_JID || bare == META_AI_SMB_FBID_JID {
        Some("default")
    } else if is_muse || jid.is_bot() {
        Some("ugc")
    } else {
        None
    }
}

/// Outgoing `<bot .../>` stanza child for 1:1 AI bot messages, matching
/// `WAWebSendMsgBotStanza.genBotStanzaNode`.
pub(super) fn bot_send_stanza_nodes(to: &Jid, is_muse: bool) -> Vec<Node> {
    if !to.is_bot() {
        return Vec::new();
    }
    let mut builder = NodeBuilder::new("bot")
        .attr("type", "prompt")
        .attr("agent_engagement_type", "direct_chat");
    if let Some(persona_type) = persona_type_for(to, is_muse) {
        builder = builder.attr("persona_type", persona_type);
    }
    vec![builder.build()]
}

/// Attaches `messageContextInfo.botMetadata` (persona id and readable rich
/// response capabilities) for 1:1 AI bot sends, matching
/// `WAWebGenerateBotMetadata`.
pub(super) fn attach_bot_metadata(message: &mut wa::Message, persona_id: Option<&str>, to: &Jid) {
    if !to.is_bot() {
        return;
    }
    let bare = to.to_non_ad_string();
    let is_hatch = bare == HATCH_BOT_FBID_JID;
    let mci = message.message_context_info.get_or_insert_default();
    if is_hatch && mci.message_secret.as_deref().is_none_or(|s| s.len() != 32) {
        let mut secret = [0u8; 32];
        if getrandom::fill(&mut secret).is_ok() {
            mci.message_secret = Some(secret.to_vec());
        }
    }
    let meta = mci.bot_metadata.get_or_insert_default();
    if !is_hatch && meta.persona_id.is_none() {
        let pid = persona_id
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                (bare == META_AI_FBID_JID || bare == META_AI_SMB_FBID_JID)
                    .then(|| to.user_base().to_owned())
            });
        meta.persona_id = pid;
    }
    let caps = meta.capability_metadata.get_or_insert_default();
    if caps.capabilities.is_empty() {
        let mut capabilities = vec![
            BotCapabilityType::PROGRESS_INDICATOR.into(),
            BotCapabilityType::RICH_RESPONSE_HEADING.into(),
            BotCapabilityType::RICH_RESPONSE_SUB_HEADING.into(),
            BotCapabilityType::RICH_RESPONSE_NESTED_LIST.into(),
            BotCapabilityType::RICH_RESPONSE_TABLE.into(),
            BotCapabilityType::RICH_RESPONSE_CODE.into(),
            BotCapabilityType::RICH_RESPONSE_STRUCTURED_RESPONSE.into(),
            BotCapabilityType::RICH_RESPONSE_LATEX.into(),
            BotCapabilityType::STREAMING_DISAGGREGATION.into(),
        ];
        if is_hatch {
            for cap in [
                BotCapabilityType::HATCH_NOTIFICATION_METADATA_EVENT_ENABLED,
                BotCapabilityType::HATCH_CONNECTOR_ACTION_CARD_ENABLED,
                BotCapabilityType::HATCH_SECURE_CREDENTIAL_CARD_ENABLED,
                BotCapabilityType::HATCH_BROWSER_TASK_CARD_ENABLED,
                BotCapabilityType::HATCH_ARTIFACT_CARD_ENABLED,
                BotCapabilityType::AI_MUSE_JARVIS_SCHEMA_ENABLED,
                BotCapabilityType::HATCH_CVM_ENABLED,
            ] {
                capabilities.push(cap.into());
            }
        }
        caps.capabilities = capabilities;
    }
}

/// Parses Muse AI / WASS bot list profiles from `WAWebFetchWassBotListProfilesGQLQuery`.
pub(super) fn parse_wass_profiles(data: &serde_json::Value) -> Vec<crate::model::AiBot> {
    let Some(list) = data
        .get("wass_account_list_profiles")
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };
    let mut bots = Vec::new();
    for item in list {
        if item
            .get("is_deprecated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            continue;
        }
        let Some(fbid) = item
            .get("bot_fbid")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let jid = if fbid.contains('@') {
            fbid.to_owned()
        } else {
            format!("{fbid}@bot")
        };
        let raw_product = item
            .get("product")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let is_muse = raw_product.eq_ignore_ascii_case("muse")
            || (raw_product.eq_ignore_ascii_case("hatch") && jid != HATCH_BOT_FBID_JID);
        let product = if is_muse {
            "Muse AI".to_owned()
        } else if raw_product.eq_ignore_ascii_case("hatch") {
            "Muse".to_owned()
        } else if raw_product.eq_ignore_ascii_case("meta_ai")
            || raw_product.eq_ignore_ascii_case("meta_ai_thread")
        {
            "Meta AI".to_owned()
        } else if raw_product.is_empty() {
            "Muse AI".to_owned()
        } else {
            raw_product.replace('_', " ")
        };
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fbid)
            .to_owned();
        let avatar_url = item
            .get("profile_pic_thumb_url")
            .and_then(|v| v.as_str())
            .or_else(|| item.get("profile_pic_full_url").and_then(|v| v.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let emoji = item
            .get("generated_emoji")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        bots.push(crate::model::AiBot {
            jid,
            name,
            description: None,
            product,
            persona_id: Some(fbid.to_owned()),
            avatar_url,
            emoji,
            is_muse,
        });
    }
    bots
}

/// Parses hydrated persona profiles from `WAWebFetchBotProfilesGQLQuery`.
pub(super) fn parse_genai_personas(data: &serde_json::Value) -> Vec<crate::model::AiBot> {
    let Some(list) = data
        .get("xfb_fetch_genai_personas")
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };
    let mut bots = Vec::new();
    for item in list {
        let Some(raw_jid) = item
            .get("jid")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let jid = raw_jid
            .parse::<Jid>()
            .map(|j| wire_jid_for_send(&j).to_non_ad_string())
            .unwrap_or_else(|_| raw_jid.to_owned());
        let latest = item.get("latest_published_version_for_viewer");
        let name = latest
            .and_then(|v| v.get("name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if jid == META_AI_FBID_JID {
                    "Meta AI"
                } else {
                    jid.split('@').next().unwrap_or(&jid)
                }
            })
            .to_owned();
        let description = latest
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let persona_id = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let is_meta = item
            .get("is_meta_created")
            .and_then(|v| v.as_bool())
            .unwrap_or(jid == META_AI_FBID_JID);
        bots.push(crate::model::AiBot {
            jid,
            name,
            description,
            product: if is_meta {
                "Meta AI".to_owned()
            } else {
                "AI Studio".to_owned()
            },
            persona_id,
            avatar_url: None,
            emoji: None,
            is_muse: false,
        });
    }
    bots
}

/// Fetches Muse AI (Hatch + WASS) profiles and first-party Meta AI directory
/// bots from WhatsApp using `whatsapp-rust`'s MEX and bot-list specs.
pub(super) async fn fetch_ai_bots(
    client: &Arc<Client>,
    cached_hatch: Option<super::hatch::HatchIdentity>,
    has_hatch_chat: bool,
) -> (Vec<crate::model::AiBot>, Option<String>) {
    let mut bots: Vec<crate::model::AiBot> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut last_error: Option<String> = None;

    // 0. Meta Hatch / Muse personal assistant (`1807055946647697@bot`).
    let hatch_linked = super::hatch::fetch_hatch_linked_status(client)
        .await
        .unwrap_or(false);
    if hatch_linked || has_hatch_chat || cached_hatch.as_ref().is_some_and(|h| h.linked || !h.name.is_empty()) {
        let name = cached_hatch
            .as_ref()
            .map(|h| h.name.trim())
            .filter(|n| !n.is_empty())
            .unwrap_or("Muse")
            .to_owned();
        if seen.insert(HATCH_BOT_FBID_JID.to_owned()) {
            bots.push(crate::model::AiBot {
                jid: HATCH_BOT_FBID_JID.to_owned(),
                name,
                description: Some("Muse AI personal assistant".to_owned()),
                product: "Muse AI".to_owned(),
                persona_id: None,
                avatar_url: None,
                emoji: None,
                is_muse: true,
            });
        }
    }

    // 1. WASS / Muse AI custom agents (e.g. Muse AI characters linked to the account).
    let wass_req = mex_operation!(fetch_wass_bot_list_profiles_gql)
        .request(fetch_wass_bot_list_profiles_gql::Variables::default());
    match client.mex().execute(wass_req).await {
        Ok(resp) => {
            if let Some(data) = resp.data.as_ref() {
                for bot in parse_wass_profiles(data) {
                    if seen.insert(bot.jid.clone()) {
                        bots.push(bot);
                    }
                }
            }
        }
        Err(error) => {
            log::debug!("WASS / Muse AI bot list query unavailable: {error}");
            last_error = Some(error.to_string());
        }
    }

    // 2. First-party bot directory IQ + persona hydration MEX query.
    match client.bots().list().await {
        Ok(list) => {
            let entries = list.flatten();
            let persona_ids: Vec<String> = entries
                .iter()
                .map(|entry| entry.persona_id.clone())
                .filter(|id| !id.is_empty())
                .collect();
            let mut hydrated: HashMap<String, crate::model::AiBot> = HashMap::new();
            if !persona_ids.is_empty() {
                let req = mex_operation!(fetch_bot_profiles_gql)
                    .raw_request(serde_json::json!({ "ids": persona_ids }));
                match client.mex().execute(req).await {
                    Ok(resp) => {
                        if let Some(data) = resp.data.as_ref() {
                            for bot in parse_genai_personas(data) {
                                hydrated.insert(bot.jid.clone(), bot);
                            }
                        }
                    }
                    Err(error) => {
                        log::debug!("Bot profile hydration failed: {error}");
                    }
                }
            }
            for entry in entries {
                let jid = wire_jid_for_send(&entry.jid).to_non_ad_string();
                if !seen.insert(jid.clone()) {
                    continue;
                }
                if let Some(bot) = hydrated.remove(&jid) {
                    bots.push(bot);
                } else {
                    let name = entry
                        .card_title
                        .filter(|title| !title.trim().is_empty())
                        .unwrap_or_else(|| {
                            if jid == META_AI_FBID_JID {
                                "Meta AI".to_owned()
                            } else {
                                jid.split('@').next().unwrap_or(&jid).to_owned()
                            }
                        });
                    bots.push(crate::model::AiBot {
                        jid,
                        name,
                        description: None,
                        product: "Meta AI".to_owned(),
                        persona_id: Some(entry.persona_id),
                        avatar_url: None,
                        emoji: None,
                        is_muse: false,
                    });
                }
            }
        }
        Err(error) => {
            log::debug!("Bot directory IQ unavailable: {error}");
            if bots.is_empty() {
                last_error = Some(error.to_string());
            }
        }
    }

    // 3. Always keep Meta AI reachable as a fallback entry if the account is connected.
    if seen.insert(META_AI_FBID_JID.to_owned()) {
        bots.push(crate::model::AiBot {
            jid: META_AI_FBID_JID.to_owned(),
            name: "Meta AI".to_owned(),
            description: Some("Ask Meta AI anything".to_owned()),
            product: "Meta AI".to_owned(),
            persona_id: Some("867051314767696".to_owned()),
            avatar_url: None,
            emoji: None,
            is_muse: false,
        });
    }

    // Order Muse AI agents first so custom/Muse characters appear prominently.
    bots.sort_by_key(|bot| (!bot.is_muse, bot.jid != META_AI_FBID_JID));
    let error = if bots.len() <= 1 { last_error } else { None };
    (bots, error)
}

/// The message inside a Meta AI invocation, unwrapped like the library's own
/// wrappers.
pub(super) fn invoked(base: &wa::Message) -> Option<&wa::Message> {
    base.bot_invoke_message
        .as_option()
        .and_then(|wrapper| wrapper.message.as_option())
        .map(|inner| inner.get_base_message())
}

/// A rich response as text or an interactive card (option picker, connector
/// action card, credential request, etc.).
pub(super) fn content(reply: &AIRichResponseMessage) -> Content {
    let parts: Vec<String> = reply.submessages.iter().filter_map(part).collect();
    if !parts.is_empty() {
        return Content::Text {
            text: parts.join("\n\n"),
            preview: None,
        };
    }
    if let Some(content) = reply
        .unified_response
        .as_option()
        .and_then(|unified| unified.data.as_deref())
        .and_then(unified_response_content)
    {
        return content;
    }
    Content::Unsupported {
        what: UNREADABLE.to_owned(),
    }
}

/// Re-resolves a clickable Jarvis quick-reply button (`inline_widgets` `option`
/// or `text_with_button` without a URL) from an archived `rich_response_message`.
/// Matches `WAWebHatchJarvisOptionPicker` which sends plain text without a quote.
pub(super) fn jarvis_button_reply(
    reply: &AIRichResponseMessage,
    button: usize,
) -> Option<wa::Message> {
    let data = reply.unified_response.as_option()?.data.as_deref()?;
    let Content::Interactive {
        card: Some(card), ..
    } = unified_response_content(data)?
    else {
        return None;
    };
    let btn = card.buttons.get(button)?;
    if btn.url.is_some() || !matches!(btn.action, crate::model::InteractiveAction::Reply) {
        return None;
    }
    let label = btn.label.trim();
    (!label.is_empty()).then(|| wa::Message::text(label))
}

/// Extracts a readable `Content` (text or interactive card with clickable
/// buttons/URLs) from `AIRichResponseUnifiedResponse.data`, matching
/// `WAWebUnifiedResponseUtils`, `WAWebHatchJarvisRender`, and
/// `WAWebBotConnectorActionCard`.
pub(super) fn unified_response_content(data: &[u8]) -> Option<Content> {
    let decoded;
    let slice = if data.starts_with(&[0x1f, 0x8b]) {
        decoded = super::hatch::gunzip_bounded(data, 4 * 1024 * 1024)?;
        decoded.as_slice()
    } else {
        data
    };
    let root: serde_json::Value = serde_json::from_slice(slice).ok()?;
    let envelope = parse_jarvis_envelope(&root);

    // 1. Check `jarvis_envelope` inline widgets (`option`, `text_with_button`,
    //    `complimentary_subscription`, `external_link`) first so option pickers
    //    use `stream_event_row.display_text` instead of the numbered fallback
    //    list in `sections`.
    if let Some(env) = envelope.as_ref()
        && let Some(card) = jarvis_inline_widgets_content(env, &root)
    {
        return Some(card);
    }

    // 2. Walk `sections` / `footer_sections` primitives (including connector
    //    action cards, credential requests, browser tasks, code blocks, and
    //    standard markdown primitives).
    let (section_text, section_buttons, section_needs_phone) = parse_unified_sections(&root);
    if !section_buttons.is_empty() {
        let body = section_text.unwrap_or_default();
        return Some(interactive_content(body, section_buttons, section_needs_phone));
    }

    // 3. Check `jarvis_envelope` `delta.presentation` cards (fallback when
    //    `sections` omitted a typed primitive).
    if let Some(env) = envelope.as_ref()
        && let Some(card) = jarvis_presentation_content(env)
    {
        return Some(card);
    }

    if let Some(text) = section_text {
        return Some(Content::Text {
            text,
            preview: None,
        });
    }

    // 4. Plain text fallback from `jarvis_envelope.stream_event_row`.
    if let Some(env) = envelope.as_ref()
        && let Some(text) = jarvis_fallback_text(env)
    {
        return Some(Content::Text {
            text,
            preview: None,
        });
    }

    None
}

/// Extracts plain text from `AIRichResponseUnifiedResponse.data`.
#[cfg(test)]
pub(super) fn unified_response_text(data: &[u8]) -> Option<String> {
    match unified_response_content(data)? {
        Content::Text { text, .. } | Content::Interactive { text, .. } => Some(text),
        _ => None,
    }
}

fn parse_jarvis_envelope(root: &serde_json::Value) -> Option<serde_json::Value> {
    let raw = root
        .get("passthrough_payload")
        .and_then(|p| p.get("jarvis_envelope"))
        .and_then(|v| v.as_str())?;
    serde_json::from_str(raw).ok()
}

fn non_empty_str<'a>(value: Option<&'a serde_json::Value>) -> Option<&'a str> {
    value
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn safe_web_url(value: Option<&serde_json::Value>) -> Option<String> {
    non_empty_str(value).and_then(crate::safety::preview_url)
}

fn interactive_content(
    body: String,
    buttons: Vec<crate::model::InteractiveButton>,
    needs_phone: bool,
) -> Content {
    let mut lines = Vec::new();
    if !body.trim().is_empty() {
        lines.push(body.clone());
    }
    for button in &buttons {
        if !button.label.trim().is_empty() {
            lines.push(button.label.clone());
        }
    }
    let text = lines.join("\n");
    Content::Interactive {
        text,
        card: Some(Box::new(crate::model::InteractiveCard {
            body,
            buttons,
            image: None,
            needs_phone,
            carousel: Vec::new(),
            thumbnail: None,
        })),
    }
}

fn connector_cta_label(action: Option<&str>, card_type: Option<&str>, explicit: Option<&str>) -> String {
    if let Some(label) = explicit {
        return label.to_owned();
    }
    match (action, card_type) {
        (Some("ADD_ACCOUNT"), _) | (_, Some("connector_add_account")) => "Add account".to_owned(),
        (Some("ADD_SCOPE"), _) | (_, Some("connector_scope")) => "Allow access".to_owned(),
        (_, Some("connector_reconnect")) => "Reconnect".to_owned(),
        (Some("CONNECT"), _) | (_, Some("connector")) => "Connect".to_owned(),
        _ => "Open".to_owned(),
    }
}

fn format_card_body(title: Option<&str>, subtitle: Option<&str>, extra: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(title) = title {
        parts.push(format!("*{title}*"));
    }
    if let Some(subtitle) = subtitle {
        parts.push(subtitle.to_owned());
    }
    if let Some(extra) = extra {
        parts.push(extra.to_owned());
    }
    parts.join("\n")
}

fn jarvis_inline_widgets_content(
    envelope: &serde_json::Value,
    root: &serde_json::Value,
) -> Option<Content> {
    let widgets = envelope.get("inline_widgets").and_then(|v| v.as_array())?;
    if widgets.is_empty() {
        return None;
    }
    let mut body_parts: Vec<String> = Vec::new();
    if let Some(display_text) = envelope
        .get("stream_event_row")
        .and_then(|row| row.get("display_text"))
        .and_then(|v| v.as_str())
        .map(str::trim_end)
        .filter(|s| !s.trim().is_empty())
    {
        body_parts.push(display_text.to_owned());
    }

    let mut buttons: Vec<crate::model::InteractiveButton> = Vec::new();
    for widget in widgets {
        let kind = widget.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let data = widget.get("data").unwrap_or(widget);
        match kind {
            "option" => {
                if let Some(options) = data.get("options").and_then(|v| v.as_array()) {
                    for opt in options {
                        let label = opt
                            .as_str()
                            .or_else(|| opt.get("label").and_then(|v| v.as_str()))
                            .or_else(|| opt.get("text").and_then(|v| v.as_str()))
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if let Some(label) = label {
                            buttons.push(crate::model::InteractiveButton {
                                label: label.to_owned(),
                                url: None,
                                action: crate::model::InteractiveAction::Reply,
                            });
                        }
                    }
                }
            }
            "text_with_button" | "complimentary_subscription" => {
                if let Some(text) = non_empty_str(data.get("text").or_else(|| data.get("body"))) {
                    if body_parts.is_empty() {
                        body_parts.push(text.to_owned());
                    }
                }
                if let Some(btn) = data.get("button")
                    && let Some(label) = non_empty_str(btn.get("label").or_else(|| btn.get("text")))
                {
                    let url = safe_web_url(btn.get("url"));
                    let action = if url.is_some() {
                        crate::model::InteractiveAction::Unavailable
                    } else {
                        crate::model::InteractiveAction::Reply
                    };
                    buttons.push(crate::model::InteractiveButton {
                        label: label.to_owned(),
                        url,
                        action,
                    });
                }
            }
            "external_link" => {
                let url = safe_web_url(data.get("url").or_else(|| data.get("action_url")));
                let label = non_empty_str(
                    data.get("label")
                        .or_else(|| data.get("title"))
                        .or_else(|| data.get("cta_label")),
                );
                if let (Some(label), Some(url)) = (label, url) {
                    buttons.push(crate::model::InteractiveButton {
                        label: label.to_owned(),
                        url: Some(url),
                        action: crate::model::InteractiveAction::Unavailable,
                    });
                }
            }
            _ => {}
        }
    }

    if buttons.is_empty() {
        return None;
    }
    if body_parts.is_empty()
        && let (Some(fallback), _, _) = parse_unified_sections(root)
    {
        body_parts.push(fallback);
    }
    Some(interactive_content(body_parts.join("\n\n"), buttons, false))
}

fn jarvis_presentation_content(envelope: &serde_json::Value) -> Option<Content> {
    let row = envelope.get("stream_event_row")?;
    if row.get("event_name").and_then(|v| v.as_str()) != Some("delta.presentation") {
        return None;
    }
    let payload = row.get("payload")?;
    let kind = payload.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let data = payload.get("data").unwrap_or(payload);
    match kind {
        "internal_link_action_card" => {
            let card_type = non_empty_str(data.get("type"));
            let title = non_empty_str(data.get("title"));
            let subtitle = non_empty_str(data.get("subtitle"));
            let inner = data.get("data").unwrap_or(data);
            let url = safe_web_url(
                inner
                    .get("url")
                    .or_else(|| inner.get("action_url"))
                    .or_else(|| inner.get("page_url"))
                    .or_else(|| data.get("url"))
                    .or_else(|| data.get("action_url")),
            );
            let action = non_empty_str(inner.get("action").or_else(|| data.get("action")));
            let explicit_cta =
                non_empty_str(inner.get("cta_label").or_else(|| data.get("cta_label")));
            let body = format_card_body(title, subtitle, None);
            if body.is_empty() && url.is_none() {
                return None;
            }
            let label = connector_cta_label(action, card_type, explicit_cta);
            let needs_phone = url.is_none();
            let buttons = vec![crate::model::InteractiveButton {
                label,
                url,
                action: crate::model::InteractiveAction::Unavailable,
            }];
            Some(interactive_content(body, buttons, needs_phone))
        }
        "browser_task" | "space_build_completed" | "external_link" => {
            let title = non_empty_str(data.get("title").or_else(|| data.get("name")));
            let subtitle = non_empty_str(
                data.get("subtitle")
                    .or_else(|| data.get("description"))
                    .or_else(|| data.get("status_text")),
            );
            let url = safe_web_url(data.get("url").or_else(|| data.get("action_url")));
            let body = format_card_body(title, subtitle, None);
            if let Some(url) = url {
                let label = non_empty_str(data.get("cta_label").or_else(|| data.get("label")))
                    .unwrap_or("Open")
                    .to_owned();
                return Some(interactive_content(
                    body,
                    vec![crate::model::InteractiveButton {
                        label,
                        url: Some(url),
                        action: crate::model::InteractiveAction::Unavailable,
                    }],
                    false,
                ));
            }
            (!body.is_empty()).then_some(Content::Text {
                text: body,
                preview: None,
            })
        }
        _ => None,
    }
}

fn parse_unified_sections(
    root: &serde_json::Value,
) -> (Option<String>, Vec<crate::model::InteractiveButton>, bool) {
    let mut pieces = Vec::new();
    let mut buttons = Vec::new();
    let mut needs_phone = false;

    for key in ["sections", "footer_sections"] {
        let Some(sections) = root.get(key).and_then(|v| v.as_array()) else {
            continue;
        };
        for section in sections {
            let Some(vm) = section.get("view_model") else {
                continue;
            };
            let mut primitives = Vec::new();
            if let Some(p) = vm.get("primitive") {
                primitives.push(p);
            }
            if let Some(ps) = vm.get("primitives").and_then(|v| v.as_array()) {
                primitives.extend(ps.iter());
            }
            for primitive in primitives {
                let typename = primitive
                    .get("__typename")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match typename {
                    "GenAIMuseConnectorActionCardPrimitive" => {
                        let title = non_empty_str(primitive.get("title"));
                        let subtitle = non_empty_str(primitive.get("subtitle"));
                        let action = non_empty_str(primitive.get("action"));
                        let cta = non_empty_str(primitive.get("cta_label"));
                        let url = safe_web_url(
                            primitive
                                .get("action_url")
                                .or_else(|| primitive.get("url")),
                        );
                        let body = format_card_body(title, subtitle, None);
                        if !body.is_empty() {
                            pieces.push(body);
                        }
                        if url.is_none() {
                            needs_phone = true;
                        }
                        buttons.push(crate::model::InteractiveButton {
                            label: connector_cta_label(action, Some("connector"), cta),
                            url,
                            action: crate::model::InteractiveAction::Unavailable,
                        });
                    }
                    "GenAISecureCredentialRequestPrimitive" => {
                        let title = non_empty_str(primitive.get("title"));
                        let subtitle = non_empty_str(primitive.get("subtitle"));
                        let host = non_empty_str(primitive.get("host"));
                        let url = safe_web_url(primitive.get("page_url"));
                        let body = format_card_body(title, subtitle, host);
                        if !body.is_empty() {
                            pieces.push(body);
                        }
                        if url.is_none() {
                            needs_phone = true;
                        }
                        buttons.push(crate::model::InteractiveButton {
                            label: "Open".to_owned(),
                            url,
                            action: crate::model::InteractiveAction::Unavailable,
                        });
                    }
                    "GenAICodeUXPrimitive" => {
                        if let Some(blocks) =
                            primitive.get("code_blocks").and_then(|v| v.as_array())
                        {
                            let code: String = blocks
                                .iter()
                                .filter_map(|b| b.get("content").and_then(|v| v.as_str()))
                                .collect();
                            let code = code.trim_matches('\n');
                            if !code.trim().is_empty() {
                                pieces.push(format!("```\n{code}\n```"));
                            }
                        }
                    }
                    "GenAIBrowserTaskPrimitive" | "GenAISpaceCardPrimitive" => {
                        let title = non_empty_str(primitive.get("title"));
                        let subtitle = non_empty_str(
                            primitive
                                .get("subtitle")
                                .or_else(|| primitive.get("description"))
                                .or_else(|| primitive.get("status_text")),
                        );
                        let body = format_card_body(title, subtitle, None);
                        if !body.is_empty() {
                            pieces.push(body);
                        }
                        if let Some(url) = safe_web_url(
                            primitive
                                .get("action_url")
                                .or_else(|| primitive.get("url")),
                        ) {
                            let label = non_empty_str(primitive.get("cta_label"))
                                .unwrap_or("Open")
                                .to_owned();
                            buttons.push(crate::model::InteractiveButton {
                                label,
                                url: Some(url),
                                action: crate::model::InteractiveAction::Unavailable,
                            });
                        }
                    }
                    _ => {
                        let text = primitive
                            .get("markdown")
                            .and_then(|v| v.as_str())
                            .or_else(|| primitive.get("text").and_then(|v| v.as_str()))
                            .or_else(|| primitive.get("body").and_then(|v| v.as_str()))
                            .or_else(|| primitive.get("content").and_then(|v| v.as_str()))
                            .or_else(|| primitive.get("status_text").and_then(|v| v.as_str()))
                            .or_else(|| primitive.get("title").and_then(|v| v.as_str()))
                            .map(str::trim_end)
                            .filter(|s| !s.trim().is_empty());
                        if let Some(text) = text {
                            pieces.push(text.to_owned());
                        }
                    }
                }
            }
        }
    }

    let text = (!pieces.is_empty()).then(|| pieces.join("\n\n"));
    (text, buttons, needs_phone)
}

fn jarvis_fallback_text(envelope: &serde_json::Value) -> Option<String> {
    let row = envelope.get("stream_event_row")?;
    let text = row
        .get("display_text")
        .and_then(|v| v.as_str())
        .or_else(|| {
            row.get("payload")
                .and_then(|p| {
                    p.get("display_text")
                        .or_else(|| p.get("fallback_text"))
                        .or_else(|| p.get("text"))
                })
                .and_then(|v| v.as_str())
        })
        .map(str::trim_end)
        .filter(|s| !s.trim().is_empty())?;
    Some(text.to_owned())
}

fn part(part: &AIRichResponseSubMessage) -> Option<String> {
    let mut pieces = Vec::new();
    if let Some(text) = part
        .message_text
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    if let Some(code) = part.code_metadata.as_option() {
        let body: String = code
            .code_blocks
            .iter()
            .filter_map(|block| block.code_content.as_deref())
            .collect();
        let body = body.trim_matches('\n');
        if !body.trim().is_empty() {
            pieces.push(format!("```\n{body}\n```"));
        }
    }
    if let Some(table) = part.table_metadata.as_option() {
        let rows = table
            .title
            .iter()
            .filter(|title| !title.trim().is_empty())
            .cloned()
            .chain(
                table
                    .rows
                    .iter()
                    .filter(|row| !row.items.is_empty())
                    .map(|row| row.items.join(" | ")),
            )
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            pieces.push(rows.join("\n"));
        }
    }
    if let Some(text) = part
        .latex_metadata
        .as_option()
        .and_then(|latex| latex.text.as_deref())
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    if let Some(text) = part
        .image_metadata
        .as_option()
        .and_then(|image| image.image_text.as_deref())
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    (!pieces.is_empty()).then(|| pieces.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::waproto::whatsapp::{
        AIRichResponseCodeMetadata, AIRichResponseMapMetadata, AIRichResponseTableMetadata,
        ai_rich_response_code_metadata::AIRichResponseCodeBlock,
        ai_rich_response_table_metadata::AIRichResponseTableRow,
    };

    fn text(text: &str) -> AIRichResponseSubMessage {
        {
            let mut proto = AIRichResponseSubMessage::default();
            proto.message_text = Some(text.into());
            proto
        }
    }

    fn reply(parts: Vec<AIRichResponseSubMessage>) -> wa::Message {
        {
            let mut proto = wa::Message::default();
            proto.rich_response_message = MessageField::some({
                let mut proto = AIRichResponseMessage::default();
                proto.submessages = parts;
                proto
            });
            // Bot replies carry their bot metadata here.
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        }
    }

    #[test]
    fn a_rich_reply_reads_as_one_text_message() {
        let code = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.code_metadata = MessageField::some({
                let mut proto = AIRichResponseCodeMetadata::default();
                proto.code_language = Some("rust".into());
                proto.code_blocks = ["fn main() ", "{}", "\n"]
                    .into_iter()
                    .map(|piece| {
                        let mut proto = AIRichResponseCodeBlock::default();
                        proto.code_content = Some(piece.into());
                        proto
                    })
                    .collect();
                proto
            });
            proto
        };
        let table = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.table_metadata = MessageField::some({
                let mut proto = AIRichResponseTableMetadata::default();
                proto.title = Some("Planets".into());
                proto.rows = vec![
                    {
                        let mut proto = AIRichResponseTableRow::default();
                        proto.items = vec!["Name".into(), "Moons".into()];
                        proto.is_heading = Some(true);
                        proto
                    },
                    {
                        let mut proto = AIRichResponseTableRow::default();
                        proto.items = vec!["Mars".into(), "2".into()];
                        proto.is_heading = None;
                        proto
                    },
                ];
                proto
            });
            proto
        };
        let map = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.map_metadata = MessageField::some(AIRichResponseMapMetadata::default());
            proto
        };
        let message = reply(vec![text("Here you go:\n"), code, table, map]);
        assert_eq!(
            classify(&message),
            Some(Content::text(
                "Here you go:\n\n```\nfn main() {}\n```\n\nPlanets\nName | Moons\nMars | 2"
            ))
        );
    }

    #[test]
    fn a_reply_without_readable_parts_is_a_placeholder() {
        let map = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.map_metadata = MessageField::some(AIRichResponseMapMetadata::default());
            proto
        };
        for message in [reply(Vec::new()), reply(vec![map, text("  ")])] {
            assert_eq!(
                classify(&message),
                Some(Content::Unsupported {
                    what: UNREADABLE.into()
                })
            );
        }
    }

    #[test]
    fn a_reply_keeps_its_quote() {
        let message = {
            let mut proto = wa::Message::default();
            proto.rich_response_message = MessageField::some({
                let mut proto = AIRichResponseMessage::default();
                proto.submessages = vec![text("Answer")];
                proto.context_info = MessageField::some({
                    let mut proto = wa::ContextInfo::default();
                    proto.stanza_id = Some("question".into());
                    proto
                });
                proto
            });
            proto
        };
        assert_eq!(
            context_of(&message).and_then(|context| context.stanza_id.as_deref()),
            Some("question")
        );
    }

    #[test]
    fn an_invocation_shows_the_message_inside_it() {
        let invocation = {
            let mut proto = wa::Message::default();
            proto.bot_invoke_message = MessageField::some({
                let mut proto = wa::message::FutureProofMessage::default();
                proto.message = MessageField::some({
                    let mut proto = wa::Message::default();
                    proto.extended_text_message = MessageField::some({
                        let mut proto = wa::message::ExtendedTextMessage::default();
                        proto.text = Some("@Meta AI what is a moth?".into());
                        proto.context_info = MessageField::some({
                            let mut proto = wa::ContextInfo::default();
                            proto.mentioned_jid = vec!["fixture@bot".into()];
                            proto
                        });
                        proto
                    });
                    proto
                });
                proto
            });
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(
            classify(&invocation),
            Some(Content::text("@Meta AI what is a moth?"))
        );
        assert_eq!(mentioned_of(&invocation), ["fixture@bot"]);
    }

    #[test]
    fn unknown_content_with_context_info_is_a_placeholder_and_metadata_alone_is_not() {
        let unknown = {
            let mut proto = wa::Message::default();
            proto.music_message = MessageField::some({
                let mut proto = wa::message::MusicMessage::default();
                proto.song_uri = Some("https://example.invalid/song".into());
                proto
            });
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert!(matches!(
            classify(&unknown),
            Some(Content::Unsupported { .. })
        ));
        let metadata = {
            let mut proto = wa::Message::default();
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(classify(&metadata), None);
        let key_share = {
            let mut proto = wa::Message::default();
            proto.sender_key_distribution_message = MessageField::some(Default::default());
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(classify(&key_share), None);
    }

    #[test]
    fn unified_response_extracts_markdown_sections() {
        let payload = serde_json::json!({
            "sections": [
                {
                    "view_model": {
                        "__typename": "GenAISingleLayoutViewModel",
                        "primitive": {
                            "__typename": "GenAIMarkdownTextUXPrimitive",
                            "markdown": "Got it — WhatsApp is now connected."
                        }
                    }
                }
            ]
        });
        let mut msg = wa::Message::default();
        msg.rich_response_message = MessageField::some({
            let mut rich = AIRichResponseMessage::default();
            rich.unified_response = MessageField::some({
                let mut ur = whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse::default();
                ur.data = Some(serde_json::to_vec(&payload).unwrap());
                ur
            });
            rich
        });
        assert_eq!(
            classify(&msg),
            Some(Content::text("Got it — WhatsApp is now connected."))
        );
    }

    #[test]
    fn wire_jid_and_bot_stanza_match_wa_web() {
        let legacy: Jid = META_AI_PN_JID.parse().unwrap();
        assert_eq!(wire_jid_for_send(&legacy).to_string(), META_AI_FBID_JID);

        let muse: Jid = "999888777666@bot".parse().unwrap();
        assert_eq!(wire_jid_for_send(&muse).to_string(), "999888777666@bot");
        let nodes = bot_send_stanza_nodes(&muse, true);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].tag, "bot");
        assert_eq!(
            nodes[0].attrs.get("type").map(|v| v.as_str()).as_deref(),
            Some("prompt")
        );
        assert_eq!(
            nodes[0]
                .attrs
                .get("agent_engagement_type")
                .map(|v| v.as_str())
                .as_deref(),
            Some("direct_chat")
        );
        assert_eq!(
            nodes[0]
                .attrs
                .get("persona_type")
                .map(|v| v.as_str())
                .as_deref(),
            Some("ugc")
        );

        let mut proto = wa::Message::text("hello alpha");
        attach_bot_metadata(&mut proto, Some("999888777666"), &muse);
        let meta = proto
            .message_context_info
            .as_option()
            .and_then(|m| m.bot_metadata.as_option())
            .expect("bot metadata attached");
        assert_eq!(meta.persona_id.as_deref(), Some("999888777666"));
        assert!(
            !meta
                .capability_metadata
                .as_option()
                .unwrap()
                .capabilities
                .is_empty()
        );
    }

    #[test]
    fn parses_wass_muse_profiles_and_skips_deprecated() {
        let data = serde_json::json!({
            "wass_account_list_profiles": [
                {
                    "bot_fbid": "123456789012345",
                    "name": "alpha",
                    "product": "MUSE",
                    "profile_pic_thumb_url": "https://example.invalid/alpha.jpg",
                    "is_deprecated": false
                },
                {
                    "bot_fbid": "999999999999999",
                    "name": "old-bot",
                    "product": "MUSE",
                    "is_deprecated": true
                }
            ]
        });
        let bots = parse_wass_profiles(&data);
        assert_eq!(bots.len(), 1);
        assert_eq!(bots[0].jid, "123456789012345@bot");
        assert_eq!(bots[0].name, "alpha");
        assert_eq!(bots[0].product, "Muse AI");
        assert!(bots[0].is_muse);
    }

    #[test]
    fn unified_response_falls_back_to_jarvis_envelope_and_supports_gzip() {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::io::Write;

        let jarvis = serde_json::json!({
            "envelope_version": 1,
            "stream_event_row": {
                "display_text": "hai yuu, masuk kok ✅",
                "display_text_ready": true,
                "event_name": "message.assistant"
            }
        });
        let payload = serde_json::json!({
            "response_id": "test-resp",
            "sections": [],
            "passthrough_payload": {
                "__typename": "XMSGGenAIJarvisPayload",
                "jarvis_envelope": serde_json::to_string(&jarvis).unwrap()
            }
        });
        let raw = serde_json::to_vec(&payload).unwrap();
        assert_eq!(
            unified_response_text(&raw).as_deref(),
            Some("hai yuu, masuk kok ✅")
        );

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&raw).unwrap();
        let compressed = gz.finish().unwrap();
        assert_eq!(
            unified_response_text(&compressed).as_deref(),
            Some("hai yuu, masuk kok ✅")
        );
    }

    #[test]
    fn hatch_bot_metadata_attaches_jarvis_capabilities_and_secret() {
        let hatch: Jid = HATCH_BOT_FBID_JID.parse().unwrap();
        let mut msg = wa::Message::text("tes hatch");
        attach_bot_metadata(&mut msg, None, &hatch);
        let mci = msg.message_context_info.as_option().unwrap();
        assert_eq!(mci.message_secret.as_deref().map(<[u8]>::len), Some(32));
        let meta = mci.bot_metadata.as_option().unwrap();
        assert_eq!(meta.persona_id, None);
        let caps = &meta.capability_metadata.as_option().unwrap().capabilities;
        assert!(caps.contains(&BotCapabilityType::AI_MUSE_JARVIS_SCHEMA_ENABLED.into()));
    }

    #[test]
    fn jarvis_option_widget_renders_interactive_buttons_without_numbered_fallback() {
        let jarvis = serde_json::json!({
            "envelope_version": 1,
            "inline_widgets": [
                {
                    "id": "widget-1",
                    "kind": "option",
                    "data": {
                        "button_style": "dotted_lines",
                        "options": ["Setuju, tes berhasil", "Tidak setuju"]
                    }
                }
            ],
            "stream_event_row": {
                "event_name": "message.assistant",
                "display_text": "Kamu setuju kalau tes WhatsApp ini berhasil?",
                "display_text_ready": true
            }
        });
        let payload = serde_json::json!({
            "sections": [{
                "view_model": {
                    "__typename": "GenAISingleLayoutViewModel",
                    "primitive": {
                        "__typename": "GenAIMarkdownTextUXPrimitive",
                        "text": "Kamu setuju kalau tes WhatsApp ini berhasil?\n\n1. Setuju, tes berhasil\n2. Tidak setuju"
                    }
                }
            }],
            "passthrough_payload": {
                "__typename": "XMSGGenAIJarvisPayload",
                "jarvis_envelope": serde_json::to_string(&jarvis).unwrap()
            }
        });
        let mut rich = AIRichResponseMessage::default();
        rich.unified_response = MessageField::some({
            let mut ur = whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse::default();
            ur.data = Some(serde_json::to_vec(&payload).unwrap());
            ur
        });

        let Content::Interactive { card: Some(card), .. } = content(&rich) else {
            panic!("expected interactive option card");
        };
        assert_eq!(card.body, "Kamu setuju kalau tes WhatsApp ini berhasil?");
        assert_eq!(card.buttons.len(), 2);
        assert_eq!(card.buttons[0].label, "Setuju, tes berhasil");
        assert_eq!(card.buttons[0].action, crate::model::InteractiveAction::Reply);
        assert_eq!(card.buttons[1].label, "Tidak setuju");

        let reply = jarvis_button_reply(&rich, 0).expect("re-resolved reply");
        assert_eq!(reply.conversation.as_deref(), Some("Setuju, tes berhasil"));
        assert!(jarvis_button_reply(&rich, 2).is_none());
    }

    #[test]
    fn connector_action_card_renders_title_subtitle_and_connect_url_button() {
        let payload = serde_json::json!({
            "sections": [{
                "view_model": {
                    "__typename": "GenAISingleLayoutViewModel",
                    "primitive": {
                        "__typename": "GenAIMuseConnectorActionCardPrimitive",
                        "card_id": "card-1",
                        "action": "CONNECT",
                        "connector_id": "gmail",
                        "title": "Gmail",
                        "subtitle": "Konektor",
                        "action_url": "https://agent.meta.ai/connectors/connect/gmail"
                    }
                }
            }]
        });
        let mut rich = AIRichResponseMessage::default();
        rich.unified_response = MessageField::some({
            let mut ur = whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse::default();
            ur.data = Some(serde_json::to_vec(&payload).unwrap());
            ur
        });

        let Content::Interactive { card: Some(card), .. } = content(&rich) else {
            panic!("expected interactive connector card");
        };
        assert_eq!(card.body, "*Gmail*\nKonektor");
        assert_eq!(card.buttons.len(), 1);
        assert_eq!(card.buttons[0].label, "Connect");
        assert_eq!(
            card.buttons[0].url.as_deref(),
            Some("https://agent.meta.ai/connectors/connect/gmail")
        );
    }

    #[test]
    fn unified_code_primitive_renders_monospace_block() {
        let payload = serde_json::json!({
            "sections": [{
                "view_model": {
                    "__typename": "GenAISingleLayoutViewModel",
                    "primitive": {
                        "__typename": "GenAICodeUXPrimitive",
                        "language": "rust",
                        "code_blocks": [
                            { "content": "fn main() {", "type": "code" },
                            { "content": "}\n", "type": "code" }
                        ]
                    }
                }
            }]
        });
        assert_eq!(
            unified_response_text(&serde_json::to_vec(&payload).unwrap()).as_deref(),
            Some("```\nfn main() {}\n```")
        );
    }
}

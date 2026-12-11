//! Meta Hatch / Muse (`1807055946647697@bot`) WASA root-secret sync, E2EE
//! outbound wrapping, and `channel.bootstrap` identity & avatar hydration.
//!
//! Unlike WASS custom bots (which carry plain profile URLs in GraphQL), the
//! Hatch personal assistant uses:
//! - App-state `regular_high` mutation `wasa_root_secret` to distribute a
//!   32-byte root secret and active target id.
//! - Outbound `Message.secretEncryptedMessage` (tag 82, `secretEncType`
//!   omitted) encrypted with dual-HKDF (`"Bot Message"`) + AES-256-GCM over
//!   that root secret for every message sent to `1807055946647697@bot`.
//! - E2EE `ProtocolMessage.AI_METADATA_OPERATION` (`hatchMetadataSync`) to
//!   bootstrap and push the assistant's real display name (e.g. `"alpha"`) and
//!   encrypted MMS `avatar.secure_image`.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::read::GzDecoder;
use hkdf::Hkdf;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use whatsapp_rust::download::MediaType;
use whatsapp_rust::prelude::{Client, Jid, MessageField, SendOptions, wa};
use whatsapp_rust::wacore::appstate::Mutation;
use whatsapp_rust::wacore::appstate::hash::HashState;
use whatsapp_rust::wacore::appstate::keys::{ExpandedAppStateKeys, expand_app_state_keys};
use whatsapp_rust::wacore::appstate::patch_decode::{PatchList, parse_patch_lists_ref};
use whatsapp_rust::wacore::appstate::processor::{process_patch, process_snapshot};
use whatsapp_rust::wacore::download::Downloadable;
use whatsapp_rust::wacore::iq::mex::MexDoc;
use whatsapp_rust::wacore::iq::spec::IqSpec;
use whatsapp_rust::wacore::request::{InfoQuery, InfoQueryType};
use whatsapp_rust::wacore::send::StanzaType;
use whatsapp_rust::wacore::store::traits::MsgSecretEntry;
use whatsapp_rust::wacore_binary::builder::NodeBuilder;
use whatsapp_rust::wacore_binary::{NodeContent, Server};
use whatsapp_rust::waproto::protobuf::Message as _;
use whatsapp_rust::{MexRequest, SendRequest};

use super::bot_replies::HATCH_BOT_FBID_JID;

/// GraphQL persisted query for Hatch linked status (`WAWebCanonicalHatchLinkedStatusGetQuery`).
const HATCH_LINKED_STATUS_DOC: MexDoc = MexDoc {
    name: "WAWebCanonicalHatchLinkedStatusGetQuery",
    id: "40110318915233219",
};

const BOT_MESSAGE_HKDF_INFO: &[u8] = b"Bot Message";
const MAX_GZIP_DECOMPRESSED: u64 = 4 * 1024 * 1024;
const REGULAR_HIGH_COLLECTION: &str = "regular_high";

pub(super) const WASA_SECRETS_META_KEY: &str = "wasa_secrets_v1";
pub(super) const HATCH_IDENTITY_META_KEY: &str = "hatch_identity_v1";

/// Active WASA root secret for one `@bot` chat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WasaRootSecret {
    pub target_id: String,
    #[serde(with = "base64_32")]
    pub secret: [u8; 32],
    pub epoch: i64,
}

/// One decoded `WASARootSecretAction.RootSecretEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WasaSecretEntry {
    pub chat: String,
    pub id: String,
    pub secret: [u8; 32],
    pub epoch: i64,
    pub active: bool,
}

/// Encrypted MMS descriptor from `identity.updated` (`avatar.secure_image`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct HatchSecureMedia {
    pub media_type: String,
    pub mime_type: Option<String>,
    pub direct_path: String,
    #[serde(with = "base64_vec")]
    pub media_key: Vec<u8>,
    #[serde(with = "base64_vec")]
    pub file_enc_sha256: Vec<u8>,
    #[serde(with = "base64_vec")]
    pub file_sha256: Vec<u8>,
    pub file_length: Option<u64>,
    pub url: Option<String>,
}

impl Downloadable for HatchSecureMedia {
    fn direct_path(&self) -> Option<&str> {
        (!self.direct_path.is_empty()).then_some(self.direct_path.as_str())
    }

    fn media_key(&self) -> Option<&[u8]> {
        (!self.media_key.is_empty()).then_some(self.media_key.as_slice())
    }

    fn file_enc_sha256(&self) -> Option<&[u8]> {
        (!self.file_enc_sha256.is_empty()).then_some(self.file_enc_sha256.as_slice())
    }

    fn file_sha256(&self) -> Option<&[u8]> {
        (!self.file_sha256.is_empty()).then_some(self.file_sha256.as_slice())
    }

    fn file_length(&self) -> Option<u64> {
        self.file_length
    }

    fn app_info(&self) -> MediaType {
        match self.media_type.as_str() {
            "video" => MediaType::Video,
            "audio" => MediaType::Audio,
            "document" => MediaType::Document,
            "sticker" => MediaType::Sticker,
            _ => MediaType::Image,
        }
    }

    fn static_url(&self) -> Option<&str> {
        self.url.as_deref().filter(|u| !u.is_empty())
    }
}

/// Persisted Hatch assistant identity (`1807055946647697@bot`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct HatchIdentity {
    pub name: String,
    pub linked: bool,
    pub secure_image: Option<HatchSecureMedia>,
}

/// Incremental update parsed from an incoming `HatchMetadataSync` message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HatchIdentityUpdate {
    pub name: Option<String>,
    pub secure_image: Option<HatchSecureMedia>,
}

/// Read-only `w:sync:app:state` snapshot request for `regular_high`.
/// Does not mutate `whatsapp-rust`'s internal sync cursors.
struct RegularHighSnapshotSpec;

impl IqSpec for RegularHighSnapshotSpec {
    type Response = Vec<PatchList>;
    type Error = whatsapp_rust::wacore::appstate::patch_decode::PatchDecodeError;

    fn build_iq(&self) -> InfoQuery<'static> {
        let collection = NodeBuilder::new("collection")
            .attr("name", REGULAR_HIGH_COLLECTION)
            .attr("return_snapshot", "true")
            .attr("version", "0")
            .build();
        let sync = NodeBuilder::new("sync").children([collection]).build();
        InfoQuery {
            namespace: "w:sync:app:state",
            query_type: InfoQueryType::Set,
            to: Jid::new("", Server::Pn),
            target: None,
            id: None,
            content: Some(NodeContent::Nodes(vec![sync])),
            timeout: Some(Duration::from_secs(30)),
        }
    }

    fn parse_response(
        &self,
        response: &whatsapp_rust::wacore_binary::NodeRef<'_>,
    ) -> Result<Self::Response, Self::Error> {
        parse_patch_lists_ref(response)
    }
}

/// Seeds `whatsapp-rust`'s `MsgSecretStore` with cached WASA root secrets so
/// incoming `<enc type="msmsg">` replies from Hatch decrypt immediately.
pub(super) async fn seed_msg_secrets_store(
    client: &Arc<Client>,
    secrets: &HashMap<String, WasaRootSecret>,
    me_lid: Option<&str>,
    me_pn: Option<&str>,
) {
    let entries: Vec<WasaSecretEntry> = secrets
        .iter()
        .map(|(chat, s)| WasaSecretEntry {
            chat: chat.clone(),
            id: s.target_id.clone(),
            secret: s.secret,
            epoch: s.epoch,
            active: true,
        })
        .collect();
    persist_wasa_entries_to_store(client, &entries, me_lid, me_pn).await;
}

async fn persist_wasa_entries_to_store(
    client: &Arc<Client>,
    entries: &[WasaSecretEntry],
    me_lid: Option<&str>,
    me_pn: Option<&str>,
) {
    if entries.is_empty() {
        return;
    }
    let senders: Vec<&str> = me_lid.into_iter().chain(me_pn).collect();
    if senders.is_empty() {
        return;
    }
    let mut rows = Vec::with_capacity(entries.len() * senders.len());
    for entry in entries {
        let chat: Arc<str> = Arc::from(entry.chat.as_str());
        let msg_id: Arc<str> = Arc::from(entry.id.as_str());
        for sender in &senders {
            rows.push(MsgSecretEntry {
                chat: Arc::clone(&chat),
                sender: Arc::from(*sender),
                msg_id: Arc::clone(&msg_id),
                secret: entry.secret,
                expires_at: 0,
                message_ts: 0,
            });
        }
    }
    let backend = client.persistence_manager().backend();
    if let Err(error) = backend.put_msg_secrets(rows).await {
        log::warn!("could not persist WASA root secrets to device store: {error}");
    }
}

/// Fetches a read-only `regular_high` AppState snapshot, extracts all
/// `wasa_root_secret` entries, persists them to `whatsapp-rust`'s
/// `MsgSecretStore`, and returns the active secret per bot JID.
pub(super) async fn sync_wasa_root_secrets(
    client: &Arc<Client>,
    me_lid: Option<&str>,
    me_pn: Option<&str>,
) -> Result<HashMap<String, WasaRootSecret>, String> {
    let lists = client
        .execute(RegularHighSnapshotSpec)
        .await
        .map_err(|e| e.to_string())?;

    let mut snapshots: Vec<wa::SyncdSnapshot> = Vec::new();
    let mut patches: Vec<wa::SyncdPatch> = Vec::new();

    for list in lists {
        if let Some(snapshot) = list.snapshot {
            match snapshot {
                whatsapp_rust::wacore::appstate::patch_decode::PatchSnapshot::Owned(snap) => {
                    snapshots.push(snap);
                }
                whatsapp_rust::wacore::appstate::patch_decode::PatchSnapshot::Downloaded(view) => {
                    snapshots.push(view.to_owned_message());
                }
            }
        } else if let Some(ext) = list.snapshot_ref {
            let bytes = client
                .download(&ext, Default::default())
                .await
                .map_err(|e| format!("snapshot download failed: {e}"))?;
            let snapshot = wa::SyncdSnapshot::decode_from_slice(&bytes)
                .map_err(|e| format!("snapshot decode failed: {e}"))?;
            snapshots.push(snapshot);
        }
        for mut patch in list.patches {
            if let Some(ext) = patch.external_mutations.as_option().cloned() {
                if let Ok(bytes) = client.download(&ext, Default::default()).await
                    && let Ok(muts) = wa::SyncdMutations::decode_from_slice(&bytes)
                {
                    patch.mutations.extend(muts.mutations);
                }
            }
            patches.push(patch);
        }
    }

    // Collect every unique sync key id referenced by records/mutations.
    let mut key_ids: HashSet<Vec<u8>> = HashSet::new();
    for snap in &snapshots {
        if let Some(id) = snap.key_id.as_option().and_then(|k| k.id.as_ref()) {
            key_ids.insert(id.clone());
        }
        for rec in &snap.records {
            if let Some(id) = rec.key_id.as_option().and_then(|k| k.id.as_ref()) {
                key_ids.insert(id.clone());
            }
        }
    }
    for patch in &patches {
        if let Some(id) = patch.key_id.as_option().and_then(|k| k.id.as_ref()) {
            key_ids.insert(id.clone());
        }
        for m in &patch.mutations {
            if let Some(id) = m
                .record
                .as_option()
                .and_then(|r| r.key_id.as_option())
                .and_then(|k| k.id.as_ref())
            {
                key_ids.insert(id.clone());
            }
        }
    }

    let backend = client.persistence_manager().backend();
    let mut expanded: HashMap<Vec<u8>, Arc<ExpandedAppStateKeys>> = HashMap::new();
    for key_id in key_ids {
        if let Ok(Some(sync_key)) = backend.get_sync_key(&key_id).await {
            expanded.insert(key_id, Arc::new(expand_app_state_keys(&sync_key.key_data)));
        }
    }

    let mut all_mutations: Vec<Mutation> = Vec::new();
    for mut snap in snapshots {
        // Drop records whose historical sync key is absent so one old rotated
        // key on an unrelated record does not block decoding `wasa_root_secret`.
        snap.records.retain(|rec| {
            rec.key_id
                .as_option()
                .and_then(|k| k.id.as_ref())
                .is_some_and(|id| expanded.contains_key(id))
        });
        if snap.records.is_empty() {
            continue;
        }
        let mut state = HashState::default();
        let lookup = |id: &[u8]| {
            expanded
                .get(id)
                .cloned()
                .ok_or_else(|| whatsapp_rust::wacore::appstate::AppStateError::KeyNotFound)
        };
        match process_snapshot(&snap, &mut state, lookup, false, REGULAR_HIGH_COLLECTION) {
            Ok(processed) => all_mutations.extend(processed.mutations),
            Err(error) => {
                log::debug!("regular_high snapshot decode for WASA secrets failed: {error}");
            }
        }
    }

    for mut patch in patches {
        patch.mutations.retain(|m| {
            m.record
                .as_option()
                .and_then(|r| r.key_id.as_option())
                .and_then(|k| k.id.as_ref())
                .is_some_and(|id| expanded.contains_key(id))
        });
        if patch.mutations.is_empty() {
            continue;
        }
        let mut state = HashState::default();
        let lookup = |id: &[u8]| {
            expanded
                .get(id)
                .cloned()
                .ok_or_else(|| whatsapp_rust::wacore::appstate::AppStateError::KeyNotFound)
        };
        match process_patch(
            &patch,
            &mut state,
            lookup,
            |_| Ok(None),
            false,
            REGULAR_HIGH_COLLECTION,
        ) {
            Ok(processed) => all_mutations.extend(processed.mutations),
            Err(error) => {
                log::debug!("regular_high patch decode for WASA secrets failed: {error}");
            }
        }
    }

    let entries = extract_wasa_secrets_from_mutations(&all_mutations);
    persist_wasa_entries_to_store(client, &entries, me_lid, me_pn).await;
    Ok(select_active_wasa_secrets(&entries))
}

/// Extracts all `wasa_root_secret` entries from decoded AppState mutations.
pub(super) fn extract_wasa_secrets_from_mutations(mutations: &[Mutation]) -> Vec<WasaSecretEntry> {
    use wa::sync_action_value::wasa_root_secret_action::root_secret_entry::Status;

    let mut entries = Vec::new();
    for m in mutations {
        if m.operation != wa::syncd_mutation::SyncdOperation::SET {
            continue;
        }
        if m.index.first().map(String::as_str) != Some("wasa_root_secret") {
            continue;
        }
        let Some(chat) = m.index.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(action) = m
            .action_value
            .as_ref()
            .and_then(|v| v.wasa_root_secret_action.as_option())
        else {
            continue;
        };
        for item in &action.secrets {
            let Some(id) = item.id.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(secret_bytes) = item.root_secret.as_deref() else {
                continue;
            };
            let Ok(secret) = <[u8; 32]>::try_from(secret_bytes) else {
                continue;
            };
            let epoch = item.epoch.unwrap_or(0);
            let active = item.status.unwrap_or(Status::INACTIVE) == Status::ACTIVE;
            entries.push(WasaSecretEntry {
                chat: chat.to_owned(),
                id: id.to_owned(),
                secret,
                epoch,
                active,
            });
        }
    }
    entries
}

/// Selects the active WASA root secret with the highest epoch per bot chat.
pub(super) fn select_active_wasa_secrets(
    entries: &[WasaSecretEntry],
) -> HashMap<String, WasaRootSecret> {
    let mut best: HashMap<String, (bool, i64, WasaRootSecret)> = HashMap::new();
    for entry in entries {
        let candidate = WasaRootSecret {
            target_id: entry.id.clone(),
            secret: entry.secret,
            epoch: entry.epoch,
        };
        let replace = match best.get(&entry.chat) {
            None => true,
            Some((cur_active, cur_epoch, _)) => {
                (entry.active, entry.epoch) > (*cur_active, *cur_epoch)
            }
        };
        if replace {
            best.insert(entry.chat.clone(), (entry.active, entry.epoch, candidate));
        }
    }
    best.into_iter().map(|(k, (_, _, v))| (k, v)).collect()
}

/// Wraps an inner E2E `wa::Message` in `Message.secretEncryptedMessage` (tag 82)
/// for outbound delivery to the Hatch bot (`1807055946647697@bot`), matching
/// `WAWebWasaHatchOutboundWrapper` and `WAWebWasaGenerateSecretEncryptedMessageProto`.
pub(super) fn wrap_hatch_outbound(
    inner: &wa::Message,
    stanza_id: &str,
    me_lid: &str,
    bot_jid: &str,
    root: &WasaRootSecret,
) -> Result<wa::Message, String> {
    let mut iv = [0u8; 12];
    getrandom::fill(&mut iv).map_err(|e| format!("random IV failed: {e}"))?;
    wrap_hatch_outbound_with_iv(inner, stanza_id, me_lid, bot_jid, root, iv)
}

fn wrap_hatch_outbound_with_iv(
    inner: &wa::Message,
    stanza_id: &str,
    me_lid: &str,
    bot_jid: &str,
    root: &WasaRootSecret,
    iv: [u8; 12],
) -> Result<wa::Message, String> {
    let key = derive_wasa_message_key(&root.secret, stanza_id, me_lid, bot_jid)?;
    let aad = build_outbound_aad(stanza_id, me_lid);
    let mut in_out = inner.encode_to_vec();

    let unbound = UnboundKey::new(&AES_256_GCM, &key)
        .map_err(|_| "AES-256-GCM key setup failed".to_owned())?;
    let sealing_key = LessSafeKey::new(unbound);
    sealing_key
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(iv), Aad::from(&aad), &mut in_out)
        .map_err(|_| "AES-256-GCM encryption failed".to_owned())?;

    let mut target_key = wa::MessageKey::default();
    target_key.remote_jid = Some(bot_jid.to_owned());
    target_key.from_me = Some(true);
    target_key.id = Some(root.target_id.clone());

    let mut sec = wa::message::SecretEncryptedMessage::default();
    sec.target_message_key = MessageField::some(target_key);
    sec.enc_payload = Some(in_out);
    sec.enc_iv = Some(iv.to_vec());
    // `secret_enc_type` and `remote_key_id` are deliberately omitted for Hatch WASA.

    let mut outer = wa::Message::default();
    outer.secret_encrypted_message = MessageField::some(sec);
    Ok(outer)
}

fn derive_wasa_message_key(
    root_secret: &[u8; 32],
    stanza_id: &str,
    me_lid: &str,
    bot_jid: &str,
) -> Result<[u8; 32], String> {
    let hk1 = Hkdf::<Sha256>::new(None, root_secret);
    let mut base_key = [0u8; 32];
    hk1.expand(BOT_MESSAGE_HKDF_INFO, &mut base_key)
        .map_err(|_| "WASA HKDF pass 1 failed".to_owned())?;

    let mut info = Vec::with_capacity(stanza_id.len() + me_lid.len() + bot_jid.len());
    info.extend_from_slice(stanza_id.as_bytes());
    info.extend_from_slice(me_lid.as_bytes());
    info.extend_from_slice(bot_jid.as_bytes());

    let hk2 = Hkdf::<Sha256>::new(None, &base_key);
    let mut msg_key = [0u8; 32];
    hk2.expand(&info, &mut msg_key)
        .map_err(|_| "WASA HKDF pass 2 failed".to_owned())?;
    Ok(msg_key)
}

fn build_outbound_aad(stanza_id: &str, me_lid: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(stanza_id.len() + 1 + me_lid.len());
    aad.extend_from_slice(stanza_id.as_bytes());
    aad.push(0);
    aad.extend_from_slice(me_lid.as_bytes());
    aad
}

/// Queries whether the account has a linked Hatch / Muse assistant channel.
pub(super) async fn fetch_hatch_linked_status(client: &Arc<Client>) -> Option<bool> {
    let req = MexRequest::new_raw(HATCH_LINKED_STATUS_DOC, &[], serde_json::json!({}));
    match client.mex().execute(req).await {
        Ok(resp) => resp.data.as_ref().and_then(parse_hatch_linked_status),
        Err(error) => {
            log::debug!("Hatch linked status MEX query unavailable: {error}");
            None
        }
    }
}

pub(super) fn parse_hatch_linked_status(data: &serde_json::Value) -> Option<bool> {
    let status = data
        .get("wa_genai_hatch_channel_metadata")
        .and_then(|v| v.get("linked_status"))?;
    let has_channel = status
        .get("has_channel")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_paired = status
        .get("is_paired")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let state = status
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    Some(has_channel || is_paired || state.eq_ignore_ascii_case("LINKED"))
}

/// Builds the inner `ProtocolMessage.AI_METADATA_OPERATION` (`channel.bootstrap`)
/// payload requesting `agent.status`, `identity.updated`, and `hitl.snapshot`.
pub(super) fn build_bootstrap_message(timestamp_ms: i64, request_id: String) -> wa::Message {
    let payload = serde_json::json!({
        "version": 1,
        "type": "req",
        "payload": {
            "method": "channel.bootstrap",
            "params": {
                "sections": ["agent.status", "identity.updated", "hitl.snapshot"]
            },
            "accepts_encoding": ["gzip"]
        }
    });
    let mut sync = wa::HatchMetadataSync::default();
    sync.data = Some(serde_json::to_vec(&payload).unwrap_or_default());
    sync.timestamp_ms = Some(timestamp_ms);
    sync.request_id = Some(request_id);

    let mut op = wa::AIMetadataOperation::default();
    op.hatch_metadata_sync = MessageField::some(sync);

    let mut proto = wa::message::ProtocolMessage::default();
    proto.r#type = Some(wa::message::protocol_message::Type::AI_METADATA_OPERATION);
    proto.ai_metadata_operation = MessageField::some(op);

    let mut secret = [0u8; 32];
    let _ = getrandom::fill(&mut secret);
    let mut mci = wa::MessageContextInfo::default();
    mci.message_secret = Some(secret.to_vec());

    let mut msg = wa::Message::default();
    msg.protocol_message = MessageField::some(proto);
    msg.message_context_info = MessageField::some(mci);
    msg
}

/// Maps the wire stanza type of an inner message to [`StanzaType`] so
/// WASA-wrapped `secretEncryptedMessage` stanzas preserve the inner message's
/// `type="..."` attribute.
pub(super) fn stanza_type_for(inner: &wa::Message) -> StanzaType {
    match whatsapp_rust::wacore::send::stanza_type_from_message(inner) {
        "media" => StanzaType::Media,
        "reaction" => StanzaType::Reaction,
        "poll" => StanzaType::Poll,
        "event" => StanzaType::Event,
        "pay" => StanzaType::Pay,
        _ => StanzaType::Text,
    }
}

/// Sends a WASA-encrypted `channel.bootstrap` request to `1807055946647697@bot`
/// so the Hatch assistant pushes `identity.updated` (name + encrypted avatar).
pub(super) async fn send_bootstrap(
    client: &Arc<Client>,
    me_lid: &str,
    root: &WasaRootSecret,
) -> Result<(), String> {
    let hatch_jid: Jid = HATCH_BOT_FBID_JID
        .parse()
        .map_err(|e| format!("invalid hatch jid: {e}"))?;
    let stanza_id = client.generate_message_id().into_string();
    let timestamp_ms = crate::util::now().saturating_mul(1000);
    let inner = build_bootstrap_message(timestamp_ms, random_uuid_v4());
    let wrapped = wrap_hatch_outbound(&inner, &stanza_id, me_lid, HATCH_BOT_FBID_JID, root)?;

    let bot_node = NodeBuilder::new("bot")
        .attr("agent_engagement_type", "direct_chat")
        .build();
    let msg_id = whatsapp_rust::MessageId::new(&stanza_id).map_err(|e| e.to_string())?;
    let options = SendOptions::default()
        .with_message_id(msg_id)
        .with_stanza_type_override(StanzaType::Text)
        .with_extra_stanza_nodes(vec![bot_node]);

    client
        .send(SendRequest::new(&hatch_jid, wrapped).with_options(options))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Parses an incoming `HatchMetadataSync` (`ProtocolMessage.AI_METADATA_OPERATION`)
/// for assistant identity updates (name + encrypted `avatar.secure_image`).
pub(super) fn parse_hatch_metadata_sync(sync: &wa::HatchMetadataSync) -> Option<HatchIdentityUpdate> {
    let data = sync.data.as_deref()?;
    parse_hatch_metadata_bytes(data)
}

pub(super) fn parse_hatch_metadata_bytes(data: &[u8]) -> Option<HatchIdentityUpdate> {
    let root: serde_json::Value = serde_json::from_slice(data).ok()?;
    let msg_type = root.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let payload = root.get("payload").unwrap_or(&root);

    // 1. Direct event push (`type: "event"`, `payload.event: "identity.updated"`).
    if msg_type.eq_ignore_ascii_case("event") || payload.get("event").is_some() {
        let event_name = payload
            .get("event")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if event_name == "identity.updated" {
            let body = payload.get("payload").unwrap_or(payload);
            return parse_identity_object(body);
        }
    }

    // 2. Bootstrap response (`type: "res"`, `status: "ok"`), possibly with
    //    `payload.body_encoding == "gzip"` + base64 `payload.body`.
    if msg_type.eq_ignore_ascii_case("res") {
        let decoded_body = decode_response_body(payload);
        let body = decoded_body.as_ref().unwrap_or(payload);
        if let Some(update) = find_identity_in_bootstrap(body) {
            return Some(update);
        }
    }

    // 3. Fallback if an identity object sits directly under `payload`.
    parse_identity_object(payload)
}

fn decode_response_body(payload: &serde_json::Value) -> Option<serde_json::Value> {
    let encoding = payload
        .get("body_encoding")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let body = payload.get("body")?;
    if encoding.eq_ignore_ascii_case("gzip") {
        let encoded = body.as_str()?;
        let compressed = BASE64.decode(encoded.trim()).ok()?;
        let plain = gunzip_bounded(&compressed, MAX_GZIP_DECOMPRESSED)?;
        return serde_json::from_slice(&plain).ok();
    }
    if let Some(s) = body.as_str() {
        return serde_json::from_str(s).ok();
    }
    Some(body.clone())
}

fn find_identity_in_bootstrap(body: &serde_json::Value) -> Option<HatchIdentityUpdate> {
    if let Some(sections) = body.get("sections") {
        if let Some(id_obj) = sections.get("identity.updated") {
            let inner = id_obj.get("payload").unwrap_or(id_obj);
            if let Some(update) = parse_identity_object(inner) {
                return Some(update);
            }
        }
        if let Some(arr) = sections.as_array() {
            for item in arr {
                let is_identity = item
                    .get("event")
                    .or_else(|| item.get("section"))
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s == "identity.updated" || s == "identity");
                if is_identity {
                    let inner = item.get("payload").or_else(|| item.get("data")).unwrap_or(item);
                    if let Some(update) = parse_identity_object(inner) {
                        return Some(update);
                    }
                }
            }
        }
    }
    if let Some(id_obj) = body.get("identity.updated").or_else(|| body.get("identity")) {
        let inner = id_obj.get("payload").unwrap_or(id_obj);
        if let Some(update) = parse_identity_object(inner) {
            return Some(update);
        }
    }
    parse_identity_object(body)
}

fn parse_identity_object(obj: &serde_json::Value) -> Option<HatchIdentityUpdate> {
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let secure_image = obj
        .get("avatar")
        .and_then(|av| av.get("secure_image").or_else(|| av.get("secureImage")))
        .or_else(|| obj.get("secure_image").or_else(|| obj.get("secureImage")))
        .and_then(parse_secure_media);
    if name.is_none() && secure_image.is_none() {
        return None;
    }
    Some(HatchIdentityUpdate { name, secure_image })
}

fn parse_secure_media(obj: &serde_json::Value) -> Option<HatchSecureMedia> {
    let direct_path = obj
        .get("direct_path")
        .or_else(|| obj.get("directPath"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let media_key_b64 = obj
        .get("media_key_b64")
        .or_else(|| obj.get("mediaKey"))
        .and_then(|v| v.as_str())?;
    let file_enc_sha256_b64 = obj
        .get("file_enc_sha256_b64")
        .or_else(|| obj.get("encFilehash"))
        .and_then(|v| v.as_str())?;
    let file_sha256_b64 = obj
        .get("file_sha256_b64")
        .or_else(|| obj.get("filehash"))
        .and_then(|v| v.as_str())?;

    let media_key = BASE64.decode(media_key_b64.trim()).ok()?;
    let file_enc_sha256 = BASE64.decode(file_enc_sha256_b64.trim()).ok()?;
    let file_sha256 = BASE64.decode(file_sha256_b64.trim()).ok()?;
    if media_key.is_empty() || file_enc_sha256.is_empty() || file_sha256.is_empty() {
        return None;
    }

    let media_type = obj
        .get("media_type")
        .or_else(|| obj.get("mediaType"))
        .and_then(|v| v.as_str())
        .unwrap_or("image")
        .to_owned();
    let mime_type = obj
        .get("mime_type")
        .or_else(|| obj.get("mimeType"))
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let file_length = obj
        .get("file_length")
        .or_else(|| obj.get("fileLength"))
        .and_then(|v| v.as_u64());
    let url = obj
        .get("url")
        .or_else(|| obj.get("staticUrl"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(HatchSecureMedia {
        media_type,
        mime_type,
        direct_path,
        media_key,
        file_enc_sha256,
        file_sha256,
        file_length,
        url,
    })
}

/// Decompresses a gzip stream up to `limit` bytes.
pub(super) fn gunzip_bounded(bytes: &[u8], limit: u64) -> Option<Vec<u8>> {
    let decoder = GzDecoder::new(bytes);
    let mut limited = decoder.take(limit.saturating_add(1));
    let mut out = Vec::new();
    limited.read_to_end(&mut out).ok()?;
    if (out.len() as u64) > limit {
        return None;
    }
    Some(out)
}

/// Downloads and decrypts `avatar.secure_image` via WhatsApp MMS, converts WebP
/// or other formats to a square JPEG, and saves it to the avatar cache paths.
pub(super) async fn download_hatch_avatar(
    client: &Arc<Client>,
    media: &HatchSecureMedia,
    thumb_path: PathBuf,
    full_path: PathBuf,
) -> Result<(PathBuf, PathBuf), String> {
    let raw = client
        .download(media, Default::default())
        .await
        .map_err(|e| format!("Hatch secure avatar download failed: {e}"))?;
    let jpeg = tokio::task::spawn_blocking(move || {
        match image::load_from_memory(&raw) {
            Ok(img) => super::square_picture_jpeg(&img).unwrap_or(raw),
            Err(_) => raw,
        }
    })
    .await
    .map_err(|e| e.to_string())?;

    for path in [&thumb_path, &full_path] {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| e.to_string())?;
        }
        tokio::fs::write(path, &jpeg)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok((thumb_path, full_path))
}

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    )
}

mod base64_32 {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let encoded = String::deserialize(d)?;
        let raw = BASE64
            .decode(encoded)
            .map_err(serde::de::Error::custom)?;
        <[u8; 32]>::try_from(raw.as_slice())
            .map_err(|_| serde::de::Error::custom("expected 32-byte WASA secret"))
    }
}

mod base64_vec {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let encoded = String::deserialize(d)?;
        BASE64.decode(encoded).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use whatsapp_rust::prelude::MessageBuilderExt;

    fn decrypt_outbound(
        outer: &wa::Message,
        stanza_id: &str,
        me_lid: &str,
        bot_jid: &str,
        root: &WasaRootSecret,
    ) -> wa::Message {
        let sec = outer.secret_encrypted_message.as_option().unwrap();
        assert_eq!(sec.secret_enc_type, None);
        let target_key = sec.target_message_key.as_option().unwrap();
        assert_eq!(target_key.remote_jid.as_deref(), Some(bot_jid));
        assert_eq!(target_key.from_me, Some(true));
        assert_eq!(target_key.id.as_deref(), Some(root.target_id.as_str()));

        let key = derive_wasa_message_key(&root.secret, stanza_id, me_lid, bot_jid).unwrap();
        let aad = build_outbound_aad(stanza_id, me_lid);
        let iv: [u8; 12] = sec.enc_iv.as_deref().unwrap().try_into().unwrap();
        let mut buf = sec.enc_payload.clone().unwrap();

        let unbound = UnboundKey::new(&AES_256_GCM, &key).unwrap();
        let opening_key = LessSafeKey::new(unbound);
        let plain = opening_key
            .open_in_place(Nonce::assume_unique_for_key(iv), Aad::from(&aad), &mut buf)
            .unwrap();
        wa::Message::decode_from_slice(plain).unwrap()
    }

    #[test]
    fn wasa_outbound_wrap_roundtrips_with_exact_hkdf_and_aad() {
        let root = WasaRootSecret {
            target_id: "ACE3A40AACBDE9F93E46EED1F67F70AB".to_owned(),
            secret: [0x42; 32],
            epoch: 3,
        };
        let inner = wa::Message::text("hai, tes singkat");
        let outer = wrap_hatch_outbound_with_iv(
            &inner,
            "3EB0DA0871FE7825E0BBBE",
            "73917209293051@lid",
            HATCH_BOT_FBID_JID,
            &root,
            [0x11; 12],
        )
        .unwrap();
        let decoded = decrypt_outbound(
            &outer,
            "3EB0DA0871FE7825E0BBBE",
            "73917209293051@lid",
            HATCH_BOT_FBID_JID,
            &root,
        );
        assert_eq!(decoded.conversation.as_deref(), Some("hai, tes singkat"));
    }

    #[test]
    fn selects_active_wasa_secret_with_highest_epoch() {
        let entries = vec![
            WasaSecretEntry {
                chat: HATCH_BOT_FBID_JID.to_owned(),
                id: "OLD".to_owned(),
                secret: [1; 32],
                epoch: 1,
                active: true,
            },
            WasaSecretEntry {
                chat: HATCH_BOT_FBID_JID.to_owned(),
                id: "INACTIVE_NEW".to_owned(),
                secret: [2; 32],
                epoch: 9,
                active: false,
            },
            WasaSecretEntry {
                chat: HATCH_BOT_FBID_JID.to_owned(),
                id: "ACTIVE_NEW".to_owned(),
                secret: [3; 32],
                epoch: 4,
                active: true,
            },
        ];
        let active = select_active_wasa_secrets(&entries);
        let picked = active.get(HATCH_BOT_FBID_JID).unwrap();
        assert_eq!(picked.target_id, "ACTIVE_NEW");
        assert_eq!(picked.secret, [3; 32]);
        assert_eq!(picked.epoch, 4);
    }

    #[test]
    fn parses_identity_updated_event_with_secure_image() {
        let raw = serde_json::json!({
            "version": 1,
            "type": "event",
            "payload": {
                "event": "identity.updated",
                "payload": {
                    "name": "alpha",
                    "avatar": {
                        "secure_image": {
                            "media_type": "image",
                            "mime_type": "image/webp",
                            "direct_path": "/v/t62.7118-24/avatar.enc",
                            "media_key_b64": BASE64.encode([7u8; 32]),
                            "file_enc_sha256_b64": BASE64.encode([8u8; 32]),
                            "file_sha256_b64": BASE64.encode([9u8; 32]),
                            "file_length": 12345,
                            "url": "https://mmg.whatsapp.net/v/t62.7118-24/avatar.enc"
                        }
                    }
                }
            }
        });
        let update = parse_hatch_metadata_bytes(&serde_json::to_vec(&raw).unwrap()).unwrap();
        assert_eq!(update.name.as_deref(), Some("alpha"));
        let img = update.secure_image.expect("secure image parsed");
        assert_eq!(img.direct_path(), Some("/v/t62.7118-24/avatar.enc"));
        assert_eq!(img.app_info(), MediaType::Image);
        assert_eq!(img.file_length(), Some(12345));
    }

    #[test]
    fn parses_gzipped_bootstrap_response() {
        let body = serde_json::json!({
            "sections": {
                "identity.updated": {
                    "name": "alpha",
                    "avatar": {
                        "secure_image": {
                            "media_type": "image",
                            "direct_path": "/v/t62/alpha.enc",
                            "media_key_b64": BASE64.encode([1u8; 32]),
                            "file_enc_sha256_b64": BASE64.encode([2u8; 32]),
                            "file_sha256_b64": BASE64.encode([3u8; 32])
                        }
                    }
                }
            }
        });
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&serde_json::to_vec(&body).unwrap()).unwrap();
        let compressed = gz.finish().unwrap();

        let resp = serde_json::json!({
            "version": 1,
            "type": "res",
            "status": "ok",
            "payload": {
                "body_encoding": "gzip",
                "body": BASE64.encode(&compressed)
            }
        });
        let update = parse_hatch_metadata_bytes(&serde_json::to_vec(&resp).unwrap()).unwrap();
        assert_eq!(update.name.as_deref(), Some("alpha"));
        assert!(update.secure_image.is_some());
    }
}

//! Desktop notifications when the app is hidden, unfocused, or on another chat.
//!
//! Delivery uses the platform notification service. Each notification runs on
//! its own thread because delivery and click handling can block. A click hands
//! back the chat and the message it announced.

use crate::settings::NotificationSound;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use fastframe_dock::Badge;
#[cfg(target_os = "windows")]
pub use win_taskbar::Taskbar;

/// The localized accessible text for the Windows unread overlay.
#[cfg(any(target_os = "windows", test))]
pub fn badge_description(count: u32, locale: crate::i18n::Locale) -> String {
    crate::i18n::ngettext(locale, "{} unread message", "{} unread messages", count)
        .replace("{}", &count.to_string())
}

/// Chat and message a clicked notification opens. The message id travels with
/// the click, so the reader lands on what was announced instead of on the end
/// of the chat. An incoming call has no message: its click only brings the
/// window up, where the call is waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationTarget {
    pub account: crate::model::AccountId,
    pub chat: String,
    pub message: Option<String>,
}

/// The key a call's notification waits under, apart from the chat's message
/// notifications: answering a call takes back its own notification and leaves
/// a message that arrived meanwhile on the desktop.
fn call_key(chat: &str) -> String {
    format!("call:{chat}")
}

/// Notifications that may still wait for a click. Each one waiting holds a
/// thread, a runtime, and a D-Bus connection, about five file descriptors,
/// and the desktop may never say it closed: KDE Plasma files notifications
/// that arrive during Do Not Disturb (on by default while sharing the screen)
/// straight into its history without a signal. Without a limit they piled up
/// until the process ran out of descriptors and aborted.
const WAITING_LIMIT: usize = 32;

/// How long a chat stays quiet after a notification when its notifications
/// are limited. Opening the chat ends the wait early.
const THROTTLE_WINDOW: Duration = Duration::from_secs(10 * 60);

type Throttle = Arc<Mutex<std::collections::HashMap<(String, String), Instant>>>;

type PendingByAccountChat =
    std::collections::HashMap<(String, String), Vec<(u64, tokio::sync::oneshot::Sender<Stop>)>>;

/// How a notification stops waiting for a click.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    /// The chat was read: take the notification off the desktop.
    Close,
    /// Newer notifications took its place: leave it on the desktop, but stop
    /// waiting, so a click on it no longer opens the chat.
    Release,
}

/// What a notification still to be shown was told meanwhile: `None` when its
/// chat was read (don't show it), else whether it may wait for a click. A
/// notification released in a burst before it appeared is still shown.
fn before_showing(cancelled: &mut tokio::sync::oneshot::Receiver<Stop>) -> Option<bool> {
    match cancelled.try_recv() {
        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Some(true),
        Ok(Stop::Release) => Some(false),
        Ok(Stop::Close) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => None,
    }
}

/// Cancellation is registered before delivery starts, so reading a chat while
/// its notification is still being delivered cannot leave a stale notification.
#[derive(Default)]
pub struct Notifications {
    pending: PendingByAccountChat,
    /// Order of registration, so the oldest waiting notification is released first.
    registered: u64,
    /// When each limited chat last showed a notification. Shared so a failed
    /// delivery, which happens on the notification's own thread, can undo it.
    throttle: Throttle,
    /// What unit tests would have shown, recorded instead of shown on the
    /// desktop. Always empty outside tests.
    pub shown: Vec<Shown>,
}

/// A notification a unit test asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub title: String,
    pub body: String,
    pub picture: Option<PathBuf>,
    pub sound: NotificationSound,
}

impl Notifications {
    fn register(
        &mut self,
        account: &crate::model::AccountId,
        chat: &str,
    ) -> tokio::sync::oneshot::Receiver<Stop> {
        self.pending.retain(|_, entries| {
            entries.retain(|(_, entry)| !entry.is_closed());
            !entries.is_empty()
        });
        while self.pending.values().map(Vec::len).sum::<usize>() >= WAITING_LIMIT {
            self.release_oldest();
        }
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        self.registered += 1;
        self.pending
            .entry((account.as_str().to_owned(), chat.to_owned()))
            .or_default()
            .push((self.registered, cancel));
        cancelled
    }

    fn release_oldest(&mut self) {
        let oldest = self
            .pending
            .iter()
            .flat_map(|(key, entries)| entries.iter().map(move |(order, _)| (*order, key)))
            .min()
            .map(|(order, key)| (order, key.clone()));
        let Some((order, key)) = oldest else {
            return;
        };
        if let Some(entries) = self.pending.get_mut(&key) {
            if let Some(index) = entries.iter().position(|(entry, _)| *entry == order) {
                let (_, cancel) = entries.remove(index);
                let _ = cancel.send(Stop::Release);
            }
            if entries.is_empty() {
                self.pending.remove(&key);
            }
        }
    }

    pub fn clear(&mut self, account: &crate::model::AccountId, chat: &str) {
        if let Some(entries) = self
            .pending
            .remove(&(account.as_str().to_owned(), chat.to_owned()))
        {
            for (_, cancel) in entries {
                let _ = cancel.send(Stop::Close);
            }
        }
    }

    /// Takes back a call's notification, and only that one.
    pub fn clear_call(&mut self, account: &crate::model::AccountId, chat: &str) {
        self.clear(account, &call_key(chat));
    }

    /// Whether a notification for this chat may be shown at `now`. A chat
    /// whose notifications are `limited` is allowed once, then refused for
    /// `THROTTLE_WINDOW` counted from the notification that was shown;
    /// refused messages do not extend the wait. The wait starts here, so a
    /// burst of messages shows one notification; [`Self::show`] ends it again
    /// if the desktop then fails to show that notification.
    pub fn allow(
        &self,
        account: &crate::model::AccountId,
        chat: &str,
        now: Instant,
        limited: bool,
    ) -> bool {
        if !limited {
            return true;
        }
        let key = (account.as_str().to_owned(), chat.to_owned());
        let mut throttle = self.throttle.lock().unwrap_or_else(|p| p.into_inner());
        if throttle
            .get(&key)
            .is_some_and(|last| now.saturating_duration_since(*last) < THROTTLE_WINDOW)
        {
            return false;
        }
        throttle.insert(key, now);
        true
    }

    /// Lets the chat's next message notify at once, because the chat was looked at.
    pub fn reset_throttle(&self, account: &crate::model::AccountId, chat: &str) {
        self.throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&(account.as_str().to_owned(), chat.to_owned()));
    }

    /// Ends the wait the chat has now, unless a newer one has replaced it by
    /// the time the returned function runs.
    fn undo_throttle(
        &self,
        account: &crate::model::AccountId,
        chat: &str,
    ) -> Box<dyn FnOnce() + Send> {
        let key = (account.as_str().to_owned(), chat.to_owned());
        let throttle = Arc::clone(&self.throttle);
        let started = throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .copied();
        Box::new(move || {
            let mut throttle = throttle.lock().unwrap_or_else(|p| p.into_inner());
            if started.is_some() && throttle.get(&key).copied() == started {
                throttle.remove(&key);
            }
        })
    }

    pub fn clear_account(&mut self, account: &crate::model::AccountId) {
        let account = account.as_str();
        self.throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(id, _), _| id != account);
        let keys: Vec<_> = self
            .pending
            .keys()
            .filter(|(id, _)| id == account)
            .cloned()
            .collect();
        for key in keys {
            if let Some(entries) = self.pending.remove(&key) {
                for (_, cancel) in entries {
                    let _ = cancel.send(Stop::Close);
                }
            }
        }
    }

    pub fn clear_all(&mut self) {
        self.pending.clear();
    }

    /// Shows a notification; platform delivery runs outside the interface thread.
    #[expect(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        title: String,
        body: String,
        picture: Option<PathBuf>,
        sound: NotificationSound,
        target: NotificationTarget,
        opened: Arc<Mutex<Vec<NotificationTarget>>>,
        wake: impl Fn() + Send + 'static,
        limited: bool,
    ) {
        let key = match target.message {
            Some(_) => target.chat.clone(),
            None => call_key(&target.chat),
        };
        let cancelled = self.register(&target.account, &key);
        // A limited chat's wait ends again if the desktop does not show this.
        let failed: Box<dyn FnOnce() + Send> = if limited {
            self.undo_throttle(&target.account, &target.chat)
        } else {
            Box::new(|| {})
        };
        if cfg!(test) {
            self.shown.push(Shown {
                title,
                body,
                picture,
                sound,
            });
            return;
        }
        let undo = Arc::new(Mutex::new(Some(failed)));
        let undo_spawn = Arc::clone(&undo);
        let spawned = std::thread::Builder::new()
            .name("notification".into())
            .spawn(move || {
                let failed = move || {
                    if let Some(undo) = undo_spawn.lock().unwrap_or_else(|p| p.into_inner()).take()
                    {
                        undo();
                    }
                };
                if !played_by_notification(&sound) {
                    play_sound(sound.clone());
                }
                deliver(
                    &title,
                    &body,
                    picture.as_deref(),
                    &sound,
                    target,
                    opened,
                    wake,
                    cancelled,
                    failed,
                )
            });
        if let Err(error) = spawned {
            log::debug!("no thread for a notification: {error}");
            if let Some(undo) = undo.lock().unwrap_or_else(|p| p.into_inner()).take() {
                undo();
            }
        }
    }
}

/// Pidgin's message and alert sounds (GPL-2.0, see `assets/sounds/README.md`).
const RECEIVE: &[u8] = include_bytes!("../assets/sounds/receive.wav");
const ALERT: &[u8] = include_bytes!("../assets/sounds/alert.wav");

/// Whether the notification itself plays the sound, instead of WhatsappBro. On
/// macOS a sound the notification plays is silenced along with the banner by
/// Do Not Disturb, Focus, and the app's notification settings, so Pidgin's
/// sounds go with it when the application bundle carries them.
fn sound_file(sound: &NotificationSound) -> Option<&'static str> {
    match sound {
        NotificationSound::Receive => Some("whatsappbro-receive.wav"),
        NotificationSound::Alert => Some("whatsappbro-alert.wav"),
        _ => None,
    }
}

fn played_by_notification(sound: &NotificationSound) -> bool {
    sound_file(sound).is_some_and(fastframe_notifications::bundled_sound_exists)
}

fn native_sound(sound: &NotificationSound) -> fastframe_notifications::Sound {
    use fastframe_notifications::Sound;
    if *sound == NotificationSound::System {
        Sound::Default
    } else if let Some(name) =
        sound_file(sound).filter(|name| fastframe_notifications::bundled_sound_exists(name))
    {
        Sound::Named(name.into())
    } else {
        Sound::Silent
    }
}

/// Plays a notification sound on its own thread, for notifications and
/// their preview in Settings. System sounds and silence play nothing here.
pub fn play_sound(sound: NotificationSound) {
    let source: Box<dyn Fn() -> std::io::Result<Box<dyn ReadSeek>> + Send> = match sound {
        NotificationSound::Receive => Box::new(|| Ok(Box::new(std::io::Cursor::new(RECEIVE)))),
        NotificationSound::Alert => Box::new(|| Ok(Box::new(std::io::Cursor::new(ALERT)))),
        NotificationSound::Custom(path) => Box::new(move || {
            Ok(Box::new(std::io::BufReader::new(std::fs::File::open(
                &path,
            )?)))
        }),
        NotificationSound::System | NotificationSound::None => return,
    };
    let spawned = std::thread::Builder::new()
        .name("notification-sound".into())
        .spawn(move || {
            let played = (|| -> Result<(), String> {
                let reader = source().map_err(|error| error.to_string())?;
                let decoder = rodio::Decoder::new(reader).map_err(|error| error.to_string())?;
                let device = crate::audio::open_output(None)?;
                let player = rodio::Player::connect_new(device.mixer());
                player.append(decoder);
                // Not `sleep_until_end`: a stream that keeps failing plays nothing, so the
                // sound would never end and the stream would stay open (#507).
                while !player.empty() {
                    if device.failed() {
                        return Err("the sound output failed".to_owned());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Ok(())
            })();
            if let Err(error) = played {
                log::debug!("notification sound not played: {error}");
            }
        });
    if let Err(error) = spawned {
        log::debug!("no thread for a notification sound: {error}");
    }
}

trait ReadSeek: std::io::Read + std::io::Seek + Send + Sync {}
impl<T: std::io::Read + std::io::Seek + Send + Sync> ReadSeek for T {}

/// The title and body of a notification while the app lock is on, or with
/// notification content turned off, which name neither the chat nor the
/// sender and carry none of the message. The body has a context of its own:
/// without one, catalogs gave it the composer placeholder's translation
/// ("Type a message").
pub fn locked_lines(locale: crate::i18n::Locale) -> (String, String) {
    (
        "WhatsappBro".to_owned(),
        // Translators: the body of a notification that hides who wrote and
        // what: a message has arrived.
        crate::i18n::pgettext(locale, "notification", "New message").into_owned(),
    )
}

/// Builds the notification title and body, including the group sender.
pub fn lines(
    chat_name: &str,
    is_group: bool,
    sender: &str,
    summary: &str,
    account: Option<&str>,
) -> (String, String) {
    let body = if is_group {
        format!("{sender}: {summary}")
    } else {
        summary.to_owned()
    };
    let title = match account {
        Some(account) => format!("{chat_name} · {account}"),
        None => chat_name.to_owned(),
    };
    (title, body)
}

/// The bundle identifier packaging/macos gives the app.
const MACOS_BUNDLE_ID: &str = "me.paolino.fastsapp";

/// The identity notifications are sent under. macOS refuses a client whose
/// identity is not the running bundle's before it asks for permission, so a
/// mismatch leaves the app out of Notification Center: no banners, no sound,
/// and no Dock badge. Elsewhere it is the app id the desktop entry and the
/// Windows shortcuts use.
fn notification_app_id() -> &'static str {
    if cfg!(target_os = "macos") {
        MACOS_BUNDLE_ID
    } else {
        "me.paolino.whatsappbro"
    }
}

fn notification_client() -> Option<&'static fastframe_notifications::Client> {
    use fastframe_notifications::{App, Client};
    static CLIENT: std::sync::OnceLock<Result<Client, fastframe_notifications::Error>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::new(
                App::new(notification_app_id(), "WhatsappBro")
                    .desktop_entry("whatsappbro")
                    .icon("whatsappbro")
                    // WhatsappBro's green behind the logo on Windows toasts.
                    .logo(
                        include_bytes!("../packaging/macos/icon-1024.png"),
                        [0x21, 0xc0, 0x63],
                    ),
            )
        })
        .as_ref()
        .ok()
}

/// Announces an available WhatsappBro update through the OS notification center.
pub fn show_update(
    title: String,
    body: String,
    sound: NotificationSound,
    clicked: Arc<AtomicBool>,
    wake: impl Fn() + Send + 'static,
) {
    if cfg!(test) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("update-notification".into())
        .spawn(move || {
            use fastframe_notifications::{Event, Notification};
            let Some(client) = notification_client() else {
                return;
            };
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                if client.request_permission().await.is_err() {
                    return;
                }
                let notification = Notification::new(&title)
                    .body(&body)
                    .sound(native_sound(&sound))
                    .action("default", "Open");
                let (events, mut responses) = tokio::sync::mpsc::unbounded_channel();
                let Ok(_handle) = client.show_with(notification, move |event| {
                    let _ = events.send(event);
                }) else {
                    return;
                };
                while let Some(event) = responses.recv().await {
                    match event {
                        Event::Activated => {
                            clicked.store(true, Ordering::Release);
                            wake();
                            return;
                        }
                        Event::Shown | Event::Failed(_) => return,
                        _ => {}
                    }
                }
            });
        });
}

/// Fastframe owns the platform adapters and one bounded native worker. This
/// thread only keeps WhatsappBro's account-scoped cancellation and click routing.
#[expect(clippy::too_many_arguments)]
fn deliver(
    title: &str,
    body: &str,
    picture: Option<&std::path::Path>,
    sound: &NotificationSound,
    target: NotificationTarget,
    opened: Arc<Mutex<Vec<NotificationTarget>>>,
    wake: impl Fn() + Send + 'static,
    mut cancelled: tokio::sync::oneshot::Receiver<Stop>,
    failed: impl FnOnce(),
) {
    use fastframe_notifications::{Event, Notification};
    let Some(may_wait) = before_showing(&mut cancelled) else {
        return;
    };
    let Some(client) = notification_client() else {
        failed();
        return;
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            failed();
            return;
        }
    };
    runtime.block_on(async {
        // Retain the existing permission request on first notification. The
        // framework rechecks OS settings without caching a permission denial.
        if let Err(error) = client.request_permission().await {
            log::debug!("native notification permission unavailable: {error}");
            failed();
            return;
        }
        // Reading the chat during a permission prompt must suppress delivery.
        let may_wait = if may_wait {
            let Some(wait) = before_showing(&mut cancelled) else { return; };
            wait
        } else { false };
        let mut notification = Notification::new(title).body(body).category("im.received").sound(native_sound(sound)).action("default", "Open");
        if let Some(picture) = picture { notification = notification.image(picture); }
        let (events, mut responses) = tokio::sync::mpsc::unbounded_channel();
        let handle = match client.show_with(notification, move |event| { let _ = events.send(event); }) {
            Ok(handle) => handle,
            Err(error) => { log::debug!("native notification unavailable: {error}"); failed(); return; }
        };
        loop {
            tokio::select! {
                biased;
                stop = &mut cancelled, if may_wait => {
                    if stop != Ok(Stop::Release) { handle.close(); }
                    return;
                }
                response = responses.recv() => match response {
                    Some(Event::Shown) if may_wait => {},
                    Some(Event::Shown) => return,
                    Some(Event::Activated) => {
                        opened.lock().unwrap_or_else(|p| p.into_inner()).push(target);
                        wake();
                        return;
                    }
                    Some(Event::Failed(error)) => { log::debug!("native notification unavailable: {error}"); failed(); return; }
                    _ => return,
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    /// Notifications on macOS need the bundle's own identifier, or the
    /// system never asks for permission.
    #[test]
    fn the_macos_notification_identity_is_the_bundle_identifier() {
        let plist = include_str!("../packaging/macos/Info.plist");
        let key = "<key>CFBundleIdentifier</key>";
        let after = &plist[plist.find(key).expect("Info.plist names the bundle") + key.len()..];
        let value = after
            .trim_start()
            .strip_prefix("<string>")
            .and_then(|rest| rest.split_once("</string>"))
            .map(|(value, _)| value);
        assert_eq!(value, Some(super::MACOS_BUNDLE_ID));
        #[cfg(target_os = "macos")]
        assert_eq!(super::notification_app_id(), super::MACOS_BUNDLE_ID);
    }

    #[test]
    fn badge_description_agrees_with_the_count() {
        use crate::i18n::Locale;
        assert_eq!(
            super::badge_description(1, Locale::English),
            "1 unread message"
        );
        assert_eq!(
            super::badge_description(3, Locale::English),
            "3 unread messages"
        );
    }

    #[test]
    fn windows_badge_overlay_renders_smooth_transparent_pill() {
        assert!(
            super::win_taskbar::render_overlay_rgba(0, 24)
                .iter()
                .all(|&channel| channel == 0)
        );
        for (count, side) in [(1, 16), (42, 24), (120, 32)] {
            let rgba = super::win_taskbar::render_overlay_rgba(count, side);
            assert_eq!(rgba.len(), side * side * 4);
            // Corners remain transparent outside the rounded pill.
            assert_eq!(rgba[3], 0);
            // Badge contains smooth anti-aliased semi-transparent pixels, not only 0/255 edges.
            let has_aa = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 0 && p[3] < 255);
            assert!(has_aa, "count={count} side={side} should be anti-aliased");
            // Pill interior includes crisp white glyph strokes.
            let has_white = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[0] > 235 && p[1] > 235 && p[2] > 235 && p[3] > 235);
            assert!(
                has_white,
                "count={count} side={side} should draw white text"
            );
        }
    }

    use super::*;
    use crate::model::AccountId;

    fn account(id: &str) -> AccountId {
        AccountId(id.into())
    }
    #[test]
    fn native_sound_preserves_system_sound_and_silence() {
        assert_eq!(
            native_sound(&NotificationSound::System),
            fastframe_notifications::Sound::Default
        );
        assert_eq!(
            native_sound(&NotificationSound::None),
            fastframe_notifications::Sound::Silent
        );
    }

    #[test]
    fn the_bundle_script_ships_every_built_in_sound() {
        let script = include_str!("../packaging/macos/bundle.sh");
        for sound in [NotificationSound::Receive, NotificationSound::Alert] {
            assert!(script.contains(sound_file(&sound).expect("bundled sound")));
        }
        assert_eq!(
            sound_file(&NotificationSound::Custom("/a.wav".into())),
            None
        );
    }

    #[test]
    fn the_windows_shortcut_uses_the_notification_identity() {
        let installer = include_str!("../packaging/windows/whatsappbro.iss");
        let shortcuts: Vec<_> = installer
            .lines()
            .filter(|line| {
                line.starts_with("Name: \"{autoprograms}")
                    || line.starts_with("Name: \"{autodesktop}")
            })
            .collect();
        assert_eq!(shortcuts.len(), 2);
        for shortcut in shortcuts {
            assert!(shortcut.contains("AppUserModelID: \"me.paolino.whatsappbro\""));
        }
    }

    /// Answering a call takes back its own notification and leaves a
    /// message that arrived while it rang on the desktop.
    #[test]
    fn answering_a_call_leaves_its_chats_message_notifications_alone() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut message = notifications.register(&one, "a");
        let mut call = notifications.register(&one, &call_key("a"));
        notifications.clear_call(&one, "a");
        assert_eq!(call.try_recv(), Ok(Stop::Close));
        assert_eq!(
            message.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
    }

    #[test]
    fn reading_cancels_delivered_and_pending_notifications_for_only_that_chat() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut first = notifications.register(&one, "a");
        let mut second = notifications.register(&one, "a");
        let mut other = notifications.register(&one, "b");
        notifications.clear(&one, "a");
        assert_eq!(first.try_recv(), Ok(Stop::Close));
        assert_eq!(second.try_recv(), Ok(Stop::Close));
        assert_eq!(
            other.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        let mut next = notifications.register(&one, "a");
        assert_eq!(
            next.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        notifications.clear_all();
        assert!(other.try_recv().is_err());
        assert_eq!(
            next.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        );
    }

    #[test]
    fn a_limited_chat_notifies_once_then_waits_ten_minutes() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, true));
        assert!(!notifications.allow(&one, "a", start + Duration::from_secs(1), true));
        // Refused messages do not push the end of the wait back.
        assert!(!notifications.allow(&one, "a", start + Duration::from_secs(599), true));
        assert!(notifications.allow(&one, "a", start + THROTTLE_WINDOW, true));
        assert!(!notifications.allow(&one, "a", start + THROTTLE_WINDOW, true));
    }

    #[test]
    fn a_notification_that_was_not_shown_does_not_start_the_wait() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, true));
        let undo = notifications.undo_throttle(&one, "a");
        undo();
        assert!(notifications.allow(&one, "a", start, true));

        // A wait that has since been replaced is left alone.
        let undo = notifications.undo_throttle(&one, "a");
        notifications.reset_throttle(&one, "a");
        let later = start + THROTTLE_WINDOW;
        assert!(notifications.allow(&one, "a", later, true));
        undo();
        assert!(!notifications.allow(&one, "a", later, true));
    }

    #[test]
    fn unlimited_chats_always_notify_and_leave_no_state() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, false));
        assert!(notifications.allow(&one, "a", start, false));
        assert!(notifications.throttle.lock().unwrap().is_empty());
    }

    #[test]
    fn opening_a_chat_lets_its_next_message_notify() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, true));
        assert!(notifications.allow(&one, "b", start, true));
        notifications.reset_throttle(&one, "a");
        assert!(notifications.allow(&one, "a", start, true));
        assert!(!notifications.allow(&one, "b", start, true));
    }

    #[test]
    fn the_wait_is_kept_per_account_and_chat() {
        let mut notifications = Notifications::default();
        let start = Instant::now();
        assert!(notifications.allow(&account("1"), "a", start, true));
        assert!(notifications.allow(&account("2"), "a", start, true));
        assert!(notifications.allow(&account("1"), "b", start, true));
        assert!(!notifications.allow(&account("1"), "a", start, true));
        notifications.clear_account(&account("1"));
        assert!(notifications.allow(&account("1"), "a", start, true));
        assert!(!notifications.allow(&account("2"), "a", start, true));
        // Locking the app closes notifications but keeps the waits.
        notifications.clear_all();
        assert!(!notifications.allow(&account("2"), "a", start, true));
    }

    #[test]
    fn expired_notifications_do_not_accumulate() {
        let mut notifications = Notifications::default();
        drop(notifications.register(&account("1"), "a"));
        let _next = notifications.register(&account("1"), "b");
        assert!(
            !notifications
                .pending
                .contains_key(&("1".into(), "a".into()))
        );
    }

    #[test]
    fn the_oldest_waiting_notification_is_released_without_closing_it() {
        use tokio::sync::oneshot::error::TryRecvError;
        let mut notifications = Notifications::default();
        let mut waiting: Vec<_> = (0..WAITING_LIMIT)
            .map(|index| notifications.register(&account("1"), &format!("chat {}", index % 3)))
            .collect();
        let mut newest = notifications.register(&account("1"), "chat 0");
        assert_eq!(waiting[0].try_recv(), Ok(Stop::Release));
        for later in &mut waiting[1..] {
            assert_eq!(later.try_recv(), Err(TryRecvError::Empty));
        }
        assert_eq!(newest.try_recv(), Err(TryRecvError::Empty));
        let count: usize = notifications.pending.values().map(Vec::len).sum();
        assert_eq!(count, WAITING_LIMIT);

        // Reading a chat still closes what is left of it.
        notifications.clear(&account("1"), "chat 0");
        assert_eq!(newest.try_recv(), Ok(Stop::Close));
        assert_eq!(waiting[3].try_recv(), Ok(Stop::Close));
        assert_eq!(waiting[1].try_recv(), Err(TryRecvError::Empty));
    }

    /// A burst past the limit releases notifications that have not appeared
    /// yet: they are still shown, only not waited on. A read chat's are not.
    #[test]
    fn a_notification_released_before_it_appears_is_still_shown() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut first = notifications.register(&one, "a");
        let mut read = notifications.register(&one, "b");
        let _waiting: Vec<_> = (0..WAITING_LIMIT - 1)
            .map(|index| notifications.register(&one, &format!("chat {index}")))
            .collect();
        notifications.clear(&one, "b");
        assert_eq!(before_showing(&mut first), Some(false));
        assert_eq!(before_showing(&mut read), None);
        let mut fresh = notifications.register(&one, "c");
        assert_eq!(before_showing(&mut fresh), Some(true));
    }

    #[test]
    fn finished_notifications_do_not_count_against_the_limit() {
        let mut notifications = Notifications::default();
        for index in 0..WAITING_LIMIT * 2 {
            drop(notifications.register(&account("1"), &format!("chat {index}")));
        }
        let mut waiting: Vec<_> = (0..WAITING_LIMIT)
            .map(|index| notifications.register(&account("1"), &format!("chat {index}")))
            .collect();
        for receiver in &mut waiting {
            assert_eq!(
                receiver.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            );
        }
    }

    /// Shows a test notification with an optional cached picture:
    /// `cargo test --all-features shows_one -- --ignored --nocapture`.
    #[test]
    #[ignore = "shows a real notification"]
    fn shows_one_on_this_desktop() {
        let picture = std::fs::read_dir(crate::paths::AppDirs::discover().avatar_cache_dir())
            .ok()
            .and_then(|entries| entries.flatten().map(|entry| entry.path()).next());
        let mut notifications = Notifications::default();
        notifications.show(
            "Ada Lovelace".into(),
            "A test from WhatsappBro, with a picture".into(),
            picture,
            NotificationSound::System,
            NotificationTarget {
                account: crate::model::AccountId::first(),
                chat: "test".into(),
                message: Some("test-message".into()),
            },
            Default::default(),
            || {},
            false,
        );
        std::thread::sleep(std::time::Duration::from_secs(2));
    }

    #[test]
    fn reading_one_account_leaves_the_same_chat_on_another() {
        let mut notifications = Notifications::default();
        let first = account("1");
        let second = account("2");
        let mut theirs = notifications.register(&second, "shared");
        notifications.clear(&first, "shared");
        assert_eq!(
            theirs.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        notifications.clear(&second, "shared");
        assert_eq!(theirs.try_recv(), Ok(Stop::Close));
    }

    #[test]
    fn a_hidden_notification_says_new_message_in_every_language() {
        use crate::i18n::Locale;
        for (locale, body) in [
            (Locale::English, "New message"),
            (Locale::PortugueseBrazil, "Nova mensagem"),
            (Locale::German, "Neue Nachricht"),
            (Locale::Spanish, "Mensaje nuevo"),
            (Locale::Italian, "Nuovo messaggio"),
            (Locale::French, "Nouveau message"),
            (Locale::Russian, "Новое сообщение"),
            (Locale::ChineseSimplified, "新消息"),
            (Locale::ChineseTraditional, "新訊息"),
            (Locale::Turkish, "Yeni mesaj"),
            (Locale::Indonesian, "Pesan baru"),
        ] {
            assert_eq!(locked_lines(locale).1, body, "{locale:?}");
        }
    }

    #[test]
    fn a_group_names_the_sender_and_a_chat_does_not() {
        assert_eq!(
            lines("Rust Berlin", true, "Mira", "Save me a seat", None),
            ("Rust Berlin".to_owned(), "Mira: Save me a seat".to_owned())
        );
        assert_eq!(
            lines("Ada Lovelace", false, "Ada Lovelace", "Photo", Some("Work")).0,
            "Ada Lovelace · Work"
        );
        assert_eq!(
            lines("Ada Lovelace", false, "Ada Lovelace", "Photo", None),
            ("Ada Lovelace".to_owned(), "Photo".to_owned())
        );
    }
}

#[cfg(any(target_os = "windows", test))]
mod win_taskbar {
    fn glyph_svg(ch: char) -> &'static str {
        match ch {
            '0' => {
                r##"<rect x="1.8" y="1.4" width="6.4" height="11.2" rx="3.2" fill="none" stroke="#ffffff" stroke-width="2.2"/>"##
            }
            '1' => {
                r##"<path d="M 2.6 3.8 L 5.4 1.4 L 5.4 12.6 M 2.4 12.6 L 8.2 12.6" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '2' => {
                r##"<path d="M 1.9 4.2 C 1.9 1.5, 8.1 1.5, 8.1 4.4 C 8.1 7.0, 4.0 9.0, 1.8 12.6 L 8.2 12.6" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '3' => {
                r##"<path d="M 2.1 3.1 C 2.7 1.3, 7.9 1.4, 7.9 4.0 C 7.9 6.1, 5.8 6.8, 4.1 6.8 M 4.1 6.8 C 6.3 6.8, 8.1 7.8, 8.1 10.1 C 8.1 12.6, 2.3 13.0, 1.9 10.8" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '4' => {
                r##"<path d="M 6.9 12.6 L 6.9 1.4 L 1.6 9.0 L 8.6 9.0" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '5' => {
                r##"<path d="M 7.8 1.4 L 2.4 1.4 L 2.1 6.3 C 3.5 5.4, 8.1 5.6, 8.1 9.2 C 8.1 12.5, 2.7 12.9, 1.8 11.0" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '6' => {
                r##"<path d="M 7.5 2.7 C 6.2 1.1, 2.0 1.4, 2.0 7.0 C 2.0 12.5, 8.0 12.7, 8.0 9.3 C 8.0 6.2, 2.1 6.2, 2.0 8.5" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '7' => {
                r##"<path d="M 1.8 1.4 L 8.2 1.4 L 3.8 12.6" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '8' => {
                r##"<path d="M 5.0 6.7 C 2.3 6.7, 2.2 1.4, 5.0 1.4 C 7.8 1.4, 7.7 6.7, 5.0 6.7 C 1.8 6.7, 1.8 12.6, 5.0 12.6 C 8.2 12.6, 8.2 6.7, 5.0 6.7 Z" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '9' => {
                r##"<path d="M 2.5 11.3 C 3.7 12.9, 8.0 12.5, 8.0 7.0 C 8.0 1.4, 2.0 1.4, 2.0 4.6 C 2.0 7.8, 7.8 7.8, 8.0 5.4" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            '+' => {
                r##"<path d="M 1.4 7.0 L 7.6 7.0 M 4.5 3.9 L 4.5 10.1" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"##
            }
            _ => "",
        }
    }

    pub(super) fn render_overlay_rgba(count: u32, size: usize) -> Vec<u8> {
        let side = size.max(1);
        let mut rgba = vec![0u8; side * side * 4];
        let label = match count {
            0 => return rgba,
            1..=99 => count.to_string(),
            _ => "99+".to_owned(),
        };

        let chars: Vec<char> = label.chars().collect();
        let (outer, inner, sx, sy, advance, start_x, ty) = match chars.len() {
            1 => (
                r##"<rect x="1.5" y="1.5" width="29" height="29" rx="14.5" fill="#181b1f"/>"##,
                r##"<rect x="3" y="3" width="26" height="26" rx="13" fill="#dc3545"/>"##,
                1.08_f32,
                1.08_f32,
                0.0_f32,
                10.6_f32,
                8.45_f32,
            ),
            2 => (
                r##"<rect x="0.5" y="3" width="31" height="26" rx="13" fill="#181b1f"/>"##,
                r##"<rect x="2" y="4.5" width="28" height="23" rx="11.5" fill="#dc3545"/>"##,
                0.92_f32,
                0.95_f32,
                9.4_f32,
                6.7_f32,
                9.35_f32,
            ),
            _ => (
                r##"<rect x="0.25" y="4.5" width="31.5" height="23" rx="11.5" fill="#181b1f"/>"##,
                r##"<rect x="1.5" y="5.75" width="29" height="20.5" rx="10.25" fill="#dc3545"/>"##,
                0.72_f32,
                0.86_f32,
                7.5_f32,
                4.9_f32,
                9.98_f32,
            ),
        };

        let mut glyphs = String::new();
        for (i, ch) in chars.iter().enumerate() {
            let x = start_x + i as f32 * advance;
            glyphs.push_str(&format!(
                r#"<g transform="translate({x:.2},{ty:.2}) scale({sx:.2},{sy:.2})">{}</g>"#,
                glyph_svg(*ch)
            ));
        }

        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">{outer}{inner}{glyphs}</svg>"#
        );
        let Ok(tree) = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()) else {
            return rgba;
        };
        let Some(mut pixmap) = resvg::tiny_skia::Pixmap::new(side as u32, side as u32) else {
            return rgba;
        };
        let scale = side as f32 / 32.0;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        for (dst, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(pixmap.pixels()) {
            let color = pixel.demultiply();
            *dst = [color.red(), color.green(), color.blue(), color.alpha()];
        }
        rgba
    }

    #[cfg(target_os = "windows")]
    mod imp {
        use super::render_overlay_rgba;
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RPC_E_CHANGED_MODE, WPARAM};
        use windows::Win32::Graphics::Gdi::InvalidateRect;
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        };
        use windows::Win32::UI::HiDpi::GetDpiForWindow;
        use windows::Win32::UI::Shell::{
            DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateIcon, DestroyIcon, HICON, RegisterWindowMessageW, WM_NCDESTROY,
        };
        use windows::core::PCWSTR;

        const MAX_RETRY_ATTEMPTS: u8 = 5;
        const INITIAL_RETRY_DELAY: Duration = Duration::from_millis(500);
        const SUBCLASS_ID: usize = 0x5742_5442;

        #[derive(Default)]
        struct RetryState {
            applied: Option<(u32, usize)>,
            failed_for: Option<(u32, usize)>,
            attempts: u8,
            next_at: Option<Instant>,
        }

        impl RetryState {
            fn due(&self, count: u32, side: usize, now: Instant) -> bool {
                if self.applied == Some((count, side)) {
                    return false;
                }
                if self.failed_for == Some((count, side)) {
                    return self.next_at.is_some_and(|at| now >= at);
                }
                true
            }

            fn mark_ok(&mut self, count: u32, side: usize) {
                self.applied = Some((count, side));
                self.failed_for = None;
                self.attempts = 0;
                self.next_at = None;
            }

            fn mark_err(&mut self, count: u32, side: usize, now: Instant) -> Option<Instant> {
                let attempts = if self.failed_for == Some((count, side)) {
                    self.attempts.saturating_add(1)
                } else {
                    1
                };
                let next_at = (attempts < MAX_RETRY_ATTEMPTS)
                    .then(|| now + INITIAL_RETRY_DELAY * 2u32.pow(u32::from(attempts - 1)));
                self.failed_for = Some((count, side));
                self.attempts = attempts;
                self.next_at = next_at;
                next_at
            }
        }

        struct ComSession(bool);

        impl ComSession {
            fn enter() -> windows::core::Result<Self> {
                // SAFETY: called on the window thread for ITaskbarList3 calls.
                let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                if hr.is_err() && hr != RPC_E_CHANGED_MODE {
                    return Err(hr.into());
                }
                Ok(Self(hr.is_ok()))
            }
        }

        impl Drop for ComSession {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: balances the matching CoInitializeEx call above.
                    unsafe { CoUninitialize() };
                }
            }
        }

        /// Windows taskbar badge overlay with DPI-scaled vector rendering.
        #[derive(Default)]
        pub struct Taskbar {
            list: Option<ITaskbarList3>,
            com: Option<ComSession>,
            retry: RetryState,
            hook_tried: bool,
        }

        impl Taskbar {
            /// Applies or clears the unread badge overlay on the window's taskbar button.
            pub fn show(
                &mut self,
                window: &impl HasWindowHandle,
                count: u32,
                description: &str,
            ) -> Option<Instant> {
                let handle = window.window_handle().ok()?;
                let RawWindowHandle::Win32(raw) = handle.as_raw() else {
                    return None;
                };
                let hwnd_val = raw.hwnd.get();
                let hwnd = HWND(hwnd_val as *mut std::ffi::c_void);
                if !std::mem::replace(&mut self.hook_tried, true) && !install_subclass(hwnd) {
                    log::debug!("could not watch for a recreated taskbar button");
                }
                if RECREATED_HWND.with(|cell| cell.replace(0) == hwnd_val) {
                    self.list = None;
                    self.retry = RetryState::default();
                }

                // SAFETY: `hwnd` is the live window handle for the current frame.
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let side = ((16 * dpi as usize + 48) / 96).clamp(16, 64);

                let now = Instant::now();
                if !self.retry.due(count, side, now) {
                    return None;
                }
                match self.apply(hwnd, count, side, description) {
                    Ok(()) => {
                        self.retry.mark_ok(count, side);
                        None
                    }
                    Err(error) => {
                        self.list = None;
                        let at = self.retry.mark_err(count, side, now);
                        if at.is_none() {
                            log::warn!("could not update the Windows taskbar badge: {error}");
                        }
                        at
                    }
                }
            }

            fn apply(
                &mut self,
                hwnd: HWND,
                count: u32,
                side: usize,
                description: &str,
            ) -> windows::core::Result<()> {
                let list = match &self.list {
                    Some(list) => list,
                    None => {
                        if self.com.is_none() {
                            self.com = Some(ComSession::enter()?);
                        }
                        // SAFETY: COM is initialized on this thread and TaskbarList is in-process.
                        let list: ITaskbarList3 =
                            unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)? };
                        // SAFETY: HrInit precedes all other ITaskbarList calls.
                        unsafe { list.HrInit()? };
                        self.list.insert(list)
                    }
                };

                if count == 0 {
                    // SAFETY: null HICON clears any existing overlay on `hwnd`.
                    return unsafe { list.SetOverlayIcon(hwnd, HICON::default(), PCWSTR::null()) };
                }

                let mut pixels = render_overlay_rgba(count, side);
                let and_stride = side.div_ceil(16) * 2;
                let mut and_mask = vec![0u8; and_stride * side];
                for y in 0..side {
                    for x in 0..side {
                        let idx = (y * side + x) * 4;
                        if pixels[idx + 3] == 0 {
                            and_mask[y * and_stride + x / 8] |= 1 << (7 - (x % 8));
                        }
                        pixels.swap(idx, idx + 2);
                    }
                }
                // SAFETY: `and_mask` is WORD-aligned per row and `pixels` holds `side * side` BGRA pixels.
                let icon = unsafe {
                    CreateIcon(
                        None,
                        side as i32,
                        side as i32,
                        1,
                        32,
                        and_mask.as_ptr(),
                        pixels.as_ptr(),
                    )?
                };
                let wide_desc: Vec<u16> = description
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                // SAFETY: `hwnd`, `icon`, and `wide_desc` remain valid throughout the call.
                let result = unsafe { list.SetOverlayIcon(hwnd, icon, PCWSTR(wide_desc.as_ptr())) };
                // SAFETY: Explorer copies the icon during SetOverlayIcon.
                let _ = unsafe { DestroyIcon(icon) };
                result
            }
        }

        thread_local! {
            static RECREATED_HWND: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
        }

        fn taskbar_created_msg() -> u32 {
            static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
            *MSG.get_or_init(|| {
                // SAFETY: static NUL-terminated UTF-16 string literal.
                unsafe { RegisterWindowMessageW(windows::core::w!("TaskbarButtonCreated")) }
            })
        }

        fn install_subclass(hwnd: HWND) -> bool {
            if taskbar_created_msg() == 0 {
                return false;
            }
            // SAFETY: called on the window thread; removed on WM_NCDESTROY.
            unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0).as_bool() }
        }

        unsafe extern "system" fn subclass_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            _id: usize,
            _data: usize,
        ) -> LRESULT {
            if msg == taskbar_created_msg() {
                RECREATED_HWND.with(|cell| cell.set(hwnd.0 as isize));
                // SAFETY: requests a repaint to reapply the overlay badge.
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            } else if msg == WM_NCDESTROY {
                // SAFETY: detaches the subclass before window destruction completes.
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
                }
            }
            // SAFETY: delegates all messages to the existing subclass chain.
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
    }

    #[cfg(target_os = "windows")]
    pub use imp::Taskbar;
}

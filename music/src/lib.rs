//! Embedded BitChord Music Player library for WhatsappBro.

pub mod artist_signature;
pub mod art;
pub mod audio;
pub mod backend;
pub mod bidi;
pub mod cache;
pub mod canvas;
pub mod dash;
pub mod destination;
pub mod downloads;
pub mod fullscreen;
pub mod hires;
pub mod hls;
pub mod images;
pub mod innertube;
pub mod jsc;
pub mod lastfm;
pub mod link;
pub mod listening;
pub mod local;
pub mod login;
pub mod lyrics;
pub mod model;
pub mod motion;
pub mod node;
pub mod notify;
pub mod opus;
pub mod preset;
pub mod providers;
pub mod proxy;
pub mod recommend;
pub mod shader;
pub mod sources;
pub mod sponsorblock;
pub mod stream;
pub mod stubs;
pub mod theme;
pub mod transfer;
pub mod translate;
pub mod turnstile;
pub mod ui;
pub mod vault;
pub mod video;
pub mod webmusic;
pub mod ytdlp;
pub mod ytm;
pub mod ytmapi;

pub use stubs::{appicon, autostart, deeplink, discord, discord_artwork, discord_link, jam, media, recognize, renderer, tray, update};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use crossbeam_channel::unbounded;
use eframe::Storage;

pub const DEFAULT_SIZE: [f32; 2] = [1200.0, 780.0];
pub const MIN_SIZE: [f32; 2] = [760.0, 480.0];
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn data_dir() -> PathBuf {
    DATA_DIR.get().cloned().unwrap_or_else(|| {
        directories::ProjectDirs::from("", "", "whatsappbro-music")
            .expect("no home directory")
            .data_dir()
            .to_path_buf()
    })
}

pub static RESTART: AtomicBool = AtomicBool::new(false);

pub fn wayland_session() -> bool { false }
pub fn wayland_window() -> bool { false }

pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn unix_secs() -> u64 {
    unix_ms() / 1000
}

pub(crate) fn set_screen_rect(ctx: &egui::Context, rect: egui::Rect) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("music-screen-rect"), rect));
}

pub(crate) fn screen_rect(ctx: &egui::Context) -> egui::Rect {
    ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("music-screen-rect")))
        .unwrap_or_else(|| ctx.content_rect())
}

/// Handle child-process WebView flows (`--music-login`, `--music-login-spotify`,
/// `--music-turnstile`) before initializing the main winit event loop.
pub fn maybe_run_login_child() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    let (Some(flag), Some(dir)) = (args.next(), args.next()) else {
        return None;
    };
    if flag == login::FLAG {
        proxy::init(Path::new(""));
        login::child_main(login::Site::Google, dir.into());
        return Some(0);
    }
    if flag == login::SPOTIFY_FLAG {
        proxy::init(Path::new(""));
        login::child_main(login::Site::Spotify, dir.into());
        return Some(0);
    }
    if flag == turnstile::FLAG {
        proxy::init(Path::new(""));
        turnstile::child_main(dir.into());
        return Some(0);
    }
    None
}

/// Merge Bitchord's bundled fonts and icons into WhatsappBro's FontDefinitions under
/// prefixed family names (`music-*`) so WhatsappBro's own typography is untouched.
pub fn install_fonts_into(defs: &mut egui::FontDefinitions) {
    theme::install_fonts_into(defs, "inter");
}

/// Persistent key-value store backed by `music-state.json` inside the music data folder.
pub struct MusicStorage {
    path: PathBuf,
    map: HashMap<String, String>,
    dirty: bool,
    last_flush: std::time::Instant,
}

impl MusicStorage {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("music-state.json");
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            map,
            dirty: false,
            last_flush: std::time::Instant::now(),
        }
    }

    pub fn flush(&mut self) {
        if !self.dirty {
            return;
        }
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.map) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
        self.dirty = false;
        self.last_flush = std::time::Instant::now();
    }
}

impl eframe::Storage for MusicStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.map.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        if self.map.get(key) != Some(&value) {
            self.map.insert(key.to_owned(), value);
            self.dirty = true;
        }
    }

    fn remove_string(&mut self, key: &str) {
        if self.map.remove(key).is_some() {
            self.dirty = true;
        }
    }

    fn flush(&mut self) {
        MusicStorage::flush(self);
    }
}

/// Summary of the currently loaded track for WhatsappBro's persistent mini-player bar.
pub struct NowPlayingBarInfo {
    pub title: String,
    pub artist: String,
    pub art_url: Option<String>,
    pub playing: bool,
    pub buffering: bool,
    pub liked: Option<bool>,
    pub progress: f32,
    pub elapsed_secs: f64,
    pub duration_secs: f64,
}

/// Hosted BitChord music player instance embedded inside WhatsappBro.
pub struct MusicHost {
    app: ui::App,
    storage: MusicStorage,
    wake_ctx: Arc<std::sync::Mutex<egui::Context>>,
}

impl MusicHost {
    pub fn new(
        ctx: &egui::Context,
        gl: Option<&eframe::glow::Context>,
        data_dir: PathBuf,
    ) -> anyhow::Result<Self> {
        let _ = DATA_DIR.set(data_dir.clone());
        let _ = std::fs::create_dir_all(&data_dir);
        proxy::init(&data_dir);
        let storage = MusicStorage::load(&data_dir);

        let wake_ctx = Arc::new(std::sync::Mutex::new(ctx.clone()));
        let wake_ref = wake_ctx.clone();
        let wake = move || {
            if let Ok(c) = wake_ref.lock() {
                c.request_repaint();
            }
        };

        let volume = storage
            .get_string("volume")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.8f32);
        let log_setting = storage.get_string("log_volume");
        let log_volume = log_setting.as_deref().is_none_or(|v| v == "1");
        let volume = if log_setting.is_none() { volume.cbrt() } else { volume };

        let device = destination::Destination::parse(
            &storage.get_string("output_device").unwrap_or_default(),
        );
        let (audio_tx, audio_rx) = unbounded();
        let audio = audio::spawn(volume, log_volume, device, audio_tx, wake.clone());

        let (resp_tx, resp_rx) = unbounded();
        let backend = backend::Backend::new(data_dir, resp_tx, audio.clone(), Arc::new(wake))?;

        ctx.add_bytes_loader(Arc::new(images::HttpImages::new(backend.clone())));
        ctx.add_texture_loader(Arc::new(images::Textures::default()));

        let bg = gl
            .and_then(|gl| shader::Background::new(gl).map_err(|e| log::warn!("music shader: {e:#}")).ok());

        let (_media_tx, media_rx) = unbounded();
        let app = ui::App::new(
            backend,
            audio,
            ui::Channels { resp_rx, audio_rx, media_rx },
            None,
            bg,
            true,
            Some(&storage),
        );

        Ok(Self { app, storage, wake_ctx })
    }

    /// Rebind loaders, wake context, fonts, and shader resources after hiding to tray and reopening.
    pub fn rebind_context(&mut self, ctx: &egui::Context, gl: Option<&eframe::glow::Context>) {
        if let Ok(mut guard) = self.wake_ctx.lock() {
            *guard = ctx.clone();
        }
        self.app.rebind_context(ctx, gl);
    }

    /// Destroy OpenGL resources before the window's GL context tears down on hide/exit.
    pub fn destroy_gl(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.destroy_gl(gl);
    }

    /// Match embedded Music appearance (dark/light) with the host application theme.
    pub fn sync_host_theme(&mut self, dark: bool) {
        self.app.sync_host_theme(dark);
    }

    /// Background tick called every frame regardless of whether Music or Chats is visible.
    pub fn tick(&mut self, ctx: &egui::Context, active_page: bool) {
        self.app.embedded_logic(ctx, active_page);
        if self.storage.last_flush.elapsed() >= std::time::Duration::from_secs(15) {
            self.app.embedded_save(&mut self.storage);
            self.storage.flush();
        }
    }

    /// Draw the full BitChord Music interface inside WhatsappBro's CentralPanel (`ui.max_rect()`).
    pub fn show_page(&mut self, ui: &mut egui::Ui) {
        self.app.embedded_ui(ui);
    }

    /// Draw the compact persistent mini-player strip along the bottom when browsing Chats/Calls.
    /// Returns `true` if the user clicked to open the Music tab.
    pub fn show_mini_bar(
        &mut self,
        ui: &mut egui::Ui,
        fg: egui::Color32,
        dim: egui::Color32,
        faint: egui::Color32,
        accent: egui::Color32,
        dark: bool,
    ) -> bool {
        self.app.embedded_mini_bar(ui, fg, dim, faint, accent, dark)
    }

    pub fn has_track(&self) -> bool {
        self.app.has_track()
    }

    pub fn is_modal_open(&self) -> bool {
        self.app.has_modal_open()
    }

    pub fn show_modal(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        self.app.embedded_modal(ctx, rect);
    }

    pub fn is_playing(&self) -> bool {
        self.app.is_playing_or_buffering()
    }

    pub fn save(&mut self) {
        self.app.embedded_save(&mut self.storage);
        self.storage.flush();
    }
}

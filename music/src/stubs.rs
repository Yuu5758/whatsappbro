//! Minimal inert shims for optional/host-owned subsystems excluded from the embedded WhatsappBro Music module.

pub mod appicon {
    pub const PNG: &[u8] = include_bytes!("../assets/icon/musicbro.png");
    pub struct Icon;
    pub const fn get(_name: &str) -> Icon { Icon }
    pub fn load(_dir: &std::path::Path) -> &'static str { "official" }
    pub fn sync_shortcuts(_name: &str, _dir: &std::path::Path) {}
}

pub mod autostart {
    pub fn enabled() -> bool { false }
    pub fn set(_on: bool) {}
    pub fn toggle() -> bool { false }
}

pub mod deeplink {
    pub enum Invite {
        Jam(String),
        Party(String, Option<String>),
    }
    pub fn parse(_s: &str) -> Option<Invite> { None }
    pub fn take_show() -> bool { false }
    pub fn take() -> Vec<Invite> { Vec::new() }
}

pub mod discord {
    pub const DISCORD_INVITE: &str = "https://github.com/LoserDenji/Bitchord-Desktop-Revived";

    #[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ImagePref {
        pub file: Option<String>,
    }
    #[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Prefs {
        pub hide_details: bool,
        pub when_paused: bool,
        pub art: bool,
        pub refresh_seconds: u64,
        pub artwork: ArtworkPrefs,
        pub images: [ImagePref; 2],
    }
    #[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct ArtworkPrefs {
        pub host: bool,
    }
    #[derive(Clone, PartialEq)]
    pub struct Card {
        pub lines: [Option<String>; 3],
        pub annotation: Option<String>,
        pub art: Option<String>,
        pub buttons: Vec<String>,
        pub times: Option<(i64, i64)>,
    }
    impl Card {
        pub fn new(_p: &Presence, _prefs: &Prefs, _art: super::discord_artwork::Pictures) -> Self {
            Self { lines: [None, None, None], annotation: None, art: None, buttons: Vec::new(), times: None }
        }
        pub fn same(&self, _other: &Self, _progress_only: bool) -> bool { true }
    }
    pub struct Presence {
        pub video_id: String,
        pub title: String,
        pub artist: String,
        pub artist_id: Option<String>,
        pub album: Option<String>,
        pub album_id: Option<String>,
        pub art: Option<String>,
        pub artist_art: Option<String>,
        pub quality: Option<String>,
        pub start_ms: i64,
        pub end_ms: Option<i64>,
        pub paused: bool,
        pub duration_ms: u64,
        pub position_ms: u64,
        pub clock: (u64, u64, u32),
        pub jam: Option<String>,
    }
    pub struct Discord;
    impl Discord {
        pub fn spawn() -> Option<Self> { None }
        pub fn set(&self, _card: Option<Card>) {}
        pub fn quit(self) {}
    }
    #[derive(Default)]
    pub struct Updates;
    impl Updates {
        pub fn delay(&self, _now: std::time::Instant, _refresh: u64, _badge: bool) -> std::time::Duration { std::time::Duration::ZERO }
        pub fn record(&mut self, _now: std::time::Instant) {}
    }
    pub fn quality_summary(tier: &str, bitrate_kbps: Option<u32>, sample_rate: Option<u32>) -> String {
        match (bitrate_kbps, sample_rate) {
            (Some(b), Some(r)) if b > 0 => format!("{tier} · {b} kbps · {r} Hz"),
            _ => tier.to_owned(),
        }
    }
}

pub mod discord_artwork {
    #[derive(Default)]
    pub struct Artwork;
    pub struct Pictures;
    impl Artwork {
        pub fn allow_publish(&self, _on: bool) {}
        pub fn take_import(&self) -> Option<(usize, anyhow::Result<String>)> { None }
        pub fn pictures(&self, _b: &crate::backend::Backend, _p: &super::discord::Presence, _prefs: &super::discord::Prefs, _t: Option<&crate::model::Track>, _b2: bool) -> Pictures { Pictures }
    }
}

pub mod discord_link {
    #[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
    pub struct User {
        pub name: String,
    }
    pub struct Service;
    impl Service {
        pub fn new(_b: &crate::backend::Backend) -> Self { Self }
        pub fn shutdown(&self) {}
        pub fn set_presence(&self, _token: String, _card: Option<super::discord::Card>) {}
        pub async fn user_info(&self, _token: &str) -> anyhow::Result<User> {
            anyhow::bail!("discord disabled")
        }
    }
}

pub mod jam {
    pub const DEFAULT_MEMBERS: usize = 0;
    #[derive(Default)]
    pub struct Session {
        pub name: String,
        pub pending_seek: Option<u64>,
        pub intent: Option<bool>,
    }
    impl Session {
        pub fn code(&self) -> String { String::new() }
        pub fn locked(&self) -> bool { false }
        pub fn active(&self) -> bool { false }
        pub fn follows(&self) -> bool { false }
        pub fn is_host(&self) -> bool { false }
        pub fn host(&self) -> bool { false }
        pub fn connected(&self) -> bool { false }
        pub fn members(&self) -> usize { 0 }
        pub fn status(&self) -> Option<&str> { None }
        pub fn leave(&mut self) {}
        pub fn join(&mut self, _code: &str, _server: Option<&str>) {}
        pub fn create(&mut self, _server: &str) {}
    }
    pub fn share_link(_server: &str, _code: &str) -> String { String::new() }
}

pub mod media {
    #[derive(Clone, Debug)]
    pub enum MediaControlEvent {
        Play,
        Pause,
        Toggle,
        Next,
        Previous,
        Stop,
        Seek(SeekDirection),
        SeekBy(SeekDirection, std::time::Duration),
        SetPosition(MediaPosition),
        SetVolume(f64),
        SetShuffle(bool),
        SetLoopStatus(()),
        OpenUri(String),
        Raise,
        Quit,
    }
    #[derive(Clone, Copy, Debug)]
    pub enum SeekDirection {
        Forward,
        Backward,
    }
    #[derive(Clone, Copy, Debug)]
    pub struct MediaPosition(pub std::time::Duration);

    pub struct Media;
    impl Media {
        pub fn start(&mut self, _at: std::time::Duration) {}
        pub fn set_direct(&mut self, _on: bool) {}
        pub fn sync_length(&mut self, _d: Option<std::time::Duration>) {}
        pub fn sync(&mut self, _playing: bool, _buffering: bool, _pos: std::time::Duration) {}
        pub fn sync_volume(&mut self, _v: f32) -> Option<std::time::Duration> { None }
        pub fn sync_modes(&mut self, _shuffle: bool, _repeat: crate::ui::Repeat) {}
        pub fn sync_metadata(&mut self, _title: &str, _artist: &str, _album: Option<&str>, _cover: Option<&str>) {}
        pub fn set_track(&mut self, _t: &str, _a: &str, _al: Option<&str>, _c: Option<&str>, _d: Option<u32>) {}
        pub fn set_cover(&mut self, _f: &str) {}
        pub fn seeked(&mut self, _playing: bool, _at: std::time::Duration) {}
        pub fn resend_shuffle(&self) {}
        pub fn resend_repeat(&self) {}
        pub fn show_track(&mut self, _title: &str, _artist: &str, _album: Option<&str>, _cover: Option<&str>) {}
    }
    pub fn repeat_from_os(_status: ()) -> crate::ui::Repeat { crate::ui::Repeat::Off }
    pub fn volume_from_os(_v: f64) -> Option<f32> { None }
    pub fn seek_target(_ev: &MediaControlEvent, _pos: std::time::Duration, _len: std::time::Duration) -> Option<std::time::Duration> { None }
}

pub mod recognize {
    use std::sync::Arc;
    #[derive(Default)]
    pub struct Recognizer;
    impl Recognizer {
        pub fn new() -> Arc<Self> { Arc::new(Self) }
        pub fn busy(&self) -> bool { false }
    }
    #[derive(Default)]
    pub struct Recognizing;
}

pub mod renderer {
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
    pub enum Renderer {
        #[default]
        OpenGl,
        Wgpu,
    }
    pub fn active() -> Renderer { Renderer::OpenGl }
    pub fn load(_dir: &std::path::Path) -> Renderer { Renderer::OpenGl }
    pub fn save(_dir: &std::path::Path, _r: Renderer) -> anyhow::Result<()> { Ok(()) }
    pub fn api_name() -> &'static str { "OpenGL" }
    pub fn available() -> bool { false }
}

pub mod tray {
    #[derive(Debug)]
    pub struct Unsupported(pub String);
    impl std::fmt::Display for Unsupported {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) }
    }
    impl std::error::Error for Unsupported {}
    pub enum Cmd {
        Show,
        PlayPause,
        Next,
        Prev,
        Recognize,
        Autostart,
        Quit,
    }
    pub struct Tray;
    impl Tray {
        pub fn new(_icon: super::appicon::Icon, _playing: bool, _auto: bool, _wake: impl Fn() + Send + 'static) -> anyhow::Result<Self> {
            Err(anyhow::anyhow!(Unsupported("Embedded in WhatsappBro".into())))
        }
        pub fn set_now(&mut self, _song: Option<(&str, &str)>, _playing: bool) {}
        pub fn set_autostart(&self, _on: bool) {}
    }
    pub fn take() -> Vec<Cmd> { Vec::new() }
}

pub mod update {
    pub const RELEASES: &str = "https://github.com/LoserDenji/Bitchord-Desktop-Revived/releases";

    #[derive(Clone, Debug)]
    pub enum State {
        Idle,
        Checking,
        UpToDate,
        Available { version: String, appimage_missing: bool, url: String },
        Downloading { version: String, percent: u8 },
        Ready { version: String },
        Failed(String),
    }
    #[derive(Clone)]
    pub struct Updater;
    impl Updater {
        pub fn new(_dir: &std::path::Path, _nightly: bool, _wake: impl Fn() + Send + 'static) -> Self { Self }
        pub fn state(&self) -> State { State::Idle }
        pub fn check(&self) {}
        pub fn set_nightly(&self, _nightly: bool) {}
        pub fn notes(&self, _version: &str) -> Option<String> { None }
        pub fn install(&self, _restart: bool) {}
    }
    pub fn installed() -> bool { false }
    pub fn packaged() -> bool { false }
    pub fn package_step() -> &'static str { "" }
    pub fn portable_dir() -> Option<std::path::PathBuf> { None }
    pub fn flatpak() -> bool { false }
    pub fn current_version() -> String { "2.0.2".to_owned() }
    pub fn build_version() -> String { "2.0.2".to_owned() }
    pub fn is_nightly(_v: &str) -> bool { false }
    pub fn newer(_a: &str, _b: &str) -> bool { false }
    pub fn asset_sha256(_v: &serde_json::Value) -> Option<String> { None }
}

#[cfg(test)]
mod tests {
    use super::appicon;

    #[test]
    fn appicon_png_decodes_cleanly_as_compact_square_rgba() {
        let img = image::load_from_memory(appicon::PNG).expect("embedded musicbro.png decodes").into_rgba8();
        assert_eq!(img.dimensions(), (128, 128));
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
        assert!(appicon::PNG.len() < 16_384);
    }
}

//! Where the music plays: one of this computer's sound cards.

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    LocalOnly,
}

impl Kind {
    pub const ALL: [Self; 0] = [];
    pub fn label(self) -> &'static str { "Local" }
    pub fn icon(self) -> char { '\u{e1b0}' }
    pub fn latency(self) -> Duration { Duration::ZERO }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    /// A sound card, by cpal's id; `None` is the system default.
    Local(Option<String>),
    /// Preserved enum variant shape (unused in embedded build).
    Remote { kind: Kind, members: Vec<String> },
}

impl Default for Destination {
    fn default() -> Self {
        Self::Local(None)
    }
}

impl Destination {
    pub fn parse(saved: &str) -> Self {
        if saved.is_empty() || saved.starts_with("remote:") || saved.starts_with("airplay:") {
            return Self::default();
        }
        Self::Local(Some(saved.to_owned()))
    }

    pub fn key(&self) -> String {
        match self {
            Self::Local(None) | Self::Remote { .. } => String::new(),
            Self::Local(Some(id)) => id.clone(),
        }
    }

    pub fn kind(&self) -> Option<Kind> { None }
    pub fn is_remote(&self) -> bool { false }
    pub fn has(&self, id: &str) -> bool {
        match self {
            Self::Local(card) => card.as_deref() == Some(id),
            Self::Remote { .. } => false,
        }
    }
    pub fn speaker(_r: &Receiver) -> Self { Self::default() }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Way;
impl Way { pub fn kind(&self) -> Kind { Kind::LocalOnly } }

#[derive(Clone, Debug, PartialEq)]
pub struct Receiver {
    pub id: String,
    pub name: String,
    pub ways: Vec<Way>,
}

impl Receiver {
    pub fn best(&self) -> Kind { Kind::LocalOnly }
}

pub fn shared_kind(_members: &[Receiver]) -> Option<Kind> { None }
pub fn all_have(_members: &[Receiver], _kind: Kind) -> bool { false }
pub fn set_allowed(_on: bool) {}
pub fn discover() {}
pub fn receivers() -> Vec<Receiver> { Vec::new() }
pub fn find_all(_members: &[String]) -> Option<Vec<Receiver>> { None }

pub struct Session;
impl Session {
    pub fn connect(_kind: Kind, _members: &[Receiver]) -> anyhow::Result<Self> {
        anyhow::bail!("network speakers are not enabled")
    }
    pub fn volume(&self) -> Option<f32> { None }
    pub fn play<S>(self, _source: S, _seeking: bool, _lost: impl Fn() + Send + 'static) -> anyhow::Result<Stream>
    where S: rodio::Source + Send + 'static {
        anyhow::bail!("network speakers are not enabled")
    }
}

pub fn describe(_kind: Kind, e: &anyhow::Error) -> String { format!("{e:#}") }

pub struct Stream;
impl Stream {
    pub fn flush(&self) {}
    pub fn pauses(&self) -> bool { false }
    pub fn pause(&self) {}
    pub fn resume(&self) {}
    pub fn set_volume(&self, _v: f32) {}
    pub fn seek_hold(&self, _hold: bool) {}
}

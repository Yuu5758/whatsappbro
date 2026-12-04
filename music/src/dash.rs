//! Audio out of a DASH manifest: the addon hands over an MPD whose hi-res FLAC rendition
//! is fetched whole, decoded to stereo PCM with symphonia, so the player seeks and mixes it
//! like any other file.

use std::time::Duration;

use futures_util::StreamExt;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_BYTES: usize = 96 * 1024 * 1024;
const CDN_PARALLEL: usize = 6;
const ADDON_PARALLEL: usize = 3;

pub struct Audio {
    /// Interleaved stereo 16-bit PCM, little-endian.
    pub pcm: Vec<u8>,
    pub sample_rate: u32,
    pub duration_ms: u64,
    pub bitrate_kbps: u32,
    /// Bits per sample as the manifest states them (24 for hi-res FLAC).
    pub bit_depth: u32,
    pub codec: &'static str,
    pub atmos: bool,
}

/// Fetch the manifest's FLAC rendition and decode it to stereo PCM.
pub async fn fetch(http: &reqwest::Client, mpd_url: &str) -> anyhow::Result<Audio> {
    let text = http
        .get(mpd_url)
        .timeout(FETCH_TIMEOUT)
        .header("User-Agent", crate::hires::agent())
        .send()
        .await
        .map_err(wire)?
        .error_for_status()
        .map_err(wire)?
        .text()
        .await
        .map_err(wire)?;
    let plan = Plan::parse(&text, mpd_url)?;
    let lanes = if serves_own_audio(mpd_url) { ADDON_PARALLEL } else { CDN_PARALLEL };
    let mut bytes = Vec::new();
    let init = get(http, &plan.init).await?;
    bytes.extend_from_slice(&init);
    let mut stream = futures_util::stream::iter(plan.segments.into_iter().map(|u| {
        let http = http.clone();
        async move { get(&http, &u).await }
    }))
    .buffered(lanes);
    while let Some(part) = stream.next().await {
        let part = part?;
        anyhow::ensure!(bytes.len() + part.len() <= MAX_BYTES, "the rendition is too large");
        bytes.extend_from_slice(&part);
    }
    let stated_rate = plan.sample_rate;
    let bit_depth = plan.bit_depth;
    let bandwidth = plan.bandwidth;
    let (pcm, sample_rate) = tokio::task::spawn_blocking(move || decode_flac(bytes)).await??;
    anyhow::ensure!(!pcm.is_empty(), "the rendition decoded to nothing");
    let sample_rate = if sample_rate > 0 { sample_rate } else { stated_rate };
    anyhow::ensure!(sample_rate > 0, "the rendition states no sample rate");
    let duration_ms = pcm.len() as u64 / 4 * 1000 / sample_rate as u64;
    Ok(Audio {
        pcm,
        sample_rate,
        duration_ms,
        bitrate_kbps: bandwidth / 1000,
        bit_depth,
        codec: "FLAC",
        atmos: false,
    })
}

async fn get(http: &reqwest::Client, url: &str) -> anyhow::Result<bytes::Bytes> {
    let mut attempt = 0;
    loop {
        let r = http
            .get(url)
            .timeout(FETCH_TIMEOUT)
            .header("User-Agent", crate::hires::agent())
            .send()
            .await
            .map_err(wire)?;
        let status = r.status();
        if matches!(status.as_u16(), 502..=504) && attempt == 0 {
            attempt += 1;
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }
        return r.error_for_status().map_err(wire)?.bytes().await.map_err(wire);
    }
}

fn serves_own_audio(mpd_url: &str) -> bool {
    let Some(host) = url::Url::parse(mpd_url).ok().and_then(|u| u.host_str().map(str::to_owned)) else {
        return false;
    };
    MEDIA_HOSTS.lock().unwrap_or_else(|p| p.into_inner()).contains(&host)
}

static MEDIA_HOSTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn note_media_host(addon_base: &str, rendition_url: &str) {
    let (Some(addon), Some(media)) = (url::Url::parse(addon_base).ok(), url::Url::parse(rendition_url).ok()) else {
        return;
    };
    let (Some(addon_host), Some(media_host)) = (addon.host_str(), media.host_str()) else {
        return;
    };
    if addon_host == media_host {
        let mut hosts = MEDIA_HOSTS.lock().unwrap_or_else(|p| p.into_inner());
        if !hosts.iter().any(|h| h == media_host) {
            hosts.push(media_host.to_owned());
        }
    }
}

fn wire(e: reqwest::Error) -> anyhow::Error {
    if let Some(s) = e.status() {
        anyhow::Error::new(e.without_url()).context(format!("the rendition answered HTTP {}", s.as_u16()))
    } else if e.is_timeout() {
        anyhow::anyhow!("the rendition timed out")
    } else if e.is_connect() {
        anyhow::anyhow!("the rendition host didn't connect")
    } else {
        anyhow::anyhow!("the rendition download failed")
    }
}

struct Plan {
    init: String,
    segments: Vec<String>,
    bandwidth: u32,
    sample_rate: u32,
    bit_depth: u32,
}

impl Plan {
    fn parse(xml: &str, mpd_url: &str) -> anyhow::Result<Self> {
        let doc = roxmltree::Document::parse(xml)?;
        let mpd = doc.root_element();
        anyhow::ensure!(mpd.tag_name().name() == "MPD", "not a DASH manifest");
        let base = url::Url::parse(mpd_url)?;
        let period = mpd.children().find(|n| n.has_tag_name("Period")).ok_or_else(|| anyhow::anyhow!("the manifest has no period"))?;
        let period_ms = duration_attr(mpd.attribute("mediaPresentationDuration")).or_else(|| duration_attr(period.attribute("duration"))).unwrap_or(0);
        let reps: Vec<(roxmltree::Node, roxmltree::Node)> = period
            .children()
            .filter(|n| n.has_tag_name("AdaptationSet"))
            .flat_map(|a| a.children().filter(|n| n.has_tag_name("Representation")).map(move |r| (a, r)))
            .filter(|(a, r)| {
                let mime = r.attribute("mimeType").or_else(|| a.attribute("mimeType")).unwrap_or("");
                mime.is_empty() || mime.starts_with("audio/")
            })
            .collect();
        let (set, rep) = reps
            .into_iter()
            .find(|(_, r)| r.attribute("codecs").unwrap_or("").contains("flac"))
            .ok_or_else(|| anyhow::anyhow!("the manifest has no FLAC rendition"))?;
        let bandwidth = rep.attribute("bandwidth").and_then(|v| v.parse().ok()).unwrap_or(0);
        let id_field = |n: usize| rep.attribute("id").and_then(|id| id.split(',').nth(n)).and_then(|v| v.trim().parse::<u32>().ok());
        let sample_rate = rep
            .attribute("audioSamplingRate")
            .or_else(|| set.attribute("audioSamplingRate"))
            .and_then(|v| v.parse().ok())
            .or_else(|| id_field(1))
            .unwrap_or(44_100);
        let bit_depth = rep
            .attribute("audioBitsPerSample")
            .or_else(|| set.attribute("audioBitsPerSample"))
            .and_then(|v| v.parse().ok())
            .or_else(|| id_field(2))
            .unwrap_or(16);
        fn up<'a, 'i>(n: roxmltree::Node<'a, 'i>, tag: &str) -> Option<roxmltree::Node<'a, 'i>> {
            let mut cur = Some(n);
            while let Some(c) = cur {
                if let Some(found) = c.children().find(|k| k.has_tag_name(tag)) {
                    return Some(found);
                }
                cur = c.parent();
            }
            None
        }
        let template = up(rep, "SegmentTemplate").ok_or_else(|| anyhow::anyhow!("the rendition has no segment template"))?;
        let base = {
            let mut cur = Some(rep);
            let mut found = None;
            while let Some(c) = cur {
                if let Some(b) = c.children().find(|k| k.has_tag_name("BaseURL")).and_then(|b| b.text()) {
                    found = Some(b.trim().to_owned());
                    break;
                }
                cur = c.parent();
            }
            match found {
                Some(b) => base.join(&b)?,
                None => base,
            }
        };
        let address = |pattern: &str, number: u64, time: u64| -> anyhow::Result<String> {
            let mut s = pattern.replace("$RepresentationID$", rep.attribute("id").unwrap_or(""));
            s = s.replace("$Bandwidth$", &bandwidth.to_string());
            s = s.replace("$Time$", &time.to_string());
            while let Some(start) = s.find("$Number") {
                let end = s[start + 1..].find('$').map(|i| start + i + 2).ok_or_else(|| anyhow::anyhow!("unclosed $Number$"))?;
                let token = &s[start + 1..end - 1];
                let width = token.split('%').nth(1).and_then(|w| w.trim_start_matches('0').trim_end_matches('d').parse::<usize>().ok());
                let text = match width {
                    Some(w) => format!("{number:0w$}"),
                    None => number.to_string(),
                };
                s.replace_range(start..end, &text);
            }
            Ok(if url::Url::parse(&s).is_ok() { s } else { base.join(&s)?.into() })
        };
        let timescale: u64 = template.attribute("timescale").and_then(|v| v.parse().ok()).unwrap_or(1);
        let start: u64 = template.attribute("startNumber").and_then(|v| v.parse().ok()).unwrap_or(1);
        let init = address(template.attribute("initialization").ok_or_else(|| anyhow::anyhow!("no initialization segment"))?, start, 0)?;
        let media = template.attribute("media").ok_or_else(|| anyhow::anyhow!("no media template"))?;
        let mut segments = Vec::new();
        if let Some(timeline) = template.children().find(|n| n.has_tag_name("SegmentTimeline")) {
            let (mut time, mut number) = (0u64, start);
            for s in timeline.children().filter(|n| n.has_tag_name("S")) {
                if let Some(t) = s.attribute("t").and_then(|v| v.parse().ok()) {
                    time = t;
                }
                let d: u64 = s.attribute("d").and_then(|v| v.parse().ok()).unwrap_or(0);
                let repeat: i64 = s.attribute("r").and_then(|v| v.parse().ok()).unwrap_or(0);
                let count = if repeat >= 0 { repeat as usize + 1 } else { 1 };
                for _ in 0..count {
                    segments.push(address(media, number, time)?);
                    number += 1;
                    time += d;
                }
            }
        } else {
            let duration: u64 = template.attribute("duration").and_then(|v| v.parse().ok()).ok_or_else(|| anyhow::anyhow!("the rendition has neither segment timeline nor duration"))?;
            anyhow::ensure!(duration > 0 && timescale > 0, "the rendition segment duration is zero");
            anyhow::ensure!(period_ms > 0, "the rendition states no length");
            let count = ((period_ms * timescale).div_ceil(duration * 1000)).max(1) as usize;
            for i in 0..count {
                segments.push(address(media, start + i as u64, i as u64 * duration)?);
            }
        }
        anyhow::ensure!(!segments.is_empty(), "the rendition has no segments");
        Ok(Self { init, segments, bandwidth, sample_rate, bit_depth })
    }
}

fn duration_attr(text: Option<&str>) -> Option<u64> {
    let text = text?.strip_prefix("PT")?;
    let mut ms = 0.0;
    let mut start = 0;
    for (i, b) in text.bytes().enumerate() {
        if matches!(b, b'H' | b'M' | b'S') {
            let n: f64 = text[start..i].parse().ok()?;
            ms += match b {
                b'H' => n * 3_600_000.0,
                b'M' => n * 60_000.0,
                _ => n * 1_000.0,
            };
            start = i + 1;
        }
    }
    Some(ms.round() as u64)
}

fn decode_flac(bytes: Vec<u8>) -> anyhow::Result<(Vec<u8>, u32)> {
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.mime_type("audio/mp4");
    let probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())?;
    let mut format = probed.format;
    let track = format.default_track().ok_or_else(|| anyhow::anyhow!("the FLAC rendition has no track"))?;
    let track_id = track.id;
    let mut rate = 0u32;
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
    let mut pcm: Vec<u8> = Vec::new();
    let mut buf: Option<SampleBuffer<f32>> = None;
    let sample = |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymphoniaError::ResetRequired) => continue,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        rate = spec.rate;
        let channels = spec.channels.count();
        let sb = match &mut buf {
            Some(sb) if sb.capacity() >= decoded.capacity() as usize * channels => sb,
            slot => slot.insert(SampleBuffer::new(decoded.capacity() as u64, spec)),
        };
        sb.copy_interleaved_ref(decoded);
        let samples = sb.samples();
        if channels < 2 {
            for &s in samples {
                let v = sample(s).to_le_bytes();
                pcm.extend_from_slice(&v);
                pcm.extend_from_slice(&v);
            }
        } else {
            for frame in samples.chunks_exact(channels) {
                pcm.extend_from_slice(&sample(frame[0]).to_le_bytes());
                pcm.extend_from_slice(&sample(frame[1]).to_le_bytes());
            }
        }
    }
    anyhow::ensure!(rate > 0, "the FLAC rendition states no sample rate");
    Ok((pcm, rate))
}

//! JellyWave: Jellyfin as a first-class music source on desktop.
//!
//! * `client`: REST client (same calls as the Android app's `JellyfinApi`).
//! * `models`: wire models and the DTOs the UI receives.
//! * this file: the single linked account (kept in the OS keyring), item→DTO mapping, and the
//!   playback hook (`resolved_stream_for`) that lets the existing player stream `jf:<id>` tracks.
//!
//! Kept in its own module so upstream LastWave merges stay small: the only hooks elsewhere are one line in
//! `PlaybackService::local_stream`, the command registrations and the module declarations.

pub mod client;
pub mod connect;
pub mod models;

use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

use crate::models::stream_models::{PlayableTrack, ResolvedStream};

use crate::storage::secure_store::SecureStore;
pub use models::*;

const KEY_SESSION: &str = "jellyfin_session";
const KEY_DEVICE: &str = "jellyfin_device_id";
const KEY_MAX_KBPS: &str = "jellyfin_max_kbps";

/// Prefix of `PlayableTrack.video_id` for tracks that stream from the linked Jellyfin server.
pub const VIDEO_ID_PREFIX: &str = "jf:";
pub const HLS_MIME: &str = "application/x-mpegURL";

static SESSION: RwLock<Option<JfSession>> = RwLock::new(None);
static MAX_KBPS: AtomicI32 = AtomicI32::new(0);
static HTTP: OnceLock<reqwest::Client> = OnceLock::new();
static META: OnceLock<Mutex<HashMap<String, StreamMeta>>> = OnceLock::new();

/// What we learned about a track while listing it; used to pick original vs transcode at play time.
#[derive(Debug, Clone, Default)]
struct StreamMeta {
    kbps: i32,
    codec: String,
    lossless: bool,
    bit_depth: i32,
    sample_rate_hz: i32,
}

pub fn http() -> &'static reqwest::Client {
    HTTP.get_or_init(client::build_http)
}

fn meta() -> &'static Mutex<HashMap<String, StreamMeta>> {
    META.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_meta(id: &str, m: StreamMeta) {
    if let Ok(mut map) = meta().lock() {
        if map.len() > 20_000 {
            map.clear();
        }
        map.insert(id.to_string(), m);
    }
}

pub fn current() -> Option<JfSession> {
    SESSION.read().ok().and_then(|g| g.clone())
}

fn set_current(s: Option<JfSession>) {
    if let Ok(mut g) = SESSION.write() {
        *g = s;
    }
}

/// Loads the saved account and stream cap. Call once at startup.
pub fn init(secure: &SecureStore) {
    if let Some(raw) = secure.read(KEY_SESSION) {
        if let Ok(s) = serde_json::from_str::<JfSession>(&raw) {
            if !s.token.is_empty() && !s.server_url.is_empty() {
                set_current(Some(s));
            }
        }
    }
    let cap = secure
        .read(KEY_MAX_KBPS)
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(0);
    MAX_KBPS.store(cap.max(0), Ordering::Relaxed);
}

pub fn device_id(secure: &SecureStore) -> String {
    if let Some(id) = secure.read(KEY_DEVICE).filter(|d| !d.is_empty()) {
        return id;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    secure.write(KEY_DEVICE, Some(&id));
    id
}

pub fn save_session(secure: &SecureStore, s: &JfSession) {
    if let Ok(json) = serde_json::to_string(s) {
        secure.write(KEY_SESSION, Some(&json));
    }
    set_current(Some(s.clone()));
}

pub fn clear_session(secure: &SecureStore) {
    secure.delete(KEY_SESSION);
    set_current(None);
}

pub fn max_stream_kbps() -> i32 {
    MAX_KBPS.load(Ordering::Relaxed)
}

pub fn set_max_stream_kbps(secure: &SecureStore, kbps: i32) {
    let v = kbps.max(0);
    MAX_KBPS.store(v, Ordering::Relaxed);
    secure.write(KEY_MAX_KBPS, Some(&v.to_string()));
}

pub fn require_session() -> Result<JfSession, String> {
    current().ok_or_else(|| "Not signed in to a Jellyfin server".to_string())
}

// ---- playback hook ---------------------------------------------------------------

pub fn item_id_of(video_id: &str) -> Option<&str> {
    video_id.strip_prefix(VIDEO_ID_PREFIX).filter(|i| !i.is_empty())
}

/// For a `jf:<id>` track, the stream the player should open (the original file, or an HLS transcode when a
/// bitrate cap is set and the file is above it). `None` for every other track.
pub fn resolved_stream_for(track: &PlayableTrack) -> Option<ResolvedStream> {
    let id = item_id_of(&track.video_id)?;
    let session = current()?;
    let cap = max_stream_kbps();
    let known = meta().lock().ok().and_then(|m| m.get(id).cloned());
    let source_kbps = known.as_ref().map(|m| m.kbps).filter(|k| *k > 0);
    let fits = cap <= 0 || source_kbps.is_some_and(|k| k <= cap);
    if fits {
        let m = known.unwrap_or_default();
        Some(ResolvedStream {
            url: client::original_url(&session, id),
            mime_type: mime_for(&m.codec),
            bitrate_kbps: if m.kbps > 0 { m.kbps } else { 320 },
            audio_codec: if m.codec.is_empty() { "JELLYFIN".to_string() } else { m.codec.to_uppercase() },
            cache_key: format!("jf:{id}:orig"),
            is_lossless: m.lossless,
            bit_depth: if m.bit_depth > 0 { m.bit_depth } else { 16 },
            sampling_rate_khz: if m.sample_rate_hz > 0 { m.sample_rate_hz as f64 / 1000.0 } else { 44.1 },
            artwork_url: track.artwork_url.clone(),
            album_title: track.album.clone(),
            ..Default::default()
        })
    } else {
        Some(ResolvedStream {
            url: client::transcoded_hls_url(&session, id, cap),
            mime_type: HLS_MIME.to_string(),
            bitrate_kbps: cap,
            audio_codec: "AAC".to_string(),
            cache_key: format!("jf:{id}:{cap}"),
            is_lossless: false,
            artwork_url: track.artwork_url.clone(),
            album_title: track.album.clone(),
            ..Default::default()
        })
    }
}

fn mime_for(codec: &str) -> String {
    let mime = match codec.to_ascii_lowercase().as_str() {
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "opus" | "vorbis" => "audio/ogg",
        "wav" | "pcm_s16le" | "pcm_s24le" => "audio/wav",
        _ => "audio/mp4",
    };
    mime.to_string()
}

// ---- item → DTO mapping -----------------------------------------------------------

const LOSSLESS: &[&str] = &["flac", "alac", "wav", "aiff", "ape", "wavpack", "wv", "dsd", "pcm_s16le", "pcm_s24le", "pcm_s32le"];

fn is_lossless_codec(codec: &str) -> bool {
    let c = codec.to_ascii_lowercase();
    LOSSLESS.contains(&c.as_str())
}

fn clean(s: Option<&String>) -> String {
    s.map(|v| v.trim().to_string()).unwrap_or_default()
}

pub fn track_dto(s: &JfSession, i: &RawItem) -> JfTrackDto {
    let source = i.media_sources.first();
    let audio = source.and_then(|m| {
        m.media_streams
            .iter()
            .find(|st| st.kind.as_deref() == Some("Audio"))
    });
    let codec = audio
        .and_then(|a| a.codec.clone())
        .or_else(|| source.and_then(|m| m.container.clone()))
        .unwrap_or_default()
        .to_ascii_uppercase();
    let kbps = audio
        .and_then(|a| a.bit_rate)
        .or_else(|| source.and_then(|m| m.bitrate))
        .map(|b| (b / 1000) as i32)
        .unwrap_or(0);
    let bit_depth = audio.and_then(|a| a.bit_depth).unwrap_or(0);
    let sample_rate = audio.and_then(|a| a.sample_rate).unwrap_or(0);
    let lossless = is_lossless_codec(&codec);
    remember_meta(
        &i.id,
        StreamMeta { kbps, codec: codec.clone(), lossless, bit_depth, sample_rate_hz: sample_rate },
    );

    let artists: Vec<String> = if i.artists.is_empty() {
        i.album_artist.iter().cloned().collect()
    } else {
        i.artists.clone()
    };
    let artist = if artists.is_empty() {
        clean(i.album_artist.as_ref())
    } else {
        artists.join(", ")
    };
    // Cover: the song's own image, else its album's.
    let artwork_url = if i.image_tags.contains_key("Primary") {
        client::image_url(s, &i.id, i.image_tags.get("Primary").map(String::as_str), 600)
    } else if let Some(album_id) = i.album_id.as_deref().filter(|a| !a.is_empty()) {
        client::image_url(s, album_id, i.album_primary_image_tag.as_deref(), 600)
    } else {
        String::new()
    };

    JfTrackDto {
        id: format!("{VIDEO_ID_PREFIX}{}", i.id),
        video_id: format!("{VIDEO_ID_PREFIX}{}", i.id),
        title: clean(i.name.as_ref()),
        artist,
        artists,
        album: clean(i.album.as_ref()),
        album_id: i.album_id.clone().unwrap_or_default(),
        duration_sec: i.duration_ms() as f64 / 1000.0,
        artwork_url,
        codec,
        container: source.and_then(|m| m.container.clone()).unwrap_or_default(),
        bitrate_kbps: kbps,
        sample_rate_hz: sample_rate,
        bit_depth,
        is_lossless: lossless,
        is_favorite: i.is_favorite(),
        genres: i.genres.clone(),
        year: i.production_year.unwrap_or(0),
        track_number: i.index_number.unwrap_or(0),
        disc_number: i.parent_index_number.unwrap_or(0),
        play_count: i.user_data.as_ref().map(|u| u.play_count).unwrap_or(0),
        playlist_item_id: i.playlist_item_id.clone().unwrap_or_default(),
    }
}

pub fn album_dto(s: &JfSession, i: &RawItem) -> JfAlbumDto {
    JfAlbumDto {
        id: i.id.clone(),
        title: clean(i.name.as_ref()),
        artist: clean(i.album_artist.as_ref()),
        year: i.production_year.unwrap_or(0),
        artwork_url: client::image_url(s, &i.id, i.image_tags.get("Primary").map(String::as_str), 500),
        track_count: i.child_count.unwrap_or(0),
        is_favorite: i.is_favorite(),
        genres: i.genres.clone(),
    }
}

pub fn artist_dto(s: &JfSession, i: &RawItem) -> JfArtistDto {
    JfArtistDto {
        id: i.id.clone(),
        name: clean(i.name.as_ref()),
        artwork_url: if i.image_tags.contains_key("Primary") {
            client::image_url(s, &i.id, i.image_tags.get("Primary").map(String::as_str), 400)
        } else {
            String::new()
        },
        is_favorite: i.is_favorite(),
    }
}

pub fn playlist_dto(s: &JfSession, i: &RawItem) -> JfPlaylistDto {
    JfPlaylistDto {
        id: i.id.clone(),
        name: clean(i.name.as_ref()),
        artwork_url: if i.image_tags.contains_key("Primary") {
            client::image_url(s, &i.id, i.image_tags.get("Primary").map(String::as_str), 500)
        } else {
            String::new()
        },
        track_count: i.child_count.unwrap_or(0),
    }
}

/// Strips the `jf:` prefix off ids coming from the UI; plain ids pass through.
pub fn plain_id(id: &str) -> &str {
    id.strip_prefix(VIDEO_ID_PREFIX).unwrap_or(id)
}

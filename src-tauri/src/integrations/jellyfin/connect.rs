//! Jelly Connect: this desktop shows up in Jellyfin as a controllable device (the same sessions protocol the phone
//! app uses), reports what it plays, obeys remote commands and can take over other devices. Everything goes through
//! Jellyfin's own sessions, so no extra server is needed.
//!
//! The socket lives here. Events for the UI: `jf-connect-state` (bool), `jf-connect-sessions` (other devices),
//! `jf-connect-play`, `jf-connect-playstate`, `jf-connect-volume` (commands aimed at this desktop).

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, USER_AGENT};
use tokio_tungstenite::tungstenite::Message;

use super::{client, JfSession, JfTrackDto};

fn sessions_start() -> String {
    let ms = if WATCH_FAST.load(Ordering::SeqCst) { 2000 } else { 6000 };
    format!(r#"{{"MessageType":"SessionsStart","Data":"0,{ms}"}}"#)
}
const SESSIONS_STOP: &str = r#"{"MessageType":"SessionsStop"}"#;

static STARTED: AtomicBool = AtomicBool::new(false);
static WATCH: AtomicBool = AtomicBool::new(false);
static WATCH_FAST: AtomicBool = AtomicBool::new(false);
static OUT: Mutex<Option<mpsc::UnboundedSender<String>>> = Mutex::new(None);
static PLAY_SESSION: OnceLock<String> = OnceLock::new();
/// Server clock minus this computer's clock, in ms. Another device reports its position only now and then, together
/// with the time of that report; this lets us work out how far it has played since.
static SERVER_OFFSET_MS: AtomicI64 = AtomicI64::new(0);

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Measures the server's clock from the `Date` header of a public endpoint (1 s resolution, so +0.5 s evens it out).
pub async fn sync_clock(s: &JfSession) {
    let url = format!("{}/System/Info/Public", s.server_url.trim_end_matches('/'));
    let Ok(resp) = super::http().get(url).send().await else { return };
    let Some(date) = resp.headers().get(reqwest::header::DATE).and_then(|v| v.to_str().ok()) else { return };
    if let Ok(d) = chrono::DateTime::parse_from_rfc2822(date) {
        SERVER_OFFSET_MS.store(d.timestamp_millis() + 500 - now_ms(), Ordering::SeqCst);
    }
}

/// The reported position moved forward by the time since the device last checked in (only while playing).
fn aged_position(o: &Value, position_ms: i64, paused: bool, has_item: bool) -> i64 {
    if paused || !has_item {
        return position_ms;
    }
    let checkin = o
        .get("LastPlaybackCheckIn")
        .and_then(Value::as_str)
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|d| d.timestamp_millis());
    match checkin {
        Some(c) => {
            let age = now_ms() + SERVER_OFFSET_MS.load(Ordering::SeqCst) - c;
            if (0..120_000).contains(&age) { position_ms + age } else { position_ms }
        }
        None => position_ms,
    }
}

/// Another device that can be controlled.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSession {
    pub id: String,
    pub device_id: String,
    pub name: String,
    pub client: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub cover: Option<String>,
    pub item_id: Option<String>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub paused: bool,
    pub queue_ids: Vec<String>,
    pub video: bool,
}

fn send(msg: &str) {
    if let Ok(g) = OUT.lock() {
        if let Some(tx) = g.as_ref() {
            let _ = tx.send(msg.to_string());
        }
    }
}

/// Starts (or stops) the stream of device updates: every 6 s in the background, every 2 s while the device list
/// or a controlled device is on screen (`fast`).
pub fn set_watch(on: bool, fast: bool) {
    WATCH.store(on, Ordering::SeqCst);
    WATCH_FAST.store(fast, Ordering::SeqCst);
    if on {
        send(&sessions_start());
    } else {
        send(SESSIONS_STOP);
    }
}

fn ws_url(s: &JfSession) -> String {
    let base = s.server_url.trim_end_matches('/');
    let rest = if let Some(r) = base.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = base.strip_prefix("http://") {
        format!("ws://{r}")
    } else {
        format!("ws://{base}")
    };
    format!("{rest}/socket?api_key={}&deviceId={}", s.token, s.device_id)
}

pub fn start(app: AppHandle) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mut backoff = 3u64;
        loop {
            let Ok(s) = super::require_session() else {
                tokio::time::sleep(Duration::from_secs(3)).await;
                continue;
            };
            let up_for = run(&app, &s).await;
            backoff = if up_for > 20 { 3 } else { (backoff * 2).min(60) };
            tokio::time::sleep(Duration::from_secs(backoff)).await;
        }
    });
}

/// One connection. Returns how many seconds it stayed up.
async fn run(app: &AppHandle, s: &JfSession) -> u64 {
    let began = std::time::Instant::now();
    // wss:// needs a process-wide TLS provider; without one rustls panics (and this task would die silently).
    let _ = rustls::crypto::ring::default_provider().install_default();
    // Reverse proxies and firewalls (Cloudflare, nginx rules) often refuse a websocket upgrade that has no User-Agent,
    // which is why the plain request fails with 403 while the phone's (OkHttp) works. Send the same headers as the REST calls.
    let request = match ws_url(s).into_client_request() {
        Ok(mut r) => {
            let h = r.headers_mut();
            if let Ok(v) = format!("JellyWave/{} (Desktop)", env!("CARGO_PKG_VERSION")).parse() {
                h.insert(USER_AGENT, v);
            }
            if let Ok(v) = client::auth_header(&s.device_id, Some(&s.token)).parse() {
                h.insert(AUTHORIZATION, v);
            }
            r
        }
        Err(e) => {
            let _ = app.emit("jf-connect-error", format!("Bad server address: {e}"));
            return 0;
        }
    };
    let ws = match tokio::time::timeout(Duration::from_secs(12), tokio_tungstenite::connect_async(request)).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => {
            let _ = app.emit("jf-connect-error", format!("Couldn't open the live connection: {e}"));
            return 0;
        }
        Err(_) => {
            let _ = app.emit("jf-connect-error", "The live connection to the server timed out".to_string());
            return 0;
        }
    };
    let _ = app.emit("jf-connect-error", String::new());
    let (mut write, mut read) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    if let Ok(mut g) = OUT.lock() {
        *g = Some(tx.clone());
    }
    let _ = app.emit("jf-connect-state", true);
    register(s).await;
    if WATCH.load(Ordering::SeqCst) {
        let _ = tx.send(sessions_start());
    }

    sync_clock(s).await;
    let mut clock = tokio::time::interval(Duration::from_secs(60));
    clock.tick().await;
    let mut keep = tokio::time::interval(Duration::from_secs(30));
    let mut check = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            msg = read.next() => match msg {
                Some(Ok(Message::Text(t))) => {
                    if let Some(secs) = handle(app, s, t.as_str()) {
                        // The server tells us how often it wants a keep-alive (half of its timeout).
                        keep = tokio::time::interval(Duration::from_secs(secs.clamp(5, 60)));
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                _ => {}
            },
            out = rx.recv() => match out {
                Some(m) => {
                    if write.send(Message::Text(m.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },
            _ = keep.tick() => {
                if write.send(Message::Text(r#"{"MessageType":"KeepAlive"}"#.into())).await.is_err() {
                    break;
                }
            },
            _ = clock.tick() => {
                sync_clock(s).await;
            },
            _ = check.tick() => {
                // Signed out or switched account: drop this socket so the loop reconnects with the new session.
                match super::require_session() {
                    Ok(cur) if cur.token == s.token => {}
                    _ => break,
                }
            }
        }
    }
    if let Ok(mut g) = OUT.lock() {
        *g = None;
    }
    let _ = app.emit("jf-connect-state", false);
    began.elapsed().as_secs()
}

/// Tells the server this device can be played on and controlled.
async fn register(s: &JfSession) {
    let caps = json!({
        "PlayableMediaTypes": ["Audio"],
        "SupportedCommands": ["SetVolume"],
        "SupportsMediaControl": true,
        "SupportsPersistentIdentifier": true,
    });
    let _ = client::raw_post(super::http(), s, "Sessions/Capabilities/Full", &[], Some(caps)).await;
}

fn handle(app: &AppHandle, s: &JfSession, text: &str) -> Option<u64> {
    let v = serde_json::from_str::<Value>(text).ok()?;
    let data = v.get("Data");
    match v.get("MessageType").and_then(Value::as_str).unwrap_or("") {
        "ForceKeepAlive" => {
            let timeout = data.and_then(Value::as_u64).unwrap_or(60);
            return Some(timeout / 2);
        }
        "Sessions" => {
            if let Some(arr) = data.and_then(Value::as_array) {
                let _ = app.emit("jf-connect-sessions", parse_sessions(s, arr));
            }
        }
        "Play" => {
            let d = data?;
            let ids: Vec<String> = d
                .get("ItemIds")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            if ids.is_empty() {
                return None;
            }
            let _ = app.emit(
                "jf-connect-play",
                json!({
                    "itemIds": ids,
                    "mode": d.get("PlayCommand").and_then(Value::as_str).unwrap_or("PlayNow"),
                    "startIndex": d.get("StartIndex").and_then(Value::as_i64).unwrap_or(0),
                    "positionMs": d.get("StartPositionTicks").and_then(Value::as_i64).unwrap_or(0) / 10_000,
                }),
            );
        }
        "Playstate" => {
            let d = data?;
            let _ = app.emit(
                "jf-connect-playstate",
                json!({
                    "command": d.get("Command").and_then(Value::as_str).unwrap_or(""),
                    "positionMs": d.get("SeekPositionTicks").and_then(Value::as_i64).unwrap_or(0) / 10_000,
                }),
            );
        }
        "GeneralCommand" => {
            let d = data?;
            if d.get("Name").and_then(Value::as_str) == Some("SetVolume") {
                let vol = d
                    .get("Arguments")
                    .and_then(|a| a.get("Volume"))
                    .and_then(|x| x.as_str().map(str::to_string).or_else(|| x.as_i64().map(|n| n.to_string())))
                    .and_then(|x| x.parse::<f64>().ok());
                if let Some(vol) = vol {
                    let _ = app.emit("jf-connect-volume", json!({ "volume": (vol / 100.0).clamp(0.0, 1.0) }));
                }
            }
        }
        _ => {}
    }
    None
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn parse_sessions(s: &JfSession, arr: &[Value]) -> Vec<ConnectSession> {
    arr.iter()
        .filter(|o| o.get("SupportsRemoteControl").and_then(Value::as_bool).unwrap_or(false))
        .filter(|o| str_field(o, "DeviceId") != s.device_id)
        .map(|o| {
            let item = o.get("NowPlayingItem").filter(|i| i.is_object());
            let ps = o.get("PlayState");
            let video = item.is_some_and(|i| {
                str_field(i, "MediaType").eq_ignore_ascii_case("Video")
                    || matches!(str_field(i, "Type").as_str(), "Movie" | "Episode" | "Video")
            });
            let artists: Vec<String> = item
                .and_then(|i| i.get("Artists"))
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            let cover = item.and_then(|i| {
                let id = str_field(i, "Id");
                let tag = i
                    .get("ImageTags")
                    .and_then(|t| t.get("Primary"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let album_tag = str_field(i, "AlbumPrimaryImageTag");
                let album_id = str_field(i, "AlbumId");
                if !tag.is_empty() {
                    Some(client::image_url(s, &id, Some(tag), 160))
                } else if !album_tag.is_empty() && !album_id.is_empty() {
                    Some(client::image_url(s, &album_id, Some(&album_tag), 160))
                } else {
                    None
                }
            });
            let queue_ids: Vec<String> = o
                .get("NowPlayingQueue")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|q| q.get("Id").and_then(Value::as_str).map(str::to_string)).collect())
                .unwrap_or_default();
            let name = {
                let n = str_field(o, "DeviceName");
                if n.is_empty() { str_field(o, "Client") } else { n }
            };
            let nonblank = |x: String| if x.is_empty() { None } else { Some(x) };
            ConnectSession {
                id: str_field(o, "Id"),
                device_id: str_field(o, "DeviceId"),
                name,
                client: str_field(o, "Client"),
                title: if video { None } else { item.and_then(|i| nonblank(str_field(i, "Name"))) },
                artist: if video { None } else { nonblank(artists.join(", ")) },
                cover: if video { None } else { cover },
                item_id: if video { None } else { item.and_then(|i| nonblank(str_field(i, "Id"))) },
                position_ms: {
                    let dur = item.and_then(|i| i.get("RunTimeTicks")).and_then(Value::as_i64).unwrap_or(0) / 10_000;
                    let raw = ps.and_then(|p| p.get("PositionTicks")).and_then(Value::as_i64).unwrap_or(0) / 10_000;
                    let paused = ps.and_then(|p| p.get("IsPaused")).and_then(Value::as_bool).unwrap_or(false);
                    let p = aged_position(o, raw, paused, item.is_some());
                    if dur > 0 { p.min(dur) } else { p }
                },
                duration_ms: item.and_then(|i| i.get("RunTimeTicks")).and_then(Value::as_i64).unwrap_or(0) / 10_000,
                paused: ps.and_then(|p| p.get("IsPaused")).and_then(Value::as_bool).unwrap_or(false),
                queue_ids,
                video,
            }
        })
        .collect()
}

/// Every session the server reports, unfiltered, one readable line each (for "why can't I see my phone?").
pub async fn debug_sessions() -> Result<Vec<String>, String> {
    let s = super::require_session()?;
    let body = client::raw_get(super::http(), &s, "Sessions", &[]).await?;
    let v: Value = serde_json::from_str(&body).map_err(|_| "Unexpected response from server".to_string())?;
    let mut lines = vec![format!("You: {} (this device id {})", s.user_name, s.device_id)];
    for o in v.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let same = str_field(o, "DeviceId") == s.device_id;
        lines.push(format!(
            "{} · {} · user {} · remote control {}{}",
            str_field(o, "DeviceName"),
            str_field(o, "Client"),
            str_field(o, "UserName"),
            if o.get("SupportsRemoteControl").and_then(Value::as_bool).unwrap_or(false) { "yes" } else { "NO" },
            if same { " · this computer" } else { "" },
        ));
    }
    Ok(lines)
}

// ---- requests from the UI ------------------------------------------------------------------

pub async fn sessions_now() -> Result<Vec<ConnectSession>, String> {
    let s = super::require_session()?;
    let body = client::raw_get(super::http(), &s, "Sessions", &[("controllableByUserId", s.user_id.clone())]).await?;
    let v: Value = serde_json::from_str(&body).map_err(|_| "Unexpected response from server".to_string())?;
    Ok(parse_sessions(&s, v.as_array().map(Vec::as_slice).unwrap_or(&[])))
}

/// `toggle`, `play`, `pause`, `next`, `previous`, `stop`, `seek` (needs `position_ms`) or `volume` (0–100 in `position_ms`).
pub async fn control(session_id: &str, action: &str, position_ms: Option<i64>) -> Result<(), String> {
    let s = super::require_session()?;
    let http = super::http();
    let sid = session_id;
    match action {
        "toggle" => client::raw_post(http, &s, &format!("Sessions/{sid}/Playing/PlayPause"), &[], None).await,
        "play" => client::raw_post(http, &s, &format!("Sessions/{sid}/Playing/Unpause"), &[], None).await,
        "pause" => client::raw_post(http, &s, &format!("Sessions/{sid}/Playing/Pause"), &[], None).await,
        "next" => client::raw_post(http, &s, &format!("Sessions/{sid}/Playing/NextTrack"), &[], None).await,
        "previous" => client::raw_post(http, &s, &format!("Sessions/{sid}/Playing/PreviousTrack"), &[], None).await,
        "stop" => client::raw_post(http, &s, &format!("Sessions/{sid}/Playing/Stop"), &[], None).await,
        "seek" => {
            let ticks = position_ms.unwrap_or(0).max(0) * 10_000;
            client::raw_post(
                http,
                &s,
                &format!("Sessions/{sid}/Playing/Seek"),
                &[("seekPositionTicks", ticks.to_string())],
                None,
            )
            .await
        }
        "volume" => {
            let body = json!({ "Name": "SetVolume", "Arguments": { "Volume": position_ms.unwrap_or(100).clamp(0, 100).to_string() } });
            client::raw_post(http, &s, &format!("Sessions/{sid}/Command"), &[], Some(body)).await
        }
        _ => return Err("Unknown action".into()),
    }
    .map(|_| ())
}

/// Starts songs on another device. `mode`: `PlayNow`, `PlayNext` or `PlayLast`.
pub async fn play_on(
    session_id: &str,
    item_ids: &[String],
    start_index: i32,
    position_ms: i64,
    mode: &str,
) -> Result<(), String> {
    let s = super::require_session()?;
    let ids: Vec<&str> = item_ids.iter().map(|i| super::plain_id(i)).take(300).collect();
    if ids.is_empty() {
        return Err("Nothing to play".into());
    }
    let q = vec![
        ("playCommand", mode.to_string()),
        ("itemIds", ids.join(",")),
        ("startIndex", start_index.max(0).to_string()),
        ("startPositionTicks", (position_ms.max(0) * 10_000).to_string()),
    ];
    client::raw_post(super::http(), &s, &format!("Sessions/{session_id}/Playing"), &q, None).await.map(|_| ())
}

/// Tells the server what this desktop is playing (`start`, `progress`, `stop`).
pub async fn report(kind: &str, item_id: &str, position_ms: i64, paused: bool, queue_ids: &[String]) -> Result<(), String> {
    let s = super::require_session()?;
    let path = match kind {
        "start" => "Sessions/Playing",
        "stop" => "Sessions/Playing/Stopped",
        _ => "Sessions/Playing/Progress",
    };
    let id = super::plain_id(item_id);
    // The whole queue in order (capped), so other devices can show and control it.
    let queue: Vec<Value> = queue_ids
        .iter()
        .take(300)
        .enumerate()
        .map(|(i, q)| {
            let q = super::plain_id(q);
            json!({ "Id": q, "PlaylistItemId": format!("{i}-{q}") })
        })
        .collect();
    let ps = PLAY_SESSION.get_or_init(|| uuid::Uuid::new_v4().to_string());
    let body = json!({
        "ItemId": id,
        "MediaSourceId": id,
        "PositionTicks": position_ms.max(0) * 10_000,
        "IsPaused": paused,
        "CanSeek": true,
        "PlayMethod": "DirectPlay",
        "PlaySessionId": ps,
        "QueueableMediaTypes": ["Audio"],
        "NowPlayingQueue": queue,
    });
    client::raw_post(super::http(), &s, path, &[], Some(body)).await.map(|_| ())
}

/// Songs by id, in the order asked for.
pub async fn tracks_by_ids(ids: &[String]) -> Result<Vec<JfTrackDto>, String> {
    let s = super::require_session()?;
    let plain: Vec<String> = ids.iter().map(|i| super::plain_id(i).to_string()).collect();
    if plain.is_empty() {
        return Ok(vec![]);
    }
    let r = client::items_by_ids(super::http(), &s, &plain).await?;
    let mut out: Vec<JfTrackDto> = Vec::with_capacity(plain.len());
    for id in &plain {
        let key = id.replace('-', "").to_lowercase();
        if let Some(i) = r.items.iter().find(|i| i.id.replace('-', "").to_lowercase() == key) {
            out.push(super::track_dto(&s, i));
        }
    }
    Ok(out)
}

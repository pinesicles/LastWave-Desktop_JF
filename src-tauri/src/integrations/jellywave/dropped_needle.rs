//! DroppedNeedle (the music request app, formerly MusicSeerr) over its v3 API: search the catalogue,
//! request albums and follow their progress. Signs in once with username and password to get a bearer token
//! and signs in again by itself when it expires. Credentials live in the OS keyring.

use std::sync::RwLock;

use base64::Engine;
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{norm, str_of};
use crate::storage::secure_store::SecureStore;

const KEY_CFG: &str = "dropped_needle";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct DnConfig {
    url: String,
    user: String,
    password: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    role: String,
}

static CFG: RwLock<Option<DnConfig>> = RwLock::new(None);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DnStatus {
    pub url: String,
    pub user: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DnAlbum {
    pub mbid: String,
    pub title: String,
    pub artist: String,
    pub year: Option<i32>,
    pub in_library: bool,
    pub requested: bool,
    /// Path or URL on the server; fetch it with `cover()` because it needs the sign-in.
    pub cover_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DnShelf {
    pub title: String,
    pub albums: Vec<DnAlbum>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DnRequest {
    pub mbid: String,
    pub title: String,
    pub artist: String,
    pub status: String,
    pub status_label: String,
    pub progress: Option<f32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DnPlaylist {
    pub id: String,
    pub name: String,
}

enum RawErr {
    Unauthorized,
    Msg(String),
}

pub fn init(secure: &SecureStore) {
    if let Some(cfg) = secure.read(KEY_CFG).and_then(|r| serde_json::from_str::<DnConfig>(&r).ok()) {
        if let Ok(mut g) = CFG.write() {
            *g = Some(cfg);
        }
    }
}

fn cfg() -> Option<DnConfig> {
    CFG.read().ok().and_then(|g| g.clone())
}

fn store(secure: &SecureStore, c: Option<DnConfig>) {
    match &c {
        Some(c) => {
            if let Ok(j) = serde_json::to_string(c) {
                secure.write(KEY_CFG, Some(&j));
            }
        }
        None => secure.delete(KEY_CFG),
    }
    if let Ok(mut g) = CFG.write() {
        *g = c;
    }
}

pub fn status() -> Option<DnStatus> {
    cfg().map(|c| DnStatus { url: c.url, user: c.user, role: c.role })
}

pub fn disconnect(secure: &SecureStore) {
    store(secure, None);
}

async fn raw(
    http: &Client,
    method: Method,
    base: &str,
    path: &str,
    body: Option<&Value>,
    token: Option<&str>,
) -> Result<String, RawErr> {
    let mut req = http.request(method, format!("{base}{path}")).header("Accept", "application/json");
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    if let Some(b) = body {
        req = req.json(b);
    }
    let resp = req
        .send()
        .await
        .map_err(|_| RawErr::Msg("Couldn't reach the request server".into()))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if status.as_u16() == 401 && token.is_some() {
        return Err(RawErr::Unauthorized);
    }
    if !status.is_success() {
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| str_of(e, "message")));
        return Err(RawErr::Msg(msg.unwrap_or_else(|| format!("Server said {}", status.as_u16()))));
    }
    Ok(text)
}

async fn login(http: &Client, c: &DnConfig) -> Result<(String, String), String> {
    let body = json!({ "username": c.user, "password": c.password, "transport": "bearer" });
    let text = raw(http, Method::POST, &c.url, "/api/v3/auth/login", Some(&body), None)
        .await
        .map_err(|e| match e {
            RawErr::Msg(m) => m,
            RawErr::Unauthorized => "Login rejected".to_string(),
        })?;
    let v: Value = serde_json::from_str(&text).map_err(|_| "Unexpected login response".to_string())?;
    let token = str_of(&v, "token").ok_or_else(|| "The server didn't return a sign-in token".to_string())?;
    let role = v.get("user").and_then(|u| str_of(u, "role")).unwrap_or_default();
    Ok((token, role))
}

/// Signs in and saves the details.
pub async fn connect(http: &Client, secure: &SecureStore, raw_url: &str, user: &str, password: &str) -> Result<DnStatus, String> {
    let mut url = raw_url.trim().trim_end_matches('/').to_string();
    if !url.starts_with("http") {
        url = format!("http://{url}");
    }
    reqwest::Url::parse(&url).map_err(|_| "That doesn't look like a web address".to_string())?;
    let mut c = DnConfig { url, user: user.trim().to_string(), password: password.to_string(), token: None, role: String::new() };
    let (token, role) = login(http, &c).await?;
    c.token = Some(token);
    c.role = role;
    let st = DnStatus { url: c.url.clone(), user: c.user.clone(), role: c.role.clone() };
    store(secure, Some(c));
    Ok(st)
}

async fn call(http: &Client, secure: &SecureStore, method: Method, path: &str, body: Option<Value>) -> Result<String, String> {
    let mut c = cfg().ok_or_else(|| "Connect to your request server first".to_string())?;
    if c.token.as_deref().map_or(true, str::is_empty) {
        let (t, r) = login(http, &c).await?;
        c.token = Some(t);
        c.role = r;
        store(secure, Some(c.clone()));
    }
    let first = raw(http, method.clone(), &c.url, path, body.as_ref(), c.token.as_deref()).await;
    match first {
        Ok(t) => Ok(t),
        Err(RawErr::Msg(m)) => Err(m),
        Err(RawErr::Unauthorized) => {
            let (t, r) = login(http, &c).await?;
            c.token = Some(t);
            c.role = r;
            store(secure, Some(c.clone()));
            raw(http, method, &c.url, path, body.as_ref(), c.token.as_deref())
                .await
                .map_err(|e| match e {
                    RawErr::Msg(m) => m,
                    RawErr::Unauthorized => "Login rejected".to_string(),
                })
        }
    }
}

fn year_of(o: &Value) -> Option<i32> {
    o.get("year").and_then(Value::as_i64).map(|y| y as i32)
}

/// Albums matching `query`; flags the ones already in the library or already requested.
pub async fn search_albums(http: &Client, secure: &SecureStore, query: &str) -> Result<Vec<DnAlbum>, String> {
    let q: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let text = call(
        http,
        secure,
        Method::GET,
        &format!("/api/v3/search?q={q}&limit_albums=8&limit_artists=0&limit_tracks=0"),
        None,
    )
    .await?;
    let v: Value = serde_json::from_str(&text).map_err(|_| "Unexpected response".to_string())?;
    Ok(v.get("albums")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|o| {
                    let mbid = str_of(o, "musicbrainz_id").or_else(|| str_of(o, "id"))?;
                    Some(DnAlbum {
                        mbid,
                        title: str_of(o, "title").unwrap_or_default(),
                        artist: str_of(o, "artist").unwrap_or_default(),
                        year: year_of(o),
                        in_library: o.get("in_library").and_then(Value::as_bool).unwrap_or(false),
                        requested: o.get("requested").and_then(Value::as_bool).unwrap_or(false),
                        cover_url: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

/// The albums on DroppedNeedle's Discover page that you don't have yet, under their shelf titles.
pub async fn discover(http: &Client, secure: &SecureStore) -> Result<Vec<DnShelf>, String> {
    let text = call(http, secure, Method::GET, "/api/v3/discover", None).await?;
    let v: Value = serde_json::from_str(&text).map_err(|_| "Unexpected response".to_string())?;
    let mut out: Vec<DnShelf> = Vec::new();

    fn add_shelf(out: &mut Vec<DnShelf>, title: &str, shelf: Option<&Value>) {
        let Some(items) = shelf.and_then(|s| s.get("items")).and_then(Value::as_array) else { return };
        let albums: Vec<DnAlbum> = items
            .iter()
            .filter_map(|o| {
                if o.get("kind").and_then(Value::as_str) != Some("album") {
                    return None;
                }
                if o.get("in_library").and_then(Value::as_bool).unwrap_or(false) {
                    return None;
                }
                let mbid = str_of(o, "musicbrainz_id")?;
                Some(DnAlbum {
                    mbid,
                    title: str_of(o, "title").unwrap_or_default(),
                    artist: str_of(o, "artist_name").unwrap_or_default(),
                    year: year_of(o),
                    in_library: false,
                    requested: o.get("requested").and_then(Value::as_bool).unwrap_or(false),
                    cover_url: str_of(o, "cover_url"),
                })
            })
            .collect();
        if albums.len() >= 3 {
            out.push(DnShelf {
                title: if title.is_empty() { "Discover".into() } else { title.into() },
                albums: albums.into_iter().take(15).collect(),
            });
        }
    }

    let Some(sections) = v.get("sections").and_then(Value::as_array) else { return Ok(out) };
    for s in sections {
        let Some(content) = s.get("content") else { continue };
        match content.get("shape").and_then(Value::as_str).unwrap_or("") {
            "shelf" => {
                if let Some(sh) = content.get("shelf") {
                    add_shelf(&mut out, &str_of(sh, "title").unwrap_or_default(), Some(sh));
                }
            }
            "shelves" => {
                for sh in content.get("shelves").and_then(Value::as_array).into_iter().flatten() {
                    add_shelf(&mut out, &str_of(sh, "title").unwrap_or_default(), Some(sh));
                }
            }
            "because" => {
                for e in content.get("entries").and_then(Value::as_array).into_iter().flatten() {
                    let seed = str_of(e, "seed_artist").unwrap_or_default();
                    add_shelf(&mut out, &format!("Because you listen to {seed}"), e.get("section"));
                }
            }
            _ => {}
        }
    }
    out.truncate(4);
    Ok(out)
}

/// Returns the new request status, e.g. "queued" or "awaiting_approval".
pub async fn request_album(http: &Client, secure: &SecureStore, mbid: &str, title: &str, artist: &str, year: Option<i32>) -> Result<String, String> {
    let mut body = json!({ "musicbrainz_id": mbid, "album": title, "artist": artist });
    if let (Some(y), Some(o)) = (year, body.as_object_mut()) {
        o.insert("year".into(), json!(y));
    }
    let text = call(http, secure, Method::POST, "/api/v3/requests/albums", Some(body)).await?;
    Ok(serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| str_of(&v, "status"))
        .unwrap_or_default())
}

pub fn status_label(status: &str) -> String {
    match status {
        "pending" | "queued" => "Queued".into(),
        "downloading" => "Downloading".into(),
        "awaiting_approval" => "Waiting for approval".into(),
        "imported" => "Added to library".into(),
        "incomplete" => "Partly found".into(),
        "failed" => "Failed".into(),
        "rejected" => "Rejected".into(),
        "cancelled" | "cancelling" => "Cancelled".into(),
        other => {
            let s = other.replace('_', " ");
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// Live requests first, then recent history.
pub async fn my_requests(http: &Client, secure: &SecureStore) -> Result<Vec<DnRequest>, String> {
    fn parse(text: &str) -> Vec<DnRequest> {
        serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| v.get("items").and_then(Value::as_array).cloned())
            .map(|arr| {
                arr.iter()
                    .map(|o| {
                        let status = str_of(o, "status").unwrap_or_default();
                        DnRequest {
                            mbid: str_of(o, "musicbrainz_id").unwrap_or_default(),
                            title: str_of(o, "album_title").unwrap_or_default(),
                            artist: str_of(o, "artist_name").unwrap_or_default(),
                            status_label: status_label(&status),
                            status,
                            progress: o.get("progress").and_then(Value::as_f64).map(|p| p as f32),
                            error: str_of(o, "error_message"),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    let active = parse(&call(http, secure, Method::GET, "/api/v3/requests/active", None).await?);
    let history = parse(&call(http, secure, Method::GET, "/api/v3/requests/history?page_size=25", None).await?);
    let seen: std::collections::HashSet<String> = active.iter().map(|r| r.mbid.clone()).collect();
    let mut out = active;
    out.extend(history.into_iter().filter(|r| !seen.contains(&r.mbid)));
    Ok(out)
}

fn rows(text: &str) -> Vec<Value> {
    let t = text.trim();
    match serde_json::from_str::<Value>(t) {
        Ok(Value::Array(a)) => a,
        Ok(v) => v
            .get("items")
            .or_else(|| v.get("tracks"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Stars a song on the request server. It stores favourites against its own ids, so this finds the album from a
/// MusicBrainz id, then the song by title. Best effort: `false` when anything doesn't match.
pub async fn set_track_favorite(
    http: &Client,
    secure: &SecureStore,
    album_mbids: &[String],
    title: &str,
    favorited: bool,
) -> bool {
    let want = norm(title);
    for mbid in album_mbids.iter().filter(|m| !m.trim().is_empty()) {
        let Ok(text) = call(http, secure, Method::GET, &format!("/api/v3/library/albums/match/{mbid}"), None).await else {
            continue;
        };
        let Ok(a) = serde_json::from_str::<Value>(&text) else { continue };
        let album_id = str_of(&a, "id")
            .or_else(|| a.get("album").and_then(|x| str_of(x, "id")))
            .unwrap_or_default();
        if album_id.is_empty() {
            continue;
        }
        let Ok(tracks) = call(http, secure, Method::GET, &format!("/api/v3/library/albums/{album_id}/tracks"), None).await else {
            continue;
        };
        let Some(id) = rows(&tracks)
            .iter()
            .find(|t| norm(&str_of(t, "title").unwrap_or_default()) == want)
            .and_then(|t| str_of(t, "id"))
        else {
            continue;
        };
        let body = json!({ "favorited": favorited, "name": title });
        if call(http, secure, Method::PUT, &format!("/api/v3/favorites/track/{id}"), Some(body)).await.is_ok() {
            return true;
        }
    }
    false
}

pub async fn playlists(http: &Client, secure: &SecureStore) -> Result<Vec<DnPlaylist>, String> {
    let text = call(http, secure, Method::GET, "/api/v3/playlists", None).await?;
    Ok(rows(&text)
        .iter()
        .filter(|p| p.get("is_owner").and_then(Value::as_bool).unwrap_or(true))
        .filter_map(|p| {
            Some(DnPlaylist { id: str_of(p, "id")?, name: str_of(p, "name").unwrap_or_default() })
        })
        .collect())
}

/// A cover image from the server as a `data:` URL (the images need the same sign-in as the API, which an `<img>` can't send).
pub async fn cover(http: &Client, secure: &SecureStore, path_or_url: &str) -> Result<String, String> {
    let c = cfg().ok_or_else(|| "Connect to your request server first".to_string())?;
    let url = if path_or_url.starts_with("http") {
        path_or_url.to_string()
    } else if path_or_url.starts_with('/') {
        format!("{}{}", c.url, path_or_url)
    } else {
        format!("{}/{}", c.url, path_or_url)
    };
    // Only ever send the sign-in to the configured server.
    let same_host = reqwest::Url::parse(&url).ok().zip(reqwest::Url::parse(&c.url).ok()).is_some_and(|(a, b)| a.host_str() == b.host_str());
    let mut req = http.get(&url);
    if same_host {
        if let Some(t) = c.token.as_deref() {
            req = req.bearer_auth(t);
        }
    }
    let _ = secure; // token refresh happens on the next API call
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("Cover returned {}", resp.status().as_u16()));
    }
    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Saves details restored from the account blob without signing in again (the token is re-fetched on first use
/// if the saved one has expired).
pub fn import(secure: &SecureStore, url: &str, user: &str, password: &str, token: Option<String>, role: &str) {
    store(
        secure,
        Some(DnConfig {
            url: url.trim().trim_end_matches('/').to_string(),
            user: user.to_string(),
            password: password.to_string(),
            token,
            role: role.to_string(),
        }),
    );
}

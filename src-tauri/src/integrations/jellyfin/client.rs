//! Thin Jellyfin REST client (no SDK): just the calls a music app needs.
//! Mirrors `JellyfinApi.kt` from the JellyWave Android app so both clients speak to the server the same way.

use std::time::Duration;

use reqwest::{Client, RequestBuilder, Url};

use super::models::*;

pub const CLIENT_NAME: &str = "JellyWave Desktop";
pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const ITEM_FIELDS: &str = "MediaSources,ProviderIds,ChildCount,Genres";

/// "192.168.1.5:8096/" -> "http://192.168.1.5:8096". A typed scheme is kept.
pub fn normalize_server_url(input: &str) -> String {
    let s = input.trim().trim_end_matches('/').to_string();
    if s.is_empty() {
        return s;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        s
    } else {
        format!("http://{s}")
    }
}

pub fn auth_header(device_id: &str, token: Option<&str>) -> String {
    let mut h = format!(
        "MediaBrowser Client=\"{CLIENT_NAME}\", Device=\"Desktop\", DeviceId=\"{device_id}\", Version=\"{CLIENT_VERSION}\""
    );
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        h.push_str(&format!(", Token=\"{t}\""));
    }
    h
}

fn url(base: &str, segments: &[&str]) -> Result<Url, String> {
    let mut u = Url::parse(base).map_err(|_| "Not a valid server address".to_string())?;
    {
        let mut p = u
            .path_segments_mut()
            .map_err(|_| "Not a valid server address".to_string())?;
        p.pop_if_empty();
        p.extend(segments);
    }
    Ok(u)
}

fn with_query(mut u: Url, q: &[(&str, String)]) -> Url {
    {
        let mut pairs = u.query_pairs_mut();
        for (k, v) in q {
            pairs.append_pair(k, v);
        }
    }
    u
}

pub fn build_http() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(format!("{CLIENT_NAME}/{CLIENT_VERSION}"))
        .build()
        .unwrap_or_else(|_| Client::new())
}

async fn execute(req: RequestBuilder) -> Result<String, String> {
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Couldn't reach the server: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 => "Login rejected (wrong username or password?)".to_string(),
            403 => "Access denied by the server".to_string(),
            404 => "Not found on the server".to_string(),
            code => format!("Server returned HTTP {code}"),
        });
    }
    Ok(body)
}

fn authed(http: &Client, s: &JfSession, method: reqwest::Method, u: Url) -> RequestBuilder {
    http.request(method, u)
        .header("Authorization", auth_header(&s.device_id, Some(&s.token)))
}

fn parse_items(body: &str) -> Result<RawItemsResult, String> {
    serde_json::from_str(body).map_err(|_| "Unexpected response from server".to_string())
}

async fn get_items(http: &Client, s: &JfSession, u: Url) -> Result<RawItemsResult, String> {
    let body = execute(authed(http, s, reqwest::Method::GET, u)).await?;
    parse_items(&body)
}

fn user_q(s: &JfSession) -> (&'static str, String) {
    ("userId", s.user_id.clone())
}

// ---- login --------------------------------------------------------------------

pub async fn public_info(http: &Client, server_url: &str) -> Result<RawPublicInfo, String> {
    let u = url(server_url, &["System", "Info", "Public"])?;
    let body = execute(http.get(u)).await?;
    let info: RawPublicInfo = serde_json::from_str(&body)
        .map_err(|_| "That doesn't look like a Jellyfin server".to_string())?;
    Ok(info)
}

pub async fn authenticate(
    http: &Client,
    server_url: &str,
    username: &str,
    password: &str,
    device_id: &str,
) -> Result<RawAuthResult, String> {
    let u = url(server_url, &["Users", "AuthenticateByName"])?;
    let body = execute(
        http.post(u)
            .header("Authorization", auth_header(device_id, None))
            .json(&serde_json::json!({ "Username": username, "Pw": password })),
    )
    .await?;
    serde_json::from_str(&body).map_err(|_| "Unexpected login response".to_string())
}

/// Finds Jellyfin servers on the local network (UDP broadcast on port 7359).
pub async fn discover(wait: Duration) -> Vec<JfServerInfo> {
    use tokio::net::UdpSocket;
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0").await else {
        return Vec::new();
    };
    if sock.set_broadcast(true).is_err() {
        return Vec::new();
    }
    let _ = sock.send_to(b"who is JellyfinServer?", "255.255.255.255:7359").await;
    let mut found: Vec<JfServerInfo> = Vec::new();
    let deadline = tokio::time::Instant::now() + wait;
    let mut buf = vec![0u8; 2048];
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, _))) => {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) {
                    let addr = v.get("Address").and_then(|a| a.as_str()).unwrap_or("").to_string();
                    if addr.is_empty() || found.iter().any(|f| f.server_url == addr) {
                        continue;
                    }
                    found.push(JfServerInfo {
                        server_url: addr,
                        server_name: v.get("Name").and_then(|a| a.as_str()).unwrap_or("Jellyfin").to_string(),
                        version: String::new(),
                        id: v.get("Id").and_then(|a| a.as_str()).unwrap_or("").to_string(),
                    });
                }
            }
            _ => break,
        }
    }
    found
}

// ---- library --------------------------------------------------------------------

pub async fn albums(
    http: &Client,
    s: &JfSession,
    start: i32,
    limit: i32,
    favorites_only: bool,
    sort_by: &str,
    sort_order: &str,
) -> Result<RawItemsResult, String> {
    let mut q = vec![
        user_q(s),
        ("includeItemTypes", "MusicAlbum".into()),
        ("recursive", "true".into()),
        ("sortBy", sort_by.into()),
        ("sortOrder", sort_order.into()),
        ("fields", "ChildCount,ProviderIds,Genres".into()),
        ("startIndex", start.to_string()),
        ("limit", limit.to_string()),
        ("enableTotalRecordCount", "true".into()),
    ];
    if favorites_only {
        q.push(("isFavorite", "true".into()));
    }
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn album_artists(
    http: &Client,
    s: &JfSession,
    start: i32,
    limit: i32,
    favorites_only: bool,
) -> Result<RawItemsResult, String> {
    let mut q = vec![
        user_q(s),
        ("sortBy", "SortName".into()),
        ("sortOrder", "Ascending".into()),
        ("startIndex", start.to_string()),
        ("limit", limit.to_string()),
        ("enableTotalRecordCount", "true".into()),
    ];
    if favorites_only {
        q.push(("isFavorite", "true".into()));
    }
    get_items(http, s, with_query(url(&s.server_url, &["Artists", "AlbumArtists"])?, &q)).await
}

pub async fn artist_albums(http: &Client, s: &JfSession, artist_id: &str) -> Result<RawItemsResult, String> {
    let q = vec![
        user_q(s),
        ("albumArtistIds", artist_id.into()),
        ("includeItemTypes", "MusicAlbum".into()),
        ("recursive", "true".into()),
        ("sortBy", "ProductionYear,SortName".into()),
        ("sortOrder", "Descending".into()),
        ("fields", "ChildCount,Genres".into()),
    ];
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn artist_songs(http: &Client, s: &JfSession, artist_id: &str, limit: i32) -> Result<RawItemsResult, String> {
    let q = vec![
        user_q(s),
        ("artistIds", artist_id.into()),
        ("includeItemTypes", "Audio".into()),
        ("recursive", "true".into()),
        ("sortBy", "PlayCount,SortName".into()),
        ("sortOrder", "Descending".into()),
        ("fields", ITEM_FIELDS.into()),
        ("limit", limit.to_string()),
    ];
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn album_tracks(http: &Client, s: &JfSession, album_id: &str) -> Result<RawItemsResult, String> {
    let q = vec![
        user_q(s),
        ("parentId", album_id.into()),
        ("includeItemTypes", "Audio".into()),
        ("sortBy", "ParentIndexNumber,IndexNumber,SortName".into()),
        ("fields", ITEM_FIELDS.into()),
    ];
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn items_by_ids(http: &Client, s: &JfSession, ids: &[String]) -> Result<RawItemsResult, String> {
    let q = vec![
        user_q(s),
        ("ids", ids.join(",")),
        ("fields", ITEM_FIELDS.into()),
    ];
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn playlists(http: &Client, s: &JfSession) -> Result<RawItemsResult, String> {
    let q = vec![
        user_q(s),
        ("includeItemTypes", "Playlist".into()),
        ("recursive", "true".into()),
        ("sortBy", "SortName".into()),
        ("fields", "ChildCount".into()),
    ];
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn playlist_tracks(http: &Client, s: &JfSession, playlist_id: &str) -> Result<RawItemsResult, String> {
    let q = vec![user_q(s), ("fields", ITEM_FIELDS.into())];
    get_items(http, s, with_query(url(&s.server_url, &["Playlists", playlist_id, "Items"])?, &q)).await
}

pub async fn tracks(
    http: &Client,
    s: &JfSession,
    start: i32,
    limit: i32,
    sort_by: &str,
    favorites_only: bool,
) -> Result<RawItemsResult, String> {
    let mut q = vec![
        user_q(s),
        ("includeItemTypes", "Audio".into()),
        ("recursive", "true".into()),
        ("sortBy", sort_by.into()),
        ("fields", ITEM_FIELDS.into()),
        ("startIndex", start.to_string()),
        ("limit", limit.to_string()),
        ("enableTotalRecordCount", "true".into()),
    ];
    if favorites_only {
        q.push(("isFavorite", "true".into()));
    }
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn search(http: &Client, s: &JfSession, term: &str, limit: i32) -> Result<RawItemsResult, String> {
    let q = vec![
        user_q(s),
        ("searchTerm", term.into()),
        ("includeItemTypes", "Audio,MusicAlbum,MusicArtist".into()),
        ("recursive", "true".into()),
        ("fields", ITEM_FIELDS.into()),
        ("limit", limit.to_string()),
    ];
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn genre_names(http: &Client, s: &JfSession) -> Result<Vec<String>, String> {
    let q = vec![user_q(s), ("limit", "500".into())];
    let r = get_items(http, s, with_query(url(&s.server_url, &["MusicGenres"])?, &q)).await?;
    Ok(r.items.into_iter().filter_map(|i| i.name).collect())
}

/// Random songs, optionally from certain genres or only favourites (radios / DJ build on this).
pub async fn random_songs(
    http: &Client,
    s: &JfSession,
    genres: &[String],
    limit: i32,
    favorites_only: bool,
) -> Result<RawItemsResult, String> {
    let mut q = vec![
        user_q(s),
        ("includeItemTypes", "Audio".into()),
        ("recursive", "true".into()),
        ("sortBy", "Random".into()),
        ("fields", ITEM_FIELDS.into()),
        ("limit", limit.to_string()),
    ];
    if !genres.is_empty() {
        q.push(("genres", genres.join("|")));
    }
    if favorites_only {
        q.push(("filters", "IsFavorite".into()));
    }
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

/// `kind` is "Albums" or "Artists".
/// What the DJ asks the library for: random songs filtered by genre, year, artist, favourites or never-played.
#[derive(Default, Clone)]
pub struct DjQuery {
    pub genres: Vec<String>,
    pub years: Vec<i32>,
    pub artist_ids: Vec<String>,
    pub favourites_only: bool,
    pub unplayed_only: bool,
    pub limit: i32,
}

pub async fn dj_songs(http: &Client, s: &JfSession, d: &DjQuery) -> Result<RawItemsResult, String> {
    let mut q = vec![
        user_q(s),
        ("includeItemTypes", "Audio".into()),
        ("recursive", "true".into()),
        ("sortBy", "Random".into()),
        ("fields", ITEM_FIELDS.into()),
        ("limit", d.limit.max(1).to_string()),
    ];
    if !d.genres.is_empty() {
        q.push(("genres", d.genres.join("|")));
    }
    if !d.years.is_empty() {
        q.push(("years", d.years.iter().map(i32::to_string).collect::<Vec<_>>().join(",")));
    }
    if !d.artist_ids.is_empty() {
        q.push(("artistIds", d.artist_ids.join(",")));
    }
    let mut filters = Vec::new();
    if d.favourites_only {
        filters.push("IsFavorite");
    }
    if d.unplayed_only {
        filters.push("IsUnplayed");
    }
    if !filters.is_empty() {
        q.push(("filters", filters.join(",")));
    }
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

pub async fn search_songs(http: &Client, s: &JfSession, term: &str, limit: i32) -> Result<RawItemsResult, String> {
    let q = vec![
        user_q(s),
        ("searchTerm", term.into()),
        ("includeItemTypes", "Audio".into()),
        ("recursive", "true".into()),
        ("fields", ITEM_FIELDS.into()),
        ("limit", limit.to_string()),
    ];
    get_items(http, s, with_query(url(&s.server_url, &["Items"])?, &q)).await
}

/// The best-matching artist for a name, if the library has one.
pub async fn find_artist(http: &Client, s: &JfSession, name: &str) -> Result<Option<RawItem>, String> {
    let q = vec![user_q(s), ("searchTerm", name.into()), ("limit", "5".into())];
    let r = get_items(http, s, with_query(url(&s.server_url, &["Artists"])?, &q)).await?;
    let want = name.to_lowercase();
    let mut items = r.items;
    let exact = items.iter().position(|i| i.name.as_deref().map(|n| n.to_lowercase() == want).unwrap_or(false));
    Ok(match exact {
        Some(i) => Some(items.swap_remove(i)),
        None => items.into_iter().next(),
    })
}

pub async fn similar(http: &Client, s: &JfSession, kind: &str, id: &str, limit: i32) -> Result<RawItemsResult, String> {
    let q = vec![user_q(s), ("limit", limit.to_string())];
    get_items(http, s, with_query(url(&s.server_url, &[kind, id, "Similar"])?, &q)).await
}

pub async fn item(http: &Client, s: &JfSession, item_id: &str) -> Result<RawItem, String> {
    let u = url(&s.server_url, &["Users", &s.user_id, "Items", item_id])?;
    let body = execute(authed(http, s, reqwest::Method::GET, u)).await?;
    serde_json::from_str(&body).map_err(|_| "Unexpected response from server".to_string())
}

/// Raw item JSON including People (composer, lyricist, producer… as tagged in the file).
pub async fn item_with_people_json(http: &Client, s: &JfSession, item_id: &str) -> Result<String, String> {
    let u = with_query(
        url(&s.server_url, &["Users", &s.user_id, "Items", item_id])?,
        &[("fields", "People".to_string())],
    );
    execute(authed(http, s, reqwest::Method::GET, u)).await
}

/// Raw JSON from `/Audio/{id}/Lyrics` (Jellyfin 10.9+). Errors with "Not found" when there are none.
pub async fn lyrics_json(http: &Client, s: &JfSession, item_id: &str) -> Result<String, String> {
    let u = url(&s.server_url, &["Audio", item_id, "Lyrics"])?;
    execute(authed(http, s, reqwest::Method::GET, u)).await
}

/// Favourites live on the server, so they follow you across devices.
pub async fn set_favorite(http: &Client, s: &JfSession, item_id: &str, favorite: bool) -> Result<(), String> {
    let u = url(&s.server_url, &["Users", &s.user_id, "FavoriteItems", item_id])?;
    let method = if favorite { reqwest::Method::POST } else { reqwest::Method::DELETE };
    execute(authed(http, s, method, u)).await.map(|_| ())
}

// ---- playlist editing -------------------------------------------------------------

pub async fn create_playlist(http: &Client, s: &JfSession, name: &str, item_ids: &[String]) -> Result<String, String> {
    let u = url(&s.server_url, &["Playlists"])?;
    let body = execute(
        authed(http, s, reqwest::Method::POST, u).json(&serde_json::json!({
            "Name": name,
            "UserId": s.user_id,
            "MediaType": "Audio",
            "Ids": item_ids,
        })),
    )
    .await?;
    serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("Id").and_then(|i| i.as_str()).map(str::to_string))
        .ok_or_else(|| "The server didn't return the new playlist".to_string())
}

pub async fn add_to_playlist(http: &Client, s: &JfSession, playlist_id: &str, item_ids: &[String]) -> Result<(), String> {
    for chunk in item_ids.chunks(50) {
        let u = with_query(
            url(&s.server_url, &["Playlists", playlist_id, "Items"])?,
            &[("ids", chunk.join(",")), ("userId", s.user_id.clone())],
        );
        execute(authed(http, s, reqwest::Method::POST, u)).await?;
    }
    Ok(())
}

/// `entry_ids` are playlist entry ids (a song added twice has two), not song ids.
pub async fn remove_from_playlist(http: &Client, s: &JfSession, playlist_id: &str, entry_ids: &[String]) -> Result<(), String> {
    let u = with_query(
        url(&s.server_url, &["Playlists", playlist_id, "Items"])?,
        &[("entryIds", entry_ids.join(","))],
    );
    execute(authed(http, s, reqwest::Method::DELETE, u)).await.map(|_| ())
}

pub async fn move_playlist_item(
    http: &Client,
    s: &JfSession,
    playlist_id: &str,
    entry_id: &str,
    new_index: i32,
) -> Result<(), String> {
    let idx = new_index.to_string();
    let u = url(&s.server_url, &["Playlists", playlist_id, "Items", entry_id, "Move", &idx])?;
    execute(authed(http, s, reqwest::Method::POST, u)).await.map(|_| ())
}

/// Newer servers have a dedicated playlist update call; older ones only accept a full item update.
pub async fn rename_playlist(http: &Client, s: &JfSession, playlist_id: &str, name: &str) -> Result<(), String> {
    let u = url(&s.server_url, &["Playlists", playlist_id])?;
    let first = execute(authed(http, s, reqwest::Method::POST, u).json(&serde_json::json!({ "Name": name }))).await;
    match first {
        Ok(_) => Ok(()),
        Err(e) if e.contains("Not found") || e.contains("HTTP 405") => {
            let get_u = url(&s.server_url, &["Users", &s.user_id, "Items", playlist_id])?;
            let body = execute(authed(http, s, reqwest::Method::GET, get_u)).await?;
            let mut v: serde_json::Value =
                serde_json::from_str(&body).map_err(|_| "Unexpected response from server".to_string())?;
            if let Some(o) = v.as_object_mut() {
                o.insert("Name".into(), serde_json::Value::String(name.to_string()));
            }
            let post_u = url(&s.server_url, &["Items", playlist_id])?;
            execute(authed(http, s, reqwest::Method::POST, post_u).json(&v)).await.map(|_| ())
        }
        Err(e) => Err(e),
    }
}

/// Needs delete permission on the server; otherwise the server answers 403.
pub async fn delete_item(http: &Client, s: &JfSession, item_id: &str) -> Result<(), String> {
    let u = url(&s.server_url, &["Items", item_id])?;
    execute(authed(http, s, reqwest::Method::DELETE, u)).await.map(|_| ())
}

/// Asks the server to rescan its libraries. Needs an admin account; callers ignore failures.
pub async fn refresh_library(http: &Client, s: &JfSession) -> Result<(), String> {
    let u = url(&s.server_url, &["Library", "Refresh"])?;
    execute(authed(http, s, reqwest::Method::POST, u)).await.map(|_| ())
}

/// Generic calls for Connect (sessions and remote control). `path` is slash-separated, e.g. "Sessions/Playing".
pub async fn raw_get(http: &Client, s: &JfSession, path: &str, query: &[(&str, String)]) -> Result<String, String> {
    let segs: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let u = with_query(url(&s.server_url, &segs)?, query);
    execute(authed(http, s, reqwest::Method::GET, u)).await
}

pub async fn raw_post(
    http: &Client,
    s: &JfSession,
    path: &str,
    query: &[(&str, String)],
    json: Option<serde_json::Value>,
) -> Result<String, String> {
    let segs: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let u = with_query(url(&s.server_url, &segs)?, query);
    let mut req = authed(http, s, reqwest::Method::POST, u);
    if let Some(j) = json {
        req = req.json(&j);
    }
    execute(req).await
}

// ---- URL builders (no network) ---------------------------------------------------

pub fn image_url(s: &JfSession, item_id: &str, tag: Option<&str>, size: u32) -> String {
    let Ok(u) = url(&s.server_url, &["Items", item_id, "Images", "Primary"]) else {
        return String::new();
    };
    let mut q = vec![
        ("fillWidth", size.to_string()),
        ("fillHeight", size.to_string()),
        ("quality", "90".to_string()),
        ("api_key", s.token.clone()),
    ];
    if let Some(t) = tag.filter(|t| !t.is_empty()) {
        q.push(("tag", t.to_string()));
    }
    with_query(u, &q).to_string()
}

/// The original file, untouched. Supports seeking (range requests).
pub fn original_url(s: &JfSession, item_id: &str) -> String {
    url(&s.server_url, &["Audio", item_id, "stream"])
        .map(|u| {
            with_query(
                u,
                &[
                    ("static", "true".to_string()),
                    ("deviceId", s.device_id.clone()),
                    ("api_key", s.token.clone()),
                ],
            )
            .to_string()
        })
        .unwrap_or_default()
}

/// What "download" fetches: the original file.
pub fn download_url(s: &JfSession, item_id: &str) -> String {
    url(&s.server_url, &["Items", item_id, "Download"])
        .map(|u| with_query(u, &[("api_key", s.token.clone())]).to_string())
        .unwrap_or_default()
}

/// Server-side transcode to AAC over HLS, capped at `max_kbps`.
pub fn transcoded_hls_url(s: &JfSession, item_id: &str, max_kbps: i32) -> String {
    url(&s.server_url, &["Audio", item_id, "universal"])
        .map(|u| {
            with_query(
                u,
                &[
                    ("userId", s.user_id.clone()),
                    ("deviceId", s.device_id.clone()),
                    ("maxStreamingBitrate", (max_kbps as i64 * 1000).to_string()),
                    ("container", "aac".to_string()),
                    ("audioCodec", "aac".to_string()),
                    ("transcodingContainer", "ts".to_string()),
                    ("transcodingProtocol", "hls".to_string()),
                    ("api_key", s.token.clone()),
                ],
            )
            .to_string()
        })
        .unwrap_or_default()
}

// ---- per-user custom prefs (display preferences) ----------------------------------------
// The same store the Android app uses for the account blob (`jw.acc.*`) and for the songs a playlist
// import couldn't match (`jw.left.<playlistId>`).

fn dp_query(s: &JfSession) -> Vec<(&'static str, String)> {
    vec![("userId", s.user_id.clone()), ("client", "jellywave".to_string())]
}

pub async fn custom_prefs(http: &Client, s: &JfSession) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let body = raw_get(http, s, "DisplayPreferences/jellywave", &dp_query(s)).await?;
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|_| "Unexpected response from server".to_string())?;
    Ok(v.get("CustomPrefs").and_then(|c| c.as_object()).cloned().unwrap_or_default())
}

/// Sets (`Some`) or removes (`None`) entries, leaving every other custom pref alone.
pub async fn update_custom_prefs(
    http: &Client,
    s: &JfSession,
    changes: &[(String, Option<String>)],
) -> Result<(), String> {
    let body = raw_get(http, s, "DisplayPreferences/jellywave", &dp_query(s)).await?;
    let mut v: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "Unexpected response from server".to_string())?;
    let obj = v.as_object_mut().ok_or_else(|| "Unexpected response from server".to_string())?;
    let mut cp = obj
        .get("CustomPrefs")
        .and_then(|c| c.as_object())
        .cloned()
        .unwrap_or_default();
    for (k, val) in changes {
        match val {
            Some(x) => {
                cp.insert(k.clone(), serde_json::Value::String(x.clone()));
            }
            None => {
                cp.remove(k);
            }
        }
    }
    obj.insert("CustomPrefs".into(), serde_json::Value::Object(cp));
    raw_post(http, s, "DisplayPreferences/jellywave", &dp_query(s), Some(v)).await.map(|_| ())
}

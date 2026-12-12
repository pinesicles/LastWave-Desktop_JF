//! IPC for the linked Jellyfin account and its library (JellyWave).

use std::time::Duration;

use tauri::State;

use crate::commands::state::AppState;
use crate::integrations::jellyfin::{self as jf, client, models::*};

type CmdResult<T> = Result<T, String>;

fn clamp_limit(limit: Option<i32>, default: i32) -> i32 {
    limit.unwrap_or(default).clamp(1, 500)
}

fn tracks_page(s: &JfSession, r: RawItemsResult) -> JfPageDto<JfTrackDto> {
    JfPageDto {
        items: r.items.iter().map(|i| jf::track_dto(s, i)).collect(),
        total: r.total_record_count,
        start: r.start_index,
    }
}

#[tauri::command]
pub fn jf_status() -> Option<JfStatus> {
    jf::current().as_ref().map(JfStatus::from)
}

#[tauri::command]
pub async fn jf_discover() -> CmdResult<Vec<JfServerInfo>> {
    Ok(client::discover(Duration::from_millis(1800)).await)
}

/// Checks that `server_url` is a Jellyfin server; returns its name and the normalised address.
#[tauri::command]
pub async fn jf_probe(server_url: String) -> CmdResult<JfServerInfo> {
    let normalized = client::normalize_server_url(&server_url);
    if normalized.is_empty() {
        return Err("Enter the server address".into());
    }
    let info = client::public_info(jf::http(), &normalized).await?;
    Ok(JfServerInfo {
        server_url: normalized,
        server_name: info.server_name,
        version: info.version,
        id: info.id,
    })
}

/// Signs in and links the account. One account at a time; linking again replaces the previous one.
#[tauri::command]
pub async fn jf_login(
    state: State<'_, AppState>,
    server_url: String,
    username: String,
    password: String,
) -> CmdResult<JfStatus> {
    let normalized = client::normalize_server_url(&server_url);
    if normalized.is_empty() || username.trim().is_empty() {
        return Err("Enter the server address and your username".into());
    }
    let http = jf::http();
    let info = client::public_info(http, &normalized).await.ok();
    let device_id = jf::device_id(&state.secure);
    let auth = client::authenticate(http, &normalized, username.trim(), &password, &device_id).await?;
    let session = JfSession {
        server_url: normalized,
        token: auth.access_token,
        user_id: auth.user.id,
        device_id,
        user_name: if auth.user.name.is_empty() { username.trim().to_string() } else { auth.user.name },
        server_name: info.as_ref().map(|i| i.server_name.clone()).unwrap_or_default(),
        server_version: info.map(|i| i.version).unwrap_or_default(),
    };
    jf::save_session(&state.secure, &session);
    Ok(JfStatus::from(&session))
}

#[tauri::command]
pub fn jf_logout(state: State<'_, AppState>) {
    jf::clear_session(&state.secure);
}

#[tauri::command]
pub fn jf_get_max_stream_kbps() -> i32 {
    jf::max_stream_kbps()
}

/// 0 = original quality. Anything lower makes the server transcode (AAC over HLS).
#[tauri::command]
pub fn jf_set_max_stream_kbps(state: State<'_, AppState>, kbps: i32) {
    jf::set_max_stream_kbps(&state.secure, kbps);
}

// ---- library ---------------------------------------------------------------------

#[tauri::command]
pub async fn jf_albums(
    start: Option<i32>,
    limit: Option<i32>,
    favorites_only: Option<bool>,
    sort_by: Option<String>,
    descending: Option<bool>,
) -> CmdResult<JfPageDto<JfAlbumDto>> {
    let s = jf::require_session()?;
    let order = if descending.unwrap_or(false) { "Descending" } else { "Ascending" };
    let r = client::albums(
        jf::http(),
        &s,
        start.unwrap_or(0).max(0),
        clamp_limit(limit, 100),
        favorites_only.unwrap_or(false),
        sort_by.as_deref().unwrap_or("SortName"),
        order,
    )
    .await?;
    Ok(JfPageDto {
        items: r.items.iter().map(|i| jf::album_dto(&s, i)).collect(),
        total: r.total_record_count,
        start: r.start_index,
    })
}

#[tauri::command]
pub async fn jf_artists(
    start: Option<i32>,
    limit: Option<i32>,
    favorites_only: Option<bool>,
) -> CmdResult<JfPageDto<JfArtistDto>> {
    let s = jf::require_session()?;
    let r = client::album_artists(
        jf::http(),
        &s,
        start.unwrap_or(0).max(0),
        clamp_limit(limit, 100),
        favorites_only.unwrap_or(false),
    )
    .await?;
    Ok(JfPageDto {
        items: r.items.iter().map(|i| jf::artist_dto(&s, i)).collect(),
        total: r.total_record_count,
        start: r.start_index,
    })
}

#[tauri::command]
pub async fn jf_artist_albums(artist_id: String) -> CmdResult<Vec<JfAlbumDto>> {
    let s = jf::require_session()?;
    let r = client::artist_albums(jf::http(), &s, jf::plain_id(&artist_id)).await?;
    Ok(r.items.iter().map(|i| jf::album_dto(&s, i)).collect())
}

#[tauri::command]
pub async fn jf_artist_top_songs(artist_id: String, limit: Option<i32>) -> CmdResult<Vec<JfTrackDto>> {
    let s = jf::require_session()?;
    let r = client::artist_songs(jf::http(), &s, jf::plain_id(&artist_id), clamp_limit(limit, 25)).await?;
    Ok(r.items.iter().map(|i| jf::track_dto(&s, i)).collect())
}

#[tauri::command]
pub async fn jf_album_tracks(album_id: String) -> CmdResult<Vec<JfTrackDto>> {
    let s = jf::require_session()?;
    let r = client::album_tracks(jf::http(), &s, jf::plain_id(&album_id)).await?;
    Ok(r.items.iter().map(|i| jf::track_dto(&s, i)).collect())
}

#[tauri::command]
pub async fn jf_tracks(
    start: Option<i32>,
    limit: Option<i32>,
    sort_by: Option<String>,
    favorites_only: Option<bool>,
) -> CmdResult<JfPageDto<JfTrackDto>> {
    let s = jf::require_session()?;
    let r = client::tracks(
        jf::http(),
        &s,
        start.unwrap_or(0).max(0),
        clamp_limit(limit, 100),
        sort_by.as_deref().unwrap_or("SortName"),
        favorites_only.unwrap_or(false),
    )
    .await?;
    Ok(tracks_page(&s, r))
}

#[tauri::command]
pub async fn jf_playlists() -> CmdResult<Vec<JfPlaylistDto>> {
    let s = jf::require_session()?;
    let r = client::playlists(jf::http(), &s).await?;
    Ok(r.items.iter().map(|i| jf::playlist_dto(&s, i)).collect())
}

#[tauri::command]
pub async fn jf_playlist_tracks(playlist_id: String) -> CmdResult<Vec<JfTrackDto>> {
    let s = jf::require_session()?;
    let r = client::playlist_tracks(jf::http(), &s, jf::plain_id(&playlist_id)).await?;
    Ok(r.items.iter().map(|i| jf::track_dto(&s, i)).collect())
}

#[tauri::command]
pub async fn jf_search(term: String, limit: Option<i32>) -> CmdResult<JfSearchDto> {
    let s = jf::require_session()?;
    let term = term.trim().to_string();
    if term.is_empty() {
        return Ok(JfSearchDto::default());
    }
    let r = client::search(jf::http(), &s, &term, clamp_limit(limit, 50)).await?;
    let mut out = JfSearchDto::default();
    for i in &r.items {
        match i.kind.as_deref() {
            Some("Audio") => out.tracks.push(jf::track_dto(&s, i)),
            Some("MusicAlbum") => out.albums.push(jf::album_dto(&s, i)),
            Some("MusicArtist") => out.artists.push(jf::artist_dto(&s, i)),
            _ => {}
        }
    }
    Ok(out)
}

#[tauri::command]
pub async fn jf_genres() -> CmdResult<Vec<String>> {
    let s = jf::require_session()?;
    client::genre_names(jf::http(), &s).await
}

#[tauri::command]
pub async fn jf_random_songs(
    genres: Option<Vec<String>>,
    limit: Option<i32>,
    favorites_only: Option<bool>,
) -> CmdResult<Vec<JfTrackDto>> {
    let s = jf::require_session()?;
    let r = client::random_songs(
        jf::http(),
        &s,
        &genres.unwrap_or_default(),
        clamp_limit(limit, 50),
        favorites_only.unwrap_or(false),
    )
    .await?;
    Ok(r.items.iter().map(|i| jf::track_dto(&s, i)).collect())
}

#[tauri::command]
pub async fn jf_similar_albums(album_id: String, limit: Option<i32>) -> CmdResult<Vec<JfAlbumDto>> {
    let s = jf::require_session()?;
    let r = client::similar(jf::http(), &s, "Albums", jf::plain_id(&album_id), clamp_limit(limit, 12)).await?;
    Ok(r.items.iter().map(|i| jf::album_dto(&s, i)).collect())
}

#[tauri::command]
pub async fn jf_similar_artists(artist_id: String, limit: Option<i32>) -> CmdResult<Vec<JfArtistDto>> {
    let s = jf::require_session()?;
    let r = client::similar(jf::http(), &s, "Artists", jf::plain_id(&artist_id), clamp_limit(limit, 12)).await?;
    Ok(r.items.iter().map(|i| jf::artist_dto(&s, i)).collect())
}

#[tauri::command]
pub async fn jf_set_favorite(item_id: String, favorite: bool) -> CmdResult<()> {
    let s = jf::require_session()?;
    client::set_favorite(jf::http(), &s, jf::plain_id(&item_id), favorite).await
}

#[tauri::command]
pub async fn jf_lyrics(item_id: String) -> CmdResult<String> {
    let s = jf::require_session()?;
    client::lyrics_json(jf::http(), &s, jf::plain_id(&item_id)).await
}

// ---- playlist editing --------------------------------------------------------------

#[tauri::command]
pub async fn jf_create_playlist(name: String, item_ids: Vec<String>) -> CmdResult<String> {
    let s = jf::require_session()?;
    let ids: Vec<String> = item_ids.iter().map(|i| jf::plain_id(i).to_string()).collect();
    client::create_playlist(jf::http(), &s, name.trim(), &ids).await
}

#[tauri::command]
pub async fn jf_add_to_playlist(playlist_id: String, item_ids: Vec<String>) -> CmdResult<()> {
    let s = jf::require_session()?;
    let ids: Vec<String> = item_ids.iter().map(|i| jf::plain_id(i).to_string()).collect();
    client::add_to_playlist(jf::http(), &s, jf::plain_id(&playlist_id), &ids).await
}

#[tauri::command]
pub async fn jf_remove_from_playlist(playlist_id: String, entry_ids: Vec<String>) -> CmdResult<()> {
    let s = jf::require_session()?;
    client::remove_from_playlist(jf::http(), &s, jf::plain_id(&playlist_id), &entry_ids).await
}

#[tauri::command]
pub async fn jf_move_in_playlist(playlist_id: String, entry_id: String, new_index: i32) -> CmdResult<()> {
    let s = jf::require_session()?;
    client::move_playlist_item(jf::http(), &s, jf::plain_id(&playlist_id), &entry_id, new_index.max(0)).await
}

#[tauri::command]
pub async fn jf_rename_playlist(playlist_id: String, name: String) -> CmdResult<()> {
    let s = jf::require_session()?;
    client::rename_playlist(jf::http(), &s, jf::plain_id(&playlist_id), name.trim()).await
}

#[tauri::command]
pub async fn jf_delete_item(item_id: String) -> CmdResult<()> {
    let s = jf::require_session()?;
    client::delete_item(jf::http(), &s, jf::plain_id(&item_id)).await
}

#[tauri::command]
pub async fn jf_refresh_library() -> CmdResult<()> {
    let s = jf::require_session()?;
    client::refresh_library(jf::http(), &s).await
}

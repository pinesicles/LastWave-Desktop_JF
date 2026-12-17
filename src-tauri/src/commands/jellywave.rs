//! IPC for the JellyWave extras: Genius, DroppedNeedle, ListenBrainz loves/recommendations.

use tauri::State;

use crate::commands::state::AppState;
use crate::integrations::jellywave::dropped_needle::{self as dn, DnAlbum, DnPlaylist, DnRequest, DnShelf, DnStatus};
use crate::integrations::jellyfin as jf;
use crate::integrations::jellywave::account_sync::{self, AccountPull};
use crate::integrations::jellywave::gemini;
use crate::integrations::jellywave::genius::{self, GeniusInfo};
use crate::integrations::jellywave::leftovers::{self, Leftover};
use crate::integrations::jellywave::listenbrainz::{self as lb, LbRec};

type CmdResult<T> = Result<T, String>;

// ---- Genius ----------------------------------------------------------------------

#[tauri::command]
pub fn genius_connected(state: State<'_, AppState>) -> bool {
    genius::token(&state.secure).is_some()
}

#[tauri::command]
pub async fn genius_connect(state: State<'_, AppState>, token: String) -> CmdResult<()> {
    genius::connect(&state.http, &state.secure, &token).await
}

#[tauri::command]
pub fn genius_disconnect(state: State<'_, AppState>) {
    genius::disconnect(&state.secure);
}

#[tauri::command]
pub async fn genius_lookup(state: State<'_, AppState>, title: String, artist: String) -> CmdResult<Option<GeniusInfo>> {
    Ok(genius::lookup(&state.http, &state.secure, &title, &artist).await)
}

// ---- DroppedNeedle ---------------------------------------------------------------

#[tauri::command]
pub fn dn_status() -> Option<DnStatus> {
    dn::status()
}

#[tauri::command]
pub async fn dn_connect(state: State<'_, AppState>, url: String, user: String, password: String) -> CmdResult<DnStatus> {
    dn::connect(&state.http, &state.secure, &url, &user, &password).await
}

#[tauri::command]
pub fn dn_disconnect(state: State<'_, AppState>) {
    dn::disconnect(&state.secure);
}

#[tauri::command]
pub async fn dn_search(state: State<'_, AppState>, query: String) -> CmdResult<Vec<DnAlbum>> {
    dn::search_albums(&state.http, &state.secure, &query).await
}

#[tauri::command]
pub async fn dn_discover(state: State<'_, AppState>) -> CmdResult<Vec<DnShelf>> {
    dn::discover(&state.http, &state.secure).await
}

#[tauri::command]
pub async fn dn_request_album(
    state: State<'_, AppState>,
    mbid: String,
    title: String,
    artist: String,
    year: Option<i32>,
) -> CmdResult<String> {
    dn::request_album(&state.http, &state.secure, &mbid, &title, &artist, year).await
}

#[tauri::command]
pub async fn dn_requests(state: State<'_, AppState>) -> CmdResult<Vec<DnRequest>> {
    dn::my_requests(&state.http, &state.secure).await
}

#[tauri::command]
pub async fn dn_playlists(state: State<'_, AppState>) -> CmdResult<Vec<DnPlaylist>> {
    dn::playlists(&state.http, &state.secure).await
}

#[tauri::command]
pub async fn dn_set_track_favorite(
    state: State<'_, AppState>,
    album_mbids: Vec<String>,
    title: String,
    favorited: bool,
) -> CmdResult<bool> {
    Ok(dn::set_track_favorite(&state.http, &state.secure, &album_mbids, &title, favorited).await)
}

#[tauri::command]
pub async fn dn_cover(state: State<'_, AppState>, path: String) -> CmdResult<String> {
    dn::cover(&state.http, &state.secure, &path).await
}

// ---- ListenBrainz extras -----------------------------------------------------------

#[tauri::command]
pub async fn lb_set_love(state: State<'_, AppState>, artist: String, title: String, loved: bool) -> CmdResult<bool> {
    Ok(lb::set_love(&state.http, &state.prefs, &artist, &title, loved).await)
}

#[tauri::command]
pub async fn lb_loved_tracks(state: State<'_, AppState>) -> CmdResult<Option<Vec<(String, String)>>> {
    Ok(lb::loved_tracks(&state.http, &state.prefs).await)
}

#[tauri::command]
pub async fn lb_recommendations(state: State<'_, AppState>, count: Option<u32>) -> CmdResult<Vec<LbRec>> {
    Ok(lb::recommendations(&state.http, &state.prefs, count.unwrap_or(24).clamp(1, 100)).await)
}

// ---- account blob (restore connections from the Jellyfin server) ----------------------------

/// Restores Genius, DroppedNeedle, ListenBrainz and Last.fm from the encrypted blob the phone keeps on the server.
/// Spotify and YouTube Music credentials are returned so the UI can hand them to their normal sign-in commands.
#[tauri::command]
pub async fn jf_account_pull(state: State<'_, AppState>, password: String) -> CmdResult<AccountPull> {
    let session = jf::require_session()?;
    let decoded = match account_sync::fetch(jf::http(), &session, &password).await {
        Ok(Some(d)) => d,
        Ok(None) => return Ok(account_sync::outcome("none")),
        Err(outcome) => return Ok(outcome),
    };
    let mut out = account_sync::outcome("ok");
    if let Some(t) = decoded.genius_token {
        genius::save_token(&state.secure, &t);
        out.genius = true;
    }
    if let Some((key, model)) = decoded.gemini {
        gemini::save(&state.secure, &key, model.as_deref());
        out.gemini = true;
    }
    if let Some((url, user, pass, token, role)) = decoded.dn {
        dn::import(&state.secure, &url, &user, &pass, token, &role);
        out.dropped_needle = true;
    }
    if let Some((token, user, server)) = decoded.lb {
        state.prefs.set_listen_brainz(&token, &user, &server);
        out.listen_brainz = true;
    }
    if let Some((key, secret)) = decoded.lastfm_keys {
        state.prefs.save_last_fm_keys(&key, &secret);
        out.last_fm = true;
    }
    if let Some((sk, user)) = decoded.lastfm_session {
        state.prefs.save_session(&sk, &user);
        out.last_fm = true;
    }
    out.spotify_sp_dc = decoded.sp_dc;
    out.yt_cookies = decoded.yt_cookies;
    out.yt_page_id = decoded.yt_page_id;
    Ok(out)
}

// ---- playlist songs that aren't on the server ---------------------------------------------

#[tauri::command]
pub async fn jf_leftovers(playlist_id: String) -> CmdResult<Vec<Leftover>> {
    let s = jf::require_session()?;
    leftovers::load(jf::http(), &s, jf::plain_id(&playlist_id)).await
}

#[tauri::command]
pub async fn jf_set_leftovers(playlist_id: String, items: Vec<Leftover>) -> CmdResult<()> {
    let s = jf::require_session()?;
    leftovers::save(jf::http(), &s, jf::plain_id(&playlist_id), &items).await
}

// ---- Jelly Connect ------------------------------------------------------------------------

use crate::integrations::jellyfin::connect::{self, ConnectSession};

#[tauri::command]
pub fn jf_connect_start(app: tauri::AppHandle) {
    connect::start(app);
}

#[tauri::command]
pub async fn jf_connect_debug() -> CmdResult<Vec<String>> {
    connect::debug_sessions().await
}

#[tauri::command]
pub fn jf_connect_watch(on: bool, fast: Option<bool>) {
    connect::set_watch(on, fast.unwrap_or(false));
}

#[tauri::command]
pub async fn jf_connect_sessions() -> CmdResult<Vec<ConnectSession>> {
    connect::sessions_now().await
}

#[tauri::command]
pub async fn jf_connect_control(session_id: String, action: String, position_ms: Option<i64>) -> CmdResult<()> {
    connect::control(&session_id, &action, position_ms).await
}

#[tauri::command]
pub async fn jf_connect_play(
    session_id: String,
    item_ids: Vec<String>,
    start_index: Option<i32>,
    position_ms: Option<i64>,
    mode: Option<String>,
) -> CmdResult<()> {
    connect::play_on(
        &session_id,
        &item_ids,
        start_index.unwrap_or(0),
        position_ms.unwrap_or(0),
        mode.as_deref().unwrap_or("PlayNow"),
    )
    .await
}

#[tauri::command]
pub async fn jf_connect_report(
    kind: String,
    item_id: String,
    position_ms: i64,
    paused: bool,
    queue_ids: Option<Vec<String>>,
) -> CmdResult<()> {
    connect::report(&kind, &item_id, position_ms, paused, &queue_ids.unwrap_or_default()).await
}

#[tauri::command]
pub async fn jf_tracks_by_ids(ids: Vec<String>) -> CmdResult<Vec<jf::JfTrackDto>> {
    connect::tracks_by_ids(&ids).await
}

// ---- Behind the song ------------------------------------------------------------------------

use crate::integrations::jellywave::behind::{self, Behind};

#[tauri::command]
pub async fn behind_load(
    state: State<'_, AppState>,
    title: String,
    artist: String,
    item_id: Option<String>,
    duration_ms: Option<i64>,
    force: Option<bool>,
) -> CmdResult<Option<Behind>> {
    let q = behind::Query { title: &title, artist: &artist, item_id: item_id.as_deref(), duration_ms };
    Ok(behind::load(&state.http, &state.secure, &state.prefs, &q, force.unwrap_or(false)).await)
}

// ---- Lyric meaning (Gemini) ---------------------------------------------------------------------

#[tauri::command]
pub fn gemini_status(state: State<'_, AppState>) -> bool {
    gemini::key(&state.secure).is_some()
}

#[tauri::command]
pub fn gemini_set(state: State<'_, AppState>, key: String, model: Option<String>) {
    if key.trim().is_empty() {
        gemini::clear(&state.secure);
    } else {
        gemini::save(&state.secure, &key, model.as_deref());
    }
}

/// What the lyrics mean, written by Gemini with the key restored from the phone. Errors come back as readable text.
#[tauri::command]
pub async fn lyric_meaning(state: State<'_, AppState>, title: String, artist: String, lyrics: String, extra: Option<String>) -> CmdResult<String> {
    gemini::explain(&state.http, &state.secure, &title, &artist, &lyrics, extra.as_deref()).await
}

// ---- Taste engine -------------------------------------------------------------------------------

use crate::integrations::jellywave::taste::{self, Learned, SyncReport};

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn taste_record(
    title: String,
    artist: String,
    album: String,
    item_id: Option<String>,
    position_ms: i64,
    duration_ms: i64,
    completed: bool,
) -> CmdResult<()> {
    let key = taste::key_of(item_id.as_deref(), &artist, &title);
    let mut genres = taste::cached_genres(&key).unwrap_or_default();
    if genres.is_empty() {
        if let (Some(id), Ok(s)) = (item_id.as_deref(), jf::require_session()) {
            let ids = vec![jf::plain_id(id).to_string()];
            if let Ok(r) = jf::client::items_by_ids(jf::http(), &s, &ids).await {
                genres = r.items.first().map(|i| i.genres.iter().map(|g| taste::tnorm(g)).filter(|g| !g.is_empty()).collect()).unwrap_or_default();
                taste::remember_genres(&key, &genres);
            }
        }
    }
    taste::record(&key, &title, &artist, &album, genres, position_ms, duration_ms, completed);
    Ok(())
}

#[tauri::command]
pub fn taste_feedback(kind: String, entities: Vec<String>) {
    taste::feedback(&kind, entities);
}

#[tauri::command]
pub fn taste_forget(entity: String) {
    taste::forget(&entity);
}

#[tauri::command]
pub fn taste_restore_forgotten() {
    taste::restore_forgotten();
}

#[tauri::command]
pub fn taste_reset() {
    taste::reset();
}

#[tauri::command]
pub fn taste_learned() -> Learned {
    taste::learned()
}

#[tauri::command]
pub async fn taste_sync(state: State<'_, AppState>) -> CmdResult<SyncReport> {
    taste::sync(&state.http).await
}

// ---- DJ -------------------------------------------------------------------------------------------

use crate::integrations::jellywave::dj::{self, DjSet, Request as DjRequest};

#[tauri::command]
pub async fn dj_parse(state: State<'_, AppState>, text: String) -> CmdResult<DjRequest> {
    Ok(dj::parse(&state.http, &text).await)
}

#[tauri::command]
pub async fn dj_plan(
    state: State<'_, AppState>,
    request: DjRequest,
    queue_keys: Vec<String>,
    avoid_tags: Vec<String>,
    size: Option<usize>,
    intro: Option<bool>,
) -> CmdResult<DjSet> {
    let avoid: std::collections::HashSet<String> = avoid_tags.into_iter().collect();
    dj::plan(&state.http, &request, &queue_keys, &avoid, size.unwrap_or(6), intro.unwrap_or(true)).await
}

#[tauri::command]
pub async fn dj_genre_chips(state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    Ok(dj::genre_chips(&state.http).await)
}

#[tauri::command]
pub fn dj_moods() -> Vec<String> {
    dj::mood_names()
}

#[tauri::command]
pub fn dj_learn_mood(mood: String, genres: Vec<String>, delta: f32, artist: Option<String>, title: Option<String>) {
    dj::learn_mood(&mood, &genres, delta, artist.as_deref(), title.as_deref());
}

#[tauri::command]
pub async fn radio_batch(state: State<'_, AppState>, queue_keys: Vec<String>, seed_id: Option<String>, limit: Option<usize>) -> CmdResult<Vec<dj::DjPick>> {
    dj::radio_batch(&state.http, &queue_keys, seed_id.as_deref(), limit.unwrap_or(25)).await
}

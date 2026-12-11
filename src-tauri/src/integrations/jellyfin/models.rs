//! Jellyfin wire models (PascalCase) and the camelCase DTOs the UI receives.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize};

/// Jellyfin sends explicit `null` for many fields; treat them as the default value.
fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// What is persisted after a successful login.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JfSession {
    pub server_url: String,
    pub token: String,
    pub user_id: String,
    pub device_id: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub server_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JfStatus {
    pub server_url: String,
    pub server_name: String,
    pub server_version: String,
    pub user_name: String,
    pub user_id: String,
    pub device_id: String,
}

impl From<&JfSession> for JfStatus {
    fn from(s: &JfSession) -> Self {
        Self {
            server_url: s.server_url.clone(),
            server_name: s.server_name.clone(),
            server_version: s.server_version.clone(),
            user_name: s.user_name.clone(),
            user_id: s.user_id.clone(),
            device_id: s.device_id.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct RawPublicInfo {
    #[serde(default, deserialize_with = "null_default")]
    pub server_name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub version: String,
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JfServerInfo {
    pub server_url: String,
    pub server_name: String,
    pub version: String,
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAuthResult {
    pub access_token: String,
    pub user: RawUser,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct RawUser {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct RawItemsResult {
    #[serde(default, deserialize_with = "null_default")]
    pub items: Vec<RawItem>,
    #[serde(default, deserialize_with = "null_default")]
    pub total_record_count: i32,
    #[serde(default, deserialize_with = "null_default")]
    pub start_index: i32,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct RawUserData {
    #[serde(default, deserialize_with = "null_default")]
    pub is_favorite: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub play_count: i32,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct RawMediaStream {
    #[serde(default, rename = "Type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub bit_rate: Option<i64>,
    #[serde(default)]
    pub bit_depth: Option<i32>,
    #[serde(default)]
    pub sample_rate: Option<i32>,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct RawMediaSource {
    #[serde(default)]
    pub container: Option<String>,
    #[serde(default)]
    pub bitrate: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    pub media_streams: Vec<RawMediaStream>,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct RawItem {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "Type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub album_artist: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub artists: Vec<String>,
    #[serde(default)]
    pub index_number: Option<i32>,
    #[serde(default)]
    pub parent_index_number: Option<i32>,
    #[serde(default)]
    pub run_time_ticks: Option<i64>,
    #[serde(default)]
    pub production_year: Option<i32>,
    #[serde(default)]
    pub child_count: Option<i32>,
    #[serde(default, deserialize_with = "null_default")]
    pub image_tags: HashMap<String, String>,
    #[serde(default)]
    pub album_primary_image_tag: Option<String>,
    #[serde(default)]
    pub user_data: Option<RawUserData>,
    #[serde(default, deserialize_with = "null_default")]
    pub media_sources: Vec<RawMediaSource>,
    #[serde(default, deserialize_with = "null_default")]
    pub provider_ids: HashMap<String, String>,
    #[serde(default, deserialize_with = "null_default")]
    pub genres: Vec<String>,
    /// Only on playlist entries; needed to remove or move one entry.
    #[serde(default)]
    pub playlist_item_id: Option<String>,
}

impl RawItem {
    pub fn duration_ms(&self) -> i64 {
        self.run_time_ticks.map(|t| t / 10_000).filter(|d| *d > 0).unwrap_or(0)
    }

    pub fn is_favorite(&self) -> bool {
        self.user_data.as_ref().is_some_and(|u| u.is_favorite)
    }
}

// ---- DTOs for the UI ---------------------------------------------------------

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JfTrackDto {
    pub id: String,
    /// `jf:<itemId>`. The playback layer recognises the prefix and streams from the server.
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: String,
    pub album_id: String,
    pub duration_sec: f64,
    pub artwork_url: String,
    pub codec: String,
    pub container: String,
    pub bitrate_kbps: i32,
    pub sample_rate_hz: i32,
    pub bit_depth: i32,
    pub is_lossless: bool,
    pub is_favorite: bool,
    pub genres: Vec<String>,
    pub year: i32,
    pub track_number: i32,
    pub disc_number: i32,
    pub play_count: i32,
    /// Playlist entry id (set only for playlist listings).
    pub playlist_item_id: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JfAlbumDto {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub year: i32,
    pub artwork_url: String,
    pub track_count: i32,
    pub is_favorite: bool,
    pub genres: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JfArtistDto {
    pub id: String,
    pub name: String,
    pub artwork_url: String,
    pub is_favorite: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JfPlaylistDto {
    pub id: String,
    pub name: String,
    pub artwork_url: String,
    pub track_count: i32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JfPageDto<T> {
    pub items: Vec<T>,
    pub total: i32,
    pub start: i32,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JfSearchDto {
    pub tracks: Vec<JfTrackDto>,
    pub albums: Vec<JfAlbumDto>,
    pub artists: Vec<JfArtistDto>,
}

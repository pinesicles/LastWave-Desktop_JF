//! Songs a playlist import couldn't match on the server. The phone keeps them per playlist and mirrors them to the
//! server (`jw.left.<playlistId>` in the user's custom prefs) so the desktop can show them too, played from YouTube.

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{norm, str_of};
use crate::integrations::jellyfin::{client, JfSession};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Leftover {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// YouTube video id when it's already known (otherwise the UI looks it up).
    pub yt_id: String,
}

fn key(playlist_id: &str) -> String {
    format!("jw.left.{playlist_id}")
}

fn parse(raw: &str) -> Vec<Leftover> {
    serde_json::from_str::<Vec<Value>>(raw)
        .unwrap_or_default()
        .iter()
        .filter_map(|o| {
            Some(Leftover {
                title: str_of(o, "t")?,
                artist: str_of(o, "a").unwrap_or_default(),
                album: str_of(o, "al").unwrap_or_default(),
                yt_id: str_of(o, "y").unwrap_or_default(),
            })
        })
        .collect()
}

pub async fn load(http: &Client, s: &JfSession, playlist_id: &str) -> Result<Vec<Leftover>, String> {
    let prefs = client::custom_prefs(http, s).await?;
    Ok(prefs
        .get(&key(playlist_id))
        .and_then(Value::as_str)
        .map(parse)
        .unwrap_or_default())
}

pub async fn save(http: &Client, s: &JfSession, playlist_id: &str, items: &[Leftover]) -> Result<(), String> {
    let value = if items.is_empty() {
        None
    } else {
        Some(
            Value::Array(
                items
                    .iter()
                    .map(|l| json!({ "t": l.title, "a": l.artist, "al": l.album, "y": l.yt_id }))
                    .collect(),
            )
            .to_string(),
        )
    };
    client::update_custom_prefs(http, s, &[(key(playlist_id), value)]).await
}

/// Same song? Title must match and the artists must overlap (either may list extra featured artists).
pub fn same_song(l: &Leftover, title: &str, artist: &str) -> bool {
    let (lt, tt) = (norm(&l.title), norm(title));
    if lt.is_empty() || lt != tt {
        return false;
    }
    let (la, ta) = (norm(&l.artist), norm(artist));
    la.is_empty() || ta.is_empty() || la.contains(&ta) || ta.contains(&la)
}

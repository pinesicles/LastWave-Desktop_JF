//! ListenBrainz extras on top of the desktop scrobbler: love / un-love, the list of loved songs and your
//! personal recommendations. Uses the token and server already saved in Settings.

use reqwest::Client;
use serde::Serialize;
use serde_json::{json, Value};

use crate::integrations::scrobblers::extra_scrobblers::{normalize_server, ListenBrainzScrobbler};
use crate::storage::prefs::Prefs;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LbRec {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub cover_url: Option<String>,
}

fn api(prefs: &Prefs) -> String {
    format!("{}/1", normalize_server(&prefs.listen_brainz_server(), ListenBrainzScrobbler::DEFAULT_SERVER))
}

fn token(prefs: &Prefs) -> Option<String> {
    let t = ListenBrainzScrobbler::clean_token(&prefs.listen_brainz_token());
    if t.is_empty() { None } else { Some(t) }
}

/// Loves (or un-loves) a song. Finds its recording id from artist and title. `true` when sent.
pub async fn set_love(http: &Client, prefs: &Prefs, artist: &str, title: &str, loved: bool) -> bool {
    let Some(t) = token(prefs) else { return false };
    let base = api(prefs);
    let Ok(resp) = http
        .get(format!("{base}/metadata/lookup/"))
        .query(&[("artist_name", artist), ("recording_name", title)])
        .send()
        .await
    else {
        return false;
    };
    if resp.status().as_u16() != 200 {
        return false;
    }
    let Ok(v) = resp.json::<Value>().await else { return false };
    let Some(mbid) = v.get("recording_mbid").and_then(Value::as_str).filter(|m| !m.is_empty()) else {
        return false;
    };
    let body = json!({ "recording_mbid": mbid, "score": if loved { 1 } else { 0 } });
    http.post(format!("{base}/feedback/recording-feedback"))
        .header("Authorization", format!("Token {t}"))
        .json(&body)
        .send()
        .await
        .map(|r| r.status().as_u16() == 200)
        .unwrap_or(false)
}

/// Every song you've loved as (artist, title). `None` when not connected or it can't be read.
pub async fn loved_tracks(http: &Client, prefs: &Prefs) -> Option<Vec<(String, String)>> {
    let user = prefs.listen_brainz_user();
    if user.trim().is_empty() {
        return None;
    }
    let base = api(prefs);
    let auth = token(prefs).map(|t| format!("Token {t}"));
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < 5000 {
        let mut req = http
            .get(format!("{base}/feedback/user/{user}/get-feedback"))
            .query(&[("score", "1".to_string()), ("count", "100".to_string()), ("offset", offset.to_string()), ("metadata", "true".to_string())]);
        if let Some(a) = &auth {
            req = req.header("Authorization", a);
        }
        let resp = req.send().await.ok()?;
        if resp.status().as_u16() != 200 {
            return None;
        }
        let v: Value = resp.json().await.ok()?;
        let page = v.get("feedback").and_then(Value::as_array).cloned().unwrap_or_default();
        for f in &page {
            let Some(m) = f.get("track_metadata") else { continue };
            let a = m.get("artist_name").and_then(Value::as_str).unwrap_or("");
            let t = m.get("track_name").and_then(Value::as_str).unwrap_or("");
            if !a.is_empty() && !t.is_empty() {
                out.push((a.to_string(), t.to_string()));
            }
        }
        if page.len() < 100 {
            break;
        }
        offset += 100;
    }
    Some(out)
}

/// Your personal recording recommendations. Empty until ListenBrainz has enough of your listens.
pub async fn recommendations(http: &Client, prefs: &Prefs, count: u32) -> Vec<LbRec> {
    let user = prefs.listen_brainz_user();
    if user.trim().is_empty() {
        return Vec::new();
    }
    let base = api(prefs);
    let auth = token(prefs).map(|t| format!("Token {t}"));
    let with_auth = |req: reqwest::RequestBuilder| match &auth {
        Some(a) => req.header("Authorization", a.clone()),
        None => req,
    };
    let Ok(resp) = with_auth(http.get(format!("{base}/cf/recommendation/user/{user}/recording")).query(&[("count", count.to_string())]))
        .send()
        .await
    else {
        return Vec::new();
    };
    if resp.status().as_u16() != 200 {
        return Vec::new();
    }
    let Ok(v) = resp.json::<Value>().await else { return Vec::new() };
    let ids: Vec<String> = v
        .get("payload")
        .and_then(|p| p.get("mbids"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|m| m.get("recording_mbid").and_then(Value::as_str))
                .filter(|m| !m.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Vec::new();
    }
    let body = json!({ "recording_mbids": ids, "inc": "artist release" });
    let Ok(resp) = with_auth(http.post(format!("{base}/metadata/recording/")).json(&body)).send().await else {
        return Vec::new();
    };
    if resp.status().as_u16() != 200 {
        return Vec::new();
    }
    let Ok(meta) = resp.json::<Value>().await else { return Vec::new() };
    ids.iter()
        .filter_map(|id| {
            let m = meta.get(id)?;
            let title = m.get("recording").and_then(|r| r.get("name")).and_then(Value::as_str)?.to_string();
            let artist = m.get("artist").and_then(|a| a.get("name")).and_then(Value::as_str)?.to_string();
            if title.is_empty() || artist.is_empty() {
                return None;
            }
            let rel = m.get("release");
            let caa = rel
                .and_then(|r| r.get("caa_release_mbid"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| rel.and_then(|r| r.get("mbid")).and_then(Value::as_str).filter(|s| !s.is_empty()));
            Some(LbRec {
                title,
                artist,
                album: rel.and_then(|r| r.get("name")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
                cover_url: caa.map(|c| format!("https://coverartarchive.org/release/{c}/front-250")),
            })
        })
        .collect()
}

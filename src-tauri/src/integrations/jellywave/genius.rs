//! Genius: the song's description, its writers and producers, and the lyric annotations.
//! Needs a free client access token (genius.com/api-clients). Genius doesn't serve lyrics through its API,
//! only annotations, which the UI matches to the lyrics by their quoted text.

use reqwest::Client;
use serde::Serialize;
use serde_json::Value;

use super::{main_artist, norm, str_of, strip_brackets};
use crate::storage::secure_store::SecureStore;

const API: &str = "https://api.genius.com";
const KEY_TOKEN: &str = "genius_token";

#[derive(Debug, Clone, Serialize)]
pub struct Credit {
    pub role: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotation {
    pub fragment: String,
    pub text: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GeniusInfo {
    pub url: Option<String>,
    pub description: Option<String>,
    pub credits: Vec<Credit>,
    pub annotations: Vec<Annotation>,
}

pub fn token(secure: &SecureStore) -> Option<String> {
    secure.read(KEY_TOKEN).filter(|t| !t.trim().is_empty())
}

pub fn save_token(secure: &SecureStore, token: &str) {
    secure.write(KEY_TOKEN, Some(token.trim()));
}

pub fn disconnect(secure: &SecureStore) {
    secure.delete(KEY_TOKEN);
}

async fn get(http: &Client, token: &str, path: &str, query: &[(&str, String)]) -> Option<Value> {
    let resp = http
        .get(format!("{API}{path}"))
        .bearer_auth(token)
        .query(query)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: Value = resp.json().await.ok()?;
    v.get("response").cloned()
}

/// Checks the token against Genius and saves it. `Err` carries a readable message.
pub async fn connect(http: &Client, secure: &SecureStore, raw: &str) -> Result<(), String> {
    let t = raw.trim();
    if t.is_empty() {
        return Err("Paste your client access token".into());
    }
    let resp = http
        .get(format!("{API}/search"))
        .bearer_auth(t)
        .query(&[("q", "hello")])
        .send()
        .await
        .map_err(|e| format!("Couldn't reach Genius: {e}"))?;
    match resp.status().as_u16() {
        401 => Err("That token isn't valid".into()),
        c if !(200..300).contains(&c) => Err(format!("Genius answered {c}")),
        _ => {
            secure.write(KEY_TOKEN, Some(t));
            Ok(())
        }
    }
}

fn names(song: &Value, key: &str) -> Vec<String> {
    song.get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| str_of(x, "name")).collect())
        .unwrap_or_default()
}

/// Finds the song on Genius and reads its page. `None` when there's no token or no confident match.
pub async fn lookup(http: &Client, secure: &SecureStore, title: &str, artist: &str) -> Option<GeniusInfo> {
    let token = token(secure)?;
    let clean = {
        let c = strip_brackets(title);
        if c.is_empty() { title.trim().to_string() } else { c }
    };
    let main = main_artist(artist);
    let want_t = norm(&clean);
    let want_a = norm(&main);

    let mut song_id: Option<i64> = None;
    // Exact title first, then a title that contains the other (remasters, "- Single Version"); then title alone.
    for q in [format!("{clean} {main}"), clean.clone()] {
        let Some(resp) = get(http, &token, "/search", &[("q", q)]).await else { continue };
        let Some(hits) = resp.get("hits").and_then(Value::as_array) else { continue };
        let mut loose: Option<i64> = None;
        for h in hits {
            let Some(r) = h.get("result") else { continue };
            let t = norm(&strip_brackets(r.get("title").and_then(Value::as_str).unwrap_or("")));
            let a = norm(
                r.get("primary_artist")
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            let artist_ok = !a.is_empty() && (a.contains(&want_a) || want_a.contains(&a));
            if !artist_ok {
                continue;
            }
            let id = r.get("id").and_then(Value::as_i64);
            if t == want_t {
                song_id = id;
                break;
            }
            if loose.is_none() && !t.is_empty() && !want_t.is_empty() && (t.contains(&want_t) || want_t.contains(&t)) {
                loose = id;
            }
        }
        if song_id.is_none() {
            song_id = loose;
        }
        if song_id.is_some() {
            break;
        }
    }
    let song_id = song_id?;

    let mut info = GeniusInfo::default();
    if let Some(song) = get(http, &token, &format!("/songs/{song_id}"), &[("text_format", "plain".into())])
        .await
        .and_then(|r| r.get("song").cloned())
    {
        info.url = str_of(&song, "url");
        info.description = song
            .get("description")
            .and_then(|d| str_of(d, "plain"))
            .filter(|d| d.chars().count() > 30 && d != "?");
        for n in names(&song, "writer_artists") {
            info.credits.push(Credit { role: "Written by".into(), name: n });
        }
        for n in names(&song, "producer_artists") {
            info.credits.push(Credit { role: "Produced by".into(), name: n });
        }
        for n in names(&song, "featured_artists") {
            info.credits.push(Credit { role: "Performed by".into(), name: n });
        }
        if let Some(perf) = song.get("custom_performances").and_then(Value::as_array) {
            for p in perf {
                let raw = p.get("label").and_then(Value::as_str).unwrap_or("");
                let label = match raw.to_lowercase().as_str() {
                    "mixing" => "Mixed by".to_string(),
                    "mastering" => "Mastered by".to_string(),
                    "recording engineer" | "engineer" => "Engineered by".to_string(),
                    "arranger" => "Arranged by".to_string(),
                    "vocals" | "background vocals" => "Vocals".to_string(),
                    _ => raw.to_string(),
                };
                if label.is_empty() {
                    continue;
                }
                for n in names(p, "artists") {
                    info.credits.push(Credit { role: label.clone(), name: n });
                }
            }
        }
    }

    let mut page = 1;
    while page <= 2 && info.annotations.len() < 60 {
        let Some(resp) = get(
            http,
            &token,
            "/referents",
            &[
                ("song_id", song_id.to_string()),
                ("text_format", "plain".into()),
                ("per_page", "50".into()),
                ("page", page.to_string()),
            ],
        )
        .await
        else {
            break;
        };
        if let Some(refs) = resp.get("referents").and_then(Value::as_array) {
            for r in refs {
                let fragment = str_of(r, "fragment").unwrap_or_default();
                let Some(ann) = r.get("annotations").and_then(Value::as_array).and_then(|a| a.first()) else {
                    continue;
                };
                let body = ann.get("body").and_then(|b| str_of(b, "plain")).unwrap_or_default();
                if fragment.is_empty() || body.chars().count() < 8 {
                    continue;
                }
                info.annotations.push(Annotation {
                    fragment,
                    text: body,
                    verified: ann.get("verified").and_then(Value::as_bool).unwrap_or(false),
                });
            }
        }
        if resp.get("next_page").map_or(true, Value::is_null) {
            break;
        }
        page += 1;
    }
    Some(info)
}

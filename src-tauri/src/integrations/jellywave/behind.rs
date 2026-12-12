//! "Behind the song": who made it and what it's about. Credits come from the tags in your own files (Jellyfin) and
//! MusicBrainz, the story from Genius, Last.fm or Wikipedia, plus Genius's lyric annotations. Results are saved on
//! disk after the first look so they work offline. Ported from the Android app's `BehindRepository`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};

use super::genius::{self, Annotation};
use super::{main_artist, norm, str_of, strip_brackets};
use crate::integrations::jellyfin as jf;
use crate::storage::prefs::Prefs;
use crate::storage::secure_store::SecureStore;

const MB: &str = "https://musicbrainz.org/ws/2";
const UA: &str = "JellyWave-Desktop/1.0 (https://github.com/pinesicles/LastWave-Desktop_JF)";
const DAY_MS: i64 = 86_400_000;
const ROLE_ORDER: [&str; 12] = [
    "Performed by", "Written by", "Lyrics by", "Composed by", "Arranged by", "Produced by", "Mixed by",
    "Engineered by", "Mastered by", "Vocals", "Instruments", "Conducted by",
];

static MB_LAST: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credit {
    pub role: String,
    pub name: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Story {
    pub text: String,
    pub source: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Behind {
    pub story: Option<Story>,
    pub credits: Vec<Credit>,
    pub album: Option<String>,
    pub released: Option<String>,
    pub genres: Vec<String>,
    pub fetched_at: i64,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
    #[serde(default)]
    pub genius_url: Option<String>,
    /// Whether a Genius token was set when this was fetched, so adding one later triggers a refresh.
    #[serde(default)]
    pub genius_checked: bool,
}

impl Behind {
    fn is_empty(&self) -> bool {
        self.story.is_none() && self.credits.is_empty() && self.album.is_none() && self.annotations.is_empty()
    }
}

pub struct Query<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub item_id: Option<&'a str>,
    pub duration_ms: Option<i64>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn cache_file(title: &str, artist: &str) -> Option<PathBuf> {
    let key = format!("{}|{}", norm(title), norm(&main_artist(artist)));
    let hash = hex::encode(Sha1::digest(key.as_bytes()));
    let dir = dirs::data_dir()?.join("lastwave-jellywave").join("behind");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(format!("{hash}.json")))
}

fn read(path: &PathBuf) -> Option<Behind> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Saved result, or a fresh lookup. Returns what's saved (possibly nothing) when the lookup reached no service.
pub async fn load(http: &Client, secure: &SecureStore, prefs: &Prefs, q: &Query<'_>, force: bool) -> Option<Behind> {
    let path = cache_file(q.title, q.artist);
    let saved = path.as_ref().and_then(read);
    let has_genius = genius::token(secure).is_some();
    if let Some(sv) = &saved {
        let age = now_ms() - sv.fetched_at;
        let ttl = if sv.is_empty() { 7 * DAY_MS } else { 90 * DAY_MS };
        let stale_genius = has_genius && sv.genius_url.is_none() && age > 6 * 3_600_000;
        if !force && age < ttl && (sv.genius_checked || !has_genius) && !stale_genius {
            return saved;
        }
    }
    let (fresh, reached) = fetch(http, secure, prefs, q).await;
    if !reached {
        return saved; // offline or blocked: keep what we had rather than saving an empty result
    }
    if let Some(p) = &path {
        if let Ok(j) = serde_json::to_string(&fresh) {
            let _ = std::fs::write(p, j);
        }
    }
    Some(fresh)
}

fn push(list: &mut Vec<Credit>, seen: &mut HashSet<String>, c: Credit) {
    if seen.insert(format!("{}|{}", c.role, norm(&c.name))) {
        list.push(c);
    }
}

async fn fetch(http: &Client, secure: &SecureStore, prefs: &Prefs, q: &Query<'_>) -> (Behind, bool) {
    let mut credits: Vec<Credit> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut reached = false;

    // 1) Tags in your own file, via Jellyfin.
    if let Some(id) = q.item_id {
        for c in jellyfin_people(http, id).await {
            push(&mut credits, &mut seen, c);
        }
    }

    // 2) MusicBrainz: performers, producers, writers.
    let (mut album, mut released, mut genres) = (None, None, Vec::new());
    if let Some(mb) = musicbrainz(http, q, &mut reached).await {
        for c in mb.credits {
            push(&mut credits, &mut seen, c);
        }
        album = mb.album;
        released = mb.released;
        genres = mb.genres;
    }

    // 3) Genius: description, credits and lyric annotations (needs a token).
    let g = genius::lookup(http, secure, q.title, q.artist).await;
    if g.is_some() {
        reached = true;
    }
    if let Some(g) = &g {
        for c in &g.credits {
            push(&mut credits, &mut seen, Credit { role: c.role.clone(), name: c.name.clone(), detail: None });
        }
    }

    // 4) The story: Genius first, then Last.fm, then Wikipedia.
    let story = match g.as_ref().and_then(|g| g.description.clone().map(|d| (d, g.url.clone()))) {
        Some((text, url)) => Some(Story { text, source: "Genius".into(), url }),
        None => match last_fm_story(http, prefs, q, &mut reached).await {
            Some(s) => Some(s),
            None => wikipedia_story(http, q, &mut reached).await,
        },
    };

    credits.sort_by_key(|c| ROLE_ORDER.iter().position(|r| *r == c.role).unwrap_or(99));
    let behind = Behind {
        story,
        credits,
        album,
        released,
        genres,
        fetched_at: now_ms(),
        annotations: g.as_ref().map(|g| g.annotations.clone()).unwrap_or_default(),
        genius_url: g.as_ref().and_then(|g| g.url.clone()),
        genius_checked: genius::token(secure).is_some(),
    };
    (behind, reached)
}

async fn jellyfin_people(http: &Client, item_id: &str) -> Vec<Credit> {
    let Ok(s) = jf::require_session() else { return vec![] };
    let Ok(body) = jf::client::item_with_people_json(http, &s, jf::plain_id(item_id)).await else { return vec![] };
    let Ok(v) = serde_json::from_str::<Value>(&body) else { return vec![] };
    let Some(people) = v.get("People").and_then(Value::as_array) else { return vec![] };
    let mut out = Vec::new();
    for p in people {
        let Some(name) = str_of(p, "Name") else { continue };
        let role = match str_of(p, "Type").unwrap_or_default().to_lowercase().as_str() {
            "composer" => "Composed by",
            "lyricist" | "writer" => "Written by",
            "producer" => "Produced by",
            "mixer" | "mix" => "Mixed by",
            "engineer" => "Engineered by",
            "arranger" => "Arranged by",
            "conductor" => "Conducted by",
            _ => continue,
        };
        out.push(Credit { role: role.into(), name, detail: None });
    }
    out
}

struct Mb {
    credits: Vec<Credit>,
    album: Option<String>,
    released: Option<String>,
    genres: Vec<String>,
}

/// MusicBrainz asks for at most one request a second and an identifying User-Agent.
async fn mb_get(http: &Client, path: &str, query: &[(&str, String)]) -> Option<Value> {
    let mut last = MB_LAST.lock().await;
    if let Some(t) = *last {
        let since = t.elapsed();
        if since < Duration::from_millis(1100) {
            tokio::time::sleep(Duration::from_millis(1100) - since).await;
        }
    }
    let resp = http
        .get(format!("{MB}/{path}"))
        .header("User-Agent", UA)
        .header("Accept", "application/json")
        .query(query)
        .send()
        .await;
    *last = Some(Instant::now());
    let resp = resp.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

fn role_for(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "producer" => "Produced by",
        "mix" => "Mixed by",
        "engineer" | "recording" | "sound" => "Engineered by",
        "mastering" => "Mastered by",
        "arranger" => "Arranged by",
        "composer" => "Composed by",
        "lyricist" => "Lyrics by",
        "writer" => "Written by",
        "vocal" => "Vocals",
        "instrument" => "Instruments",
        "performer" => "Performed by",
        _ => return None,
    })
}

async fn musicbrainz(http: &Client, q: &Query<'_>, reached: &mut bool) -> Option<Mb> {
    let title = {
        let t = strip_brackets(q.title);
        if t.is_empty() { q.title.trim().to_string() } else { t }
    };
    let artist = main_artist(q.artist);
    let query = format!(
        "recording:\"{}\" AND artist:\"{}\"",
        title.replace('"', ""),
        artist.replace('"', "")
    );
    let search = mb_get(
        http,
        "recording",
        &[("query", query), ("fmt", "json".into()), ("limit", "6".into())],
    )
    .await?;
    *reached = true;
    let recs = search.get("recordings").and_then(Value::as_array)?;
    let want_t = norm(&title);
    let want_a = norm(&artist);
    let mut best: Option<&Value> = None;
    let mut best_score = -1i64;
    for r in recs {
        if norm(r.get("title").and_then(Value::as_str).unwrap_or("")) != want_t {
            continue;
        }
        let artist_ok = r
            .get("artist-credit")
            .and_then(Value::as_array)
            .map(|credit| {
                credit.iter().any(|c| {
                    norm(c.get("name").and_then(Value::as_str).unwrap_or("")).contains(&want_a)
                        || norm(
                            c.get("artist")
                                .and_then(|a| a.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        )
                        .contains(&want_a)
                })
            })
            .unwrap_or(false);
        if !artist_ok {
            continue;
        }
        let mut score = r.get("score").and_then(Value::as_i64).unwrap_or(0);
        let len = r.get("length").and_then(Value::as_i64).unwrap_or(0);
        let dur = q.duration_ms.unwrap_or(0);
        if len > 0 && dur > 0 && (len - dur).abs() < 4_000 {
            score += 20;
        }
        if score > best_score {
            best = Some(r);
            best_score = score;
        }
    }
    let id = best?.get("id").and_then(Value::as_str)?.to_string();

    let full = mb_get(
        http,
        &format!("recording/{id}"),
        &[("inc", "artist-rels+work-rels+releases+genres".into()), ("fmt", "json".into())],
    )
    .await?;
    let mut credits = Vec::new();
    if let Some(ac) = full.get("artist-credit").and_then(Value::as_array) {
        for c in ac {
            if let Some(n) = str_of(c, "name") {
                credits.push(Credit { role: "Performed by".into(), name: n, detail: None });
            }
        }
    }
    let mut work_id: Option<String> = None;
    if let Some(rels) = full.get("relations").and_then(Value::as_array) {
        for rel in rels {
            let kind = rel.get("type").and_then(Value::as_str).unwrap_or("").to_lowercase();
            if kind == "performance" {
                if let Some(w) = rel.get("work").and_then(|w| str_of(w, "id")) {
                    work_id = Some(w);
                }
                continue;
            }
            let Some(name) = rel.get("artist").and_then(|a| str_of(a, "name")) else { continue };
            let attrs: Vec<String> = rel
                .get("attributes")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            if let Some(role) = role_for(&kind) {
                let detail = if (role == "Instruments" || role == "Vocals") && !attrs.is_empty() {
                    Some(attrs.join(", "))
                } else {
                    None
                };
                credits.push(Credit { role: role.into(), name, detail });
            }
        }
    }
    // Writers live on the song itself (the "work"), not the recording.
    if let Some(w) = work_id {
        if let Some(work) = mb_get(http, &format!("work/{w}"), &[("inc", "artist-rels".into()), ("fmt", "json".into())]).await {
            if let Some(rels) = work.get("relations").and_then(Value::as_array) {
                for rel in rels {
                    let Some(name) = rel.get("artist").and_then(|a| str_of(a, "name")) else { continue };
                    let role = match rel.get("type").and_then(Value::as_str).unwrap_or("").to_lowercase().as_str() {
                        "composer" => "Composed by",
                        "lyricist" => "Lyrics by",
                        "writer" => "Written by",
                        "arranger" => "Arranged by",
                        _ => continue,
                    };
                    credits.push(Credit { role: role.into(), name, detail: None });
                }
            }
        }
    }
    let release = full.get("releases").and_then(Value::as_array).and_then(|a| a.first());
    let mut genre_list: Vec<(i64, String)> = full
        .get("genres")
        .and_then(Value::as_array)
        .map(|g| {
            g.iter()
                .filter_map(|x| Some((x.get("count").and_then(Value::as_i64).unwrap_or(0), str_of(x, "name")?)))
                .collect()
        })
        .unwrap_or_default();
    genre_list.sort_by(|a, b| b.0.cmp(&a.0));
    Some(Mb {
        credits,
        album: release.and_then(|r| str_of(r, "title")),
        released: release.and_then(|r| str_of(r, "date")),
        genres: genre_list.into_iter().take(4).map(|g| g.1).collect(),
    })
}

fn strip_html(s: &str) -> String {
    let tags = Regex::new(r"<[^>]*>").unwrap();
    tags.replace_all(s, "")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

async fn last_fm_story(http: &Client, prefs: &Prefs, q: &Query<'_>, reached: &mut bool) -> Option<Story> {
    let key = prefs.last_fm_api_key();
    if key.is_empty() {
        return None;
    }
    let resp = http
        .get("https://ws.audioscrobbler.com/2.0/")
        .header("User-Agent", UA)
        .query(&[
            ("method", "track.getInfo"),
            ("track", q.title),
            ("artist", q.artist),
            ("autocorrect", "1"),
            ("api_key", key.as_str()),
            ("format", "json"),
        ])
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    *reached = true;
    let v: Value = resp.json().await.ok()?;
    let wiki = v.get("track")?.get("wiki")?;
    let raw = str_of(wiki, "content").or_else(|| str_of(wiki, "summary"))?;
    let more = Regex::new(r"(?s)Read more on Last\.fm.*").unwrap();
    let text = strip_html(&more.replace(&raw, ""));
    if text.chars().count() < 40 {
        return None;
    }
    Some(Story { text, source: "Last.fm".into(), url: None })
}

async fn wiki_get(http: &Client, url: &str, query: &[(&str, String)]) -> Option<Value> {
    let r = http.get(url).header("User-Agent", UA).query(query).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.json::<Value>().await.ok()
}

fn trim_at_paragraph(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_string();
    }
    let head: String = chars[..max].iter().collect();
    let cut = head
        .rfind('\n')
        .filter(|i| *i > max / 2)
        .or_else(|| head.rfind(". ").filter(|i| *i > max / 2).map(|i| i + 1))
        .unwrap_or(head.len());
    head[..cut].trim().to_string()
}

async fn wikipedia_story(http: &Client, q: &Query<'_>, reached: &mut bool) -> Option<Story> {
    let artist = main_artist(q.artist);
    let search = wiki_get(
        http,
        "https://en.wikipedia.org/w/rest.php/v1/search/page",
        &[("q", format!("{} {} song", q.title, artist)), ("limit", "5".into())],
    )
    .await?;
    *reached = true;
    let pages = search.get("pages").and_then(Value::as_array)?;
    let want_t = norm(&strip_brackets(q.title));
    let want_a = norm(&artist);
    let paren = Regex::new(r"\s*\(.*?\)").unwrap();
    let tags = Regex::new(r"<[^>]*>").unwrap();
    for p in pages {
        let desc = p.get("description").and_then(Value::as_str).unwrap_or("").to_lowercase();
        let title = norm(&paren.replace_all(p.get("title").and_then(Value::as_str).unwrap_or(""), ""));
        if title != want_t {
            continue;
        }
        if !(desc.contains("song") || desc.contains("single")) {
            continue;
        }
        let excerpt = tags.replace_all(p.get("excerpt").and_then(Value::as_str).unwrap_or(""), "").to_string();
        if !norm(&format!("{desc} {excerpt}")).contains(&want_a) {
            continue;
        }
        let key = p.get("key").and_then(Value::as_str).unwrap_or("");
        let page_title = p.get("title").and_then(Value::as_str).unwrap_or("");
        let Some(extract) = wiki_get(
            http,
            "https://en.wikipedia.org/w/api.php",
            &[
                ("action", "query".into()),
                ("prop", "extracts".into()),
                ("exintro", "1".into()),
                ("explaintext", "1".into()),
                ("redirects", "1".into()),
                ("titles", page_title.to_string()),
                ("format", "json".into()),
            ],
        )
        .await
        else {
            continue;
        };
        let Some(pages_obj) = extract.get("query").and_then(|q| q.get("pages")).and_then(Value::as_object) else { continue };
        let Some(first) = pages_obj.values().next() else { continue };
        let text = first.get("extract").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if text.chars().count() < 60 {
            continue;
        }
        return Some(Story {
            text: trim_at_paragraph(&text, 1600),
            source: "Wikipedia".into(),
            url: Some(format!("https://en.wikipedia.org/wiki/{key}")),
        });
    }
    None
}

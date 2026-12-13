//! The DJ: plans sets of songs from your Jellyfin library, shaped by the taste engine (what you like at this time of
//! day, what you skip) and by what you ask for. Ported from the Android app's `DjEngine` / `DjScript`.
//!
//! Not ported yet: measured track energy/tempo (moods are judged from genres and what you teach it), the learned
//! ranker, "artists you play together" and offline/download fallbacks.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{Local, Timelike};
use futures_util::future::join_all;
use rand::Rng;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};

use super::taste::{self, artists_of, tnorm, Profile};
use crate::integrations::jellyfin::{self as jf, client, client::DjQuery, JfSession, JfTrackDto};

const DAY_MS: i64 = 86_400_000;
const LOAD_TIMEOUT: Duration = Duration::from_secs(8);

// ---- requests ------------------------------------------------------------------------------------

/// What the listener asked for. `kind`: auto, genre, era, tops, mood, song, artist, discover, back.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Request {
    pub kind: String,
    pub name: String,
    pub from: i32,
    pub to: i32,
    pub label: String,
    pub title: String,
    pub artist: String,
    pub item_id: String,
}

impl Request {
    fn of(kind: &str) -> Request {
        Request { kind: kind.into(), ..Default::default() }
    }
    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "genre" | "mood" | "artist" => self.name.clone(),
            "era" => self.label.clone(),
            "tops" => "My tops".into(),
            "song" => format!("{} · {}", self.title, self.artist),
            "discover" => "Something new".into(),
            "back" => "Back in time".into(),
            _ => "Pick for me".into(),
        }
    }
}

/// One song the DJ chose and why. `tag` groups picks into categories so a skipped category can be learned from.
/// `entities` ("g:rock", "a:artist") are what a thumb on this pick teaches.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DjPick {
    pub track: JfTrackDto,
    pub tag: String,
    pub why: String,
    pub entities: Vec<String>,
    pub explore: bool,
    pub line: Option<String>,
    pub genres: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DjSet {
    pub theme: String,
    pub picks: Vec<DjPick>,
}

#[derive(Clone)]
struct Cand {
    track: JfTrackDto,
    genres: Vec<String>,
    favourite: bool,
    note: Option<String>,
}

impl Cand {
    fn key(&self) -> String {
        self.track.video_id.clone()
    }
}

// ---- moods ------------------------------------------------------------------------------------------

static MOODS: [(&str, &[&str]); 7] = [
    ("chill", &["ambient", "chill", "lo-fi", "lofi", "downtempo", "acoustic", "jazz", "folk", "bossa"]),
    ("energetic", &["rock", "metal", "punk", "electronic", "dance", "hip hop", "hip-hop", "drum and bass", "house", "edm"]),
    ("happy", &["pop", "funk", "disco", "dance", "reggae", "soul", "ska"]),
    ("melancholy", &["indie", "folk", "singer-songwriter", "blues", "emo", "shoegaze", "slowcore"]),
    ("focus", &["ambient", "classical", "instrumental", "post-rock", "electronic", "soundtrack"]),
    ("party", &["dance", "hip hop", "hip-hop", "pop", "house", "disco", "edm", "reggaeton"]),
    ("sleep", &["ambient", "classical", "drone", "new age", "piano"]),
];

static NOT_MOOD: [(&str, &[&str]); 7] = [
    ("chill", &["metal", "punk", "hardcore", "drum and bass", "dubstep", "hard rock", "thrash", "grindcore", "trap", "edm", "hard"]),
    ("energetic", &["ambient", "acoustic", "folk", "lo fi", "lofi", "downtempo", "slowcore", "post rock", "soft rock", "ballad", "easy listening", "new age", "sleep", "singer songwriter", "classical", "bossa"]),
    ("happy", &["doom", "sad", "slowcore", "emo", "goth", "dark", "depress", "funeral"]),
    ("melancholy", &["party", "dance", "edm", "ska", "disco", "reggaeton", "happy", "hype"]),
    ("focus", &["metal", "punk", "hardcore", "party", "dance", "edm", "trap", "reggaeton", "pop"]),
    ("party", &["ambient", "classical", "drone", "slowcore", "folk", "acoustic", "sleep", "new age", "post rock", "shoegaze", "doom"]),
    ("sleep", &["metal", "punk", "hardcore", "dance", "edm", "hip hop", "rock", "party", "drum", "trap", "techno", "house", "funk"]),
];

const MOOD_ALIASES: [(&str, &str); 12] = [
    ("relax", "chill"), ("calm", "chill"), ("mellow", "chill"), ("cozy", "chill"), ("workout", "energetic"), ("gym", "energetic"),
    ("hype", "energetic"), ("upbeat", "happy"), ("sad", "melancholy"), ("moody", "melancholy"), ("study", "focus"), ("work", "focus"),
];

pub fn mood_names() -> Vec<String> {
    MOODS.iter().map(|(m, _)| m.to_string()).collect()
}

fn mood_list(table: &'static [(&'static str, &'static [&'static str])], mood: &str) -> &'static [&'static str] {
    table.iter().find(|(m, _)| *m == mood).map(|(_, l)| *l).unwrap_or(&[])
}

/// Same as the phone's `gn`: lowercase ASCII words only.
fn gn(s: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap()).replace_all(&s.to_lowercase(), " ").trim().to_string()
}

static MOOD_PREFS: Mutex<Option<HashMap<String, f32>>> = Mutex::new(None);

fn mood_file() -> Option<PathBuf> {
    let dir = dirs::data_dir()?.join("lastwave-jellywave");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("dj_mood.json"))
}

fn mood_pref(key: &str) -> f32 {
    let mut g = MOOD_PREFS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(|| {
        mood_file().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    });
    m.get(key).copied().unwrap_or(0.0)
}

/// Learns from a thumb or a quick skip during a mood session: this genre / artist / song does (or doesn't) fit the mood.
pub fn learn_mood(mood: &str, genres: &[String], delta: f32, artist: Option<&str>, title: Option<&str>) {
    let _ = mood_pref("");
    let mut g = MOOD_PREFS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    if let (Some(a), Some(t)) = (artist, title) {
        let ak = format!("a|{mood}|{}", artists_of(a).first().cloned().unwrap_or_else(|| tnorm(a)));
        let tk = format!("t|{mood}|{}|{}", tnorm(t), tnorm(a));
        let av = m.get(&ak).copied().unwrap_or(0.0);
        m.insert(ak, (av + delta * 0.6).clamp(-3.0, 3.0));
        let tv = m.get(&tk).copied().unwrap_or(0.0);
        m.insert(tk, (tv + delta).clamp(-3.0, 3.0));
    }
    for genre in genres.iter().map(|x| gn(x)).filter(|x| !x.is_empty()) {
        let k = format!("{mood}|{genre}");
        let v = m.get(&k).copied().unwrap_or(0.0);
        m.insert(k, (v + delta).clamp(-4.0, 3.0));
    }
    if let Some(p) = mood_file() {
        let _ = std::fs::write(p, serde_json::to_string(&*m).unwrap_or_default());
    }
}

fn mood_score(mood: &str, genre: &str) -> f64 {
    let g = gn(genre);
    let mut s = 0.0;
    if mood_list(&MOODS, mood).iter().any(|x| g.contains(&gn(x))) {
        s += 1.0;
    }
    if mood_list(&NOT_MOOD, mood).iter().any(|x| g.contains(&gn(x))) {
        s -= 2.0;
    }
    s + mood_pref(&format!("{mood}|{g}")) as f64
}

fn mood_fit(mood: &str, c: &Cand) -> f64 {
    let g: Vec<f64> = c.genres.iter().map(|x| mood_score(mood, x)).collect();
    let genre = if g.iter().any(|x| *x <= -1.0) {
        -1.0
    } else if g.iter().any(|x| *x > 0.0) {
        g.iter().cloned().fold(f64::NEG_INFINITY, f64::max).min(1.0)
    } else {
        0.0
    };
    let artist = artists_of(&c.track.artist).first().cloned().unwrap_or_default();
    let tk = format!("t|{mood}|{}|{}", tnorm(&c.track.title), tnorm(&c.track.artist));
    let learn = ((mood_pref(&format!("a|{mood}|{artist}")) + mood_pref(&tk)) as f64 / 3.0).clamp(-1.0, 1.0);
    0.7 * genre + 0.3 * learn
}

/// Keeps songs whose genres fit the mood; if that leaves too few, just drops the ones that clearly don't.
fn mood_filter(mood: &str, cands: Vec<Cand>) -> Vec<Cand> {
    let mut scored: Vec<(Cand, f64)> = cands.into_iter().map(|c| { let f = mood_fit(mood, &c); (c, f) }).collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let fits: Vec<Cand> = scored.iter().filter(|(_, f)| *f > 0.2).map(|(c, _)| c.clone()).collect();
    if fits.len() >= 6 {
        return fits;
    }
    scored.into_iter().filter(|(_, f)| *f > -0.3).map(|(c, _)| c).collect()
}

// ---- library helpers ----------------------------------------------------------------------------------

static GENRES: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);

async fn genre_names(http: &Client, s: &JfSession) -> Vec<String> {
    if let Ok(g) = GENRES.lock() {
        if let Some((at, list)) = g.as_ref() {
            if at.elapsed() < Duration::from_secs(600) {
                return list.clone();
            }
        }
    }
    let list = client::genre_names(http, s).await.unwrap_or_default();
    if let Ok(mut g) = GENRES.lock() {
        *g = Some((Instant::now(), list.clone()));
    }
    list
}

fn cands_from(s: &JfSession, items: &[jf::RawItem], note: Option<&str>) -> Vec<Cand> {
    items
        .iter()
        .map(|i| {
            let t = jf::track_dto(s, i);
            Cand {
                genres: t.genres.iter().map(|g| tnorm(g)).filter(|g| !g.is_empty()).collect(),
                favourite: t.is_favorite,
                track: t,
                note: note.map(str::to_string),
            }
        })
        .collect()
}

async fn songs(http: &Client, s: &JfSession, q: DjQuery) -> Vec<jf::RawItem> {
    client::dj_songs(http, s, &q).await.map(|r| r.items).unwrap_or_default()
}

fn distinct(list: Vec<Cand>) -> Vec<Cand> {
    let mut seen = HashSet::new();
    list.into_iter().filter(|c| seen.insert(c.key())).collect()
}

// ---- parsing a typed request ------------------------------------------------------------------------

pub async fn parse(http: &Client, text: &str) -> Request {
    let t = text.trim();
    let n = tnorm(t);
    if n.is_empty() {
        return Request::of("auto");
    }
    static ERA: OnceLock<Regex> = OnceLock::new();
    static YEAR: OnceLock<Regex> = OnceLock::new();
    static TOPS: OnceLock<Regex> = OnceLock::new();
    static NEW: OnceLock<Regex> = OnceLock::new();
    static BACK: OnceLock<Regex> = OnceLock::new();
    if let Some(m) = ERA.get_or_init(|| Regex::new(r"\b(19|20)?(\d)0s\b").unwrap()).captures(&n) {
        let d: i32 = m[2].parse().unwrap_or(0);
        let century = m.get(1).map(|c| c.as_str().to_string()).unwrap_or_else(|| if d <= 2 { "20".into() } else { "19".into() });
        let from: i32 = format!("{century}{d}0").parse().unwrap_or(2000);
        return Request { kind: "era".into(), from, to: from + 9, label: format!("the {from}s"), ..Default::default() };
    }
    if let Some(m) = YEAR.get_or_init(|| Regex::new(r"\b(19[5-9]\d|20[0-2]\d)\b").unwrap()).find(&n) {
        let y: i32 = m.as_str().parse().unwrap_or(2000);
        return Request { kind: "era".into(), from: y, to: y, label: format!("the year {y}"), ..Default::default() };
    }
    if TOPS.get_or_init(|| Regex::new(r"\b(top|favou?rites?|best of me|most played)\b").unwrap()).is_match(&n) {
        return Request::of("tops");
    }
    if NEW.get_or_init(|| Regex::new(r"\b(new|discover|surprise|something different|unplayed)\b").unwrap()).is_match(&n) {
        return Request::of("discover");
    }
    if BACK.get_or_init(|| Regex::new(r"\b(throwback|back in time|nostalgia|last year|remember|used to)\b").unwrap()).is_match(&n) {
        return Request::of("back");
    }
    if let Some((m, _)) = MOODS.iter().find(|(m, _)| n.contains(m)) {
        return Request { kind: "mood".into(), name: m.to_string(), ..Default::default() };
    }
    if let Some((_, m)) = MOOD_ALIASES.iter().find(|(a, _)| n.contains(a)) {
        return Request { kind: "mood".into(), name: m.to_string(), ..Default::default() };
    }
    let Ok(s) = jf::require_session() else { return Request::of("auto") };
    let genres = genre_names(http, &s).await;
    if let Some(g) = genres.iter().find(|g| tnorm(g) == n) {
        return Request { kind: "genre".into(), name: g.clone(), ..Default::default() };
    }
    let padded = format!(" {n} ");
    if let Some(g) = genres.iter().find(|g| {
        let x = tnorm(g);
        x.chars().count() > 2 && padded.contains(&format!(" {x} "))
    }) {
        return Request { kind: "genre".into(), name: g.clone(), ..Default::default() };
    }
    // A song or an artist name.
    let hits = client::search_songs(http, &s, t, 8).await.map(|r| r.items).unwrap_or_default();
    let dtos: Vec<JfTrackDto> = hits.iter().map(|i| jf::track_dto(&s, i)).collect();
    if let Some(top) = dtos.first() {
        let tt = tnorm(&top.title);
        let song = || Request { kind: "song".into(), title: top.title.clone(), artist: top.artist.clone(), item_id: jf::plain_id(&top.video_id).to_string(), ..Default::default() };
        if !tt.is_empty() && (n.contains(&tt) || tt.contains(&n)) {
            return song();
        }
        if let Some(a) = dtos.iter().find(|d| {
            let x = tnorm(&d.artist);
            !x.is_empty() && (n.contains(&x) || x.contains(&n))
        }) {
            return Request { kind: "artist".into(), name: a.artist.clone(), ..Default::default() };
        }
        return song();
    }
    Request::of("auto")
}

// ---- planning ----------------------------------------------------------------------------------------

enum Source {
    Genres(Vec<String>),
    Favourites(Vec<String>),
    Explore(Vec<String>),
    Memory,
    Years { from: i32, to: i32, genres: Vec<String>, unplayed: bool },
    Artist { name: String, similar: bool },
    Tops,
    Seed(Request),
    SimilarToSeed(Request),
    Mood { mood: String, genres: Vec<String> },
    MoodExplore { mood: String, genres: Vec<String> },
}

struct Seg {
    tag: String,
    why: String,
    entities: Vec<String>,
    count: usize,
    explore: bool,
    source: Source,
}

fn title_case(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

async fn segments_for(http: &Client, s: &JfSession, req: &Request, avoid: &HashSet<String>) -> Vec<Seg> {
    let (profile, ready) = taste::profile();
    let names = genre_names(http, s).await;
    let raw = |g: &str| names.iter().find(|n| tnorm(n) == g).cloned().unwrap_or_else(|| title_case(g));
    let mut now: Vec<(String, f64)> = profile.genre_scores().into_iter().filter(|(_, v)| *v > 0.15).collect();
    now.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let genres_now: Vec<String> = now.into_iter().take(4).map(|(g, _)| raw(&g)).filter(|g| !avoid.contains(&format!("genre:{g}"))).collect();
    let mut artists: Vec<(String, f64)> = profile.artist_scores().into_iter().filter(|(_, v)| *v > 0.3).collect();
    artists.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let artists_now: Vec<String> = artists.into_iter().take(4).map(|a| a.0).collect();
    let old_history = taste::first_play_ts().map(|t| t < now_ms() - 45 * DAY_MS).unwrap_or(false);
    let mut rng = rand::thread_rng();

    let genre_seg = |g: &str, count: usize, why: Option<String>| Seg {
        tag: format!("genre:{g}"),
        why: why.unwrap_or_else(|| format!("your usual {g} around now")),
        entities: vec![format!("g:{}", tnorm(g))],
        count,
        explore: false,
        source: Source::Genres(vec![g.to_string()]),
    };
    let explore_seg = |count: usize, genres: Vec<String>, why: &str| Seg {
        tag: "explore".into(),
        why: why.into(),
        entities: vec![],
        count,
        explore: true,
        source: Source::Explore(genres),
    };
    let memory_seg = |count: usize| Seg { tag: "memory".into(), why: "from your past listening".into(), entities: vec![], count, explore: false, source: Source::Memory };
    let artist_seg = |name: &str, count: usize, similar: bool| Seg {
        tag: format!("artist:{}", tnorm(name)),
        why: format!("{name} and artists like them"),
        entities: vec![format!("a:{}", artists_of(name).first().cloned().unwrap_or_else(|| tnorm(name)))],
        count,
        explore: false,
        source: Source::Artist { name: name.to_string(), similar },
    };
    let favourites = |count: usize, why: &str, genres: Vec<String>| Seg { tag: "favourites".into(), why: why.into(), entities: vec![], count, explore: false, source: Source::Favourites(genres) };
    let default_explore = "something from your library you haven't played";

    match req.kind.as_str() {
        "genre" => vec![
            genre_seg(&req.name, 4, Some(format!("{}, picked for you", req.name))),
            explore_seg(1, vec![req.name.clone()], &format!("new to you in {}", req.name)),
            favourites(1, "a favourite", vec![req.name.clone()]),
        ],
        "era" => vec![
            Seg { tag: format!("era:{}", req.label), why: req.label.clone(), entities: vec![], count: 5, explore: false, source: Source::Years { from: req.from, to: req.to, genres: genres_now.clone(), unplayed: false } },
            Seg { tag: "explore".into(), why: format!("unplayed from {}", req.label), entities: vec![], count: 1, explore: true, source: Source::Years { from: req.from, to: req.to, genres: vec![], unplayed: true } },
        ],
        "tops" => vec![
            Seg { tag: "tops".into(), why: "one of your most played".into(), entities: vec![], count: 5, explore: false, source: Source::Tops },
            favourites(1, "a favourite", vec![]),
        ],
        "mood" => {
            let mut matched: Vec<(String, f64)> = names.iter().map(|g| (g.clone(), mood_score(&req.name, g))).filter(|(_, v)| *v > 0.0).collect();
            matched.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            let matched: Vec<String> = matched.into_iter().take(6).map(|m| m.0).collect();
            vec![
                Seg {
                    tag: format!("mood:{}", req.name),
                    why: format!("a {} pick", req.name),
                    entities: matched.iter().take(3).map(|g| format!("g:{}", tnorm(g))).collect(),
                    count: 5,
                    explore: false,
                    source: Source::Mood { mood: req.name.clone(), genres: matched.clone() },
                },
                Seg { tag: "explore".into(), why: format!("new to you, {}", req.name), entities: vec![], count: 1, explore: true, source: Source::MoodExplore { mood: req.name.clone(), genres: matched } },
            ]
        }
        "song" => vec![
            Seg { tag: "seed".into(), why: "the song you asked for".into(), entities: vec![], count: 1, explore: false, source: Source::Seed(req.clone()) },
            artist_seg(&req.artist, 2, false),
            Seg { tag: "similar".into(), why: format!("like {}", req.title), entities: vec![], count: 3, explore: false, source: Source::SimilarToSeed(req.clone()) },
        ],
        "artist" => vec![artist_seg(&req.name, 3, false), artist_seg(&req.name, 3, true)],
        "discover" => vec![explore_seg(5, genres_now.clone(), "new to you, in genres you like"), explore_seg(1, vec![], "a wildcard")],
        "back" => vec![
            memory_seg(6),
            genres_now.first().map(|g| genre_seg(g, 1, None)).unwrap_or_else(|| memory_seg(1)),
        ],
        _ => {
            let mut v = Vec::new();
            if !ready {
                v.push(favourites(3, "your favourites", vec![]));
                v.push(explore_seg(3, vec![], default_explore));
            } else {
                for (i, g) in genres_now.iter().take(2).enumerate() {
                    v.push(genre_seg(g, if i == 0 { 2 } else { 1 }, None));
                }
                if !artists_now.is_empty() {
                    let a = &artists_now[rng.gen_range(0..artists_now.len())];
                    v.push(artist_seg(&title_case(a), 1, false));
                }
                if old_history && rng.gen::<f32>() < 0.4 {
                    v.push(memory_seg(1));
                }
                if rng.gen::<f32>() < 0.85 {
                    v.push(explore_seg(1, genres_now.iter().take(3).cloned().collect(), default_explore));
                }
                if v.iter().map(|x| x.count).sum::<usize>() < 3 {
                    v.push(favourites(2, "your favourites", vec![]));
                }
            }
            v
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

async fn load(http: &Client, s: &JfSession, seen: &taste::Seen, seg: &Seg) -> Vec<Cand> {
    let q = |genres: &[String], limit: i32| DjQuery { genres: genres.to_vec(), limit, ..Default::default() };
    match &seg.source {
        Source::Genres(g) => cands_from(s, &songs(http, s, q(g, 40)).await, None),
        Source::Favourites(g) => cands_from(s, &songs(http, s, DjQuery { genres: g.clone(), favourites_only: true, limit: 30, ..Default::default() }).await, None),
        Source::Explore(g) => explore(http, s, seen, g).await,
        Source::Memory => memory(http, s).await,
        Source::Years { from, to, genres, unplayed } => {
            let years: Vec<i32> = (*from..=*to).collect();
            let a = if genres.is_empty() { vec![] } else { songs(http, s, DjQuery { genres: genres.clone(), years: years.clone(), unplayed_only: *unplayed, limit: 40, ..Default::default() }).await };
            let b = songs(http, s, DjQuery { years, unplayed_only: *unplayed, limit: 40, ..Default::default() }).await;
            distinct(cands_from(s, &[a, b].concat(), None))
        }
        Source::Artist { name, similar } => by_artist(http, s, name, *similar).await,
        Source::Tops => tops(http, s).await,
        Source::Seed(r) => seed(http, s, r).await,
        Source::SimilarToSeed(r) => similar_to_seed(http, s, r).await,
        Source::Mood { mood, genres } => mood_filter(mood, cands_from(s, &songs(http, s, q(genres, 40)).await, None)),
        Source::MoodExplore { mood, genres } => mood_filter(mood, explore(http, s, seen, genres).await),
    }
}

/// Library songs the server has never seen played and that aren't in your play log.
async fn explore(http: &Client, s: &JfSession, seen: &taste::Seen, genres: &[String]) -> Vec<Cand> {
    let items = songs(http, s, DjQuery { genres: genres.to_vec(), unplayed_only: true, limit: 50, ..Default::default() }).await;
    cands_from(s, &items, None).into_iter().filter(|c| !seen.heard.contains(&c.key())).collect()
}

async fn by_artist(http: &Client, s: &JfSession, name: &str, similar: bool) -> Vec<Cand> {
    let Ok(Some(artist)) = client::find_artist(http, s, name).await else { return vec![] };
    let ids: Vec<String> = if similar {
        client::similar(http, s, "Artists", &artist.id, 6).await.map(|r| r.items.into_iter().map(|i| i.id).collect()).unwrap_or_default()
    } else {
        vec![artist.id.clone()]
    };
    if ids.is_empty() {
        return vec![];
    }
    cands_from(s, &songs(http, s, DjQuery { artist_ids: ids, limit: 40, ..Default::default() }).await, None)
}

async fn seed(http: &Client, s: &JfSession, r: &Request) -> Vec<Cand> {
    let items = if !r.item_id.is_empty() {
        client::items_by_ids(http, s, &[r.item_id.clone()]).await.map(|x| x.items).unwrap_or_default()
    } else {
        client::search_songs(http, s, &format!("{} {}", r.title, r.artist), 3).await.map(|x| x.items).unwrap_or_default()
    };
    cands_from(s, &items.into_iter().take(1).collect::<Vec<_>>(), None)
}

async fn similar_to_seed(http: &Client, s: &JfSession, r: &Request) -> Vec<Cand> {
    let genres: Vec<String> = if r.item_id.is_empty() {
        vec![]
    } else {
        client::items_by_ids(http, s, &[r.item_id.clone()]).await.ok().and_then(|x| x.items.into_iter().next()).map(|i| i.genres.into_iter().take(2).collect()).unwrap_or_default()
    };
    let mut ids: Vec<String> = vec![];
    if let Ok(Some(a)) = client::find_artist(http, s, &r.artist).await {
        if let Ok(sim) = client::similar(http, s, "Artists", &a.id, 5).await {
            ids = sim.items.into_iter().map(|i| i.id).collect();
        }
    }
    let a = if genres.is_empty() { vec![] } else { songs(http, s, DjQuery { genres, limit: 30, ..Default::default() }).await };
    let b = if ids.is_empty() { vec![] } else { songs(http, s, DjQuery { artist_ids: ids, limit: 30, ..Default::default() }).await };
    distinct(cands_from(s, &[a, b].concat(), None))
}

/// Your most played songs from the last three months.
async fn tops(http: &Client, s: &JfSession) -> Vec<Cand> {
    let now = now_ms();
    let rows: Vec<taste::Ev> = taste::plays_between(now - 90 * DAY_MS, now).into_iter().filter(|e| e.outcome == 2).collect();
    resolve(http, s, top_rows(&rows), "one of your most played").await
}

fn top_rows(rows: &[taste::Ev]) -> Vec<(String, String, String)> {
    let mut by: HashMap<&str, (usize, &taste::Ev)> = HashMap::new();
    for e in rows {
        by.entry(e.key.as_str()).or_insert((0, e)).0 += 1;
    }
    let mut list: Vec<(usize, &taste::Ev)> = by.into_values().collect();
    list.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.ts.cmp(&a.1.ts)));
    list.into_iter().take(25).map(|(_, e)| (e.key.clone(), e.title.clone(), e.artist.clone())).collect()
}

/// Songs you played around now in earlier years, or a few months back: "same time last year" first.
async fn memory(http: &Client, s: &JfSession) -> Vec<Cand> {
    let now = now_ms();
    let windows = [
        ("around this time last year", now - 365 * DAY_MS - 21 * DAY_MS, now - 365 * DAY_MS + 21 * DAY_MS),
        ("around this time two years ago", now - 730 * DAY_MS - 21 * DAY_MS, now - 730 * DAY_MS + 21 * DAY_MS),
        ("a few months back", now - 150 * DAY_MS, now - 60 * DAY_MS),
    ];
    for (note, from, to) in windows {
        let rows: Vec<taste::Ev> = taste::plays_between(from, to).into_iter().filter(|e| e.outcome >= 1).collect();
        if rows.len() < 5 {
            continue;
        }
        let c = resolve(http, s, top_rows(&rows), note).await;
        if c.len() >= 3 {
            return c;
        }
    }
    vec![]
}

async fn resolve(http: &Client, s: &JfSession, rows: Vec<(String, String, String)>, note: &str) -> Vec<Cand> {
    let ids: Vec<String> = rows.iter().filter_map(|(k, _, _)| k.strip_prefix("jf:").map(str::to_string)).collect();
    let mut out = if ids.is_empty() {
        vec![]
    } else {
        cands_from(s, &client::items_by_ids(http, s, &ids).await.map(|r| r.items).unwrap_or_default(), Some(note))
    };
    let others = rows.iter().filter(|(k, _, _)| !k.starts_with("jf:")).map(|(_, title, artist)| async move {
        let hit = client::search_songs(http, s, &format!("{title} {artist}"), 1).await.ok().and_then(|r| r.items.into_iter().next());
        hit.map(|i| cands_from(s, &[i], Some(note)))
    });
    for c in join_all(others).await.into_iter().flatten() {
        out.extend(c);
    }
    distinct(out)
}

fn weighted_order(scores: &[f64]) -> Vec<usize> {
    let mut rng = rand::thread_rng();
    let keys: Vec<f64> = scores.iter().map(|s| rng.gen::<f64>().max(1e-12).ln() / (2.2 * s).exp()).collect();
    let mut idx: Vec<usize> = (0..scores.len()).collect();
    idx.sort_by(|a, b| keys[*b].partial_cmp(&keys[*a]).unwrap_or(std::cmp::Ordering::Equal));
    idx
}

/// A batch of picks for `req`. `queue` are keys already lined up (avoided); `avoid` are categories skipped this session.
pub async fn plan(http: &Client, req: &Request, queue: &[String], avoid: &HashSet<String>, size: usize, intro: bool) -> Result<DjSet, String> {
    let s = jf::require_session()?;
    let segs: Vec<Seg> = segments_for(http, &s, req, avoid).await.into_iter().filter(|g| !avoid.contains(&g.tag)).collect();
    let seen = taste::seen();
    let loads = segs.iter().map(|g| {
        let (s, seen) = (&s, &seen);
        async move { tokio::time::timeout(LOAD_TIMEOUT, load(http, s, seen, g)).await.unwrap_or_default() }
    });
    let results = join_all(loads).await;
    let mut loaded: Vec<(Seg, Vec<Cand>)> = segs.into_iter().zip(results).collect();
    if loaded.iter().all(|(_, c)| c.is_empty()) {
        return Err("I couldn't find anything to play. Your server may be unreachable or has nothing that fits.".into());
    }

    // Nothing played in the last 6 hours or skipped in the last 4 days comes back, and "new to you" picks must never
    // have been played before. A category with nothing left falls back to its unfiltered list, except "new" ones.
    loaded = loaded
        .into_iter()
        .map(|(sg, c)| {
            let f: Vec<Cand> = c.iter().filter(|x| !seen.recent.contains(&x.key()) && !(sg.explore && seen.heard.contains(&x.key()))).cloned().collect();
            let keep = if sg.explore || !f.is_empty() { f } else { c };
            (sg, keep)
        })
        .collect();

    let (profile, _) = taste::profile();
    let mut used: HashSet<String> = queue.iter().cloned().collect();
    let mut artists_used: HashMap<String, usize> = HashMap::new();
    let max_per_artist = if req.kind == "artist" || req.kind == "song" { 3 } else { 1 };
    let mut picks: Vec<DjPick> = Vec::new();

    let sampled: Vec<Vec<Cand>> = loaded
        .iter()
        .map(|(sg, cands)| {
            let scores: Vec<f64> = cands
                .iter()
                .map(|c| profile.score(&c.key(), &c.track.artist, &c.genres, c.favourite, if sg.explore { 1.0 } else { 0.35 }) + if sg.tag == "memory" { 0.25 } else { 0.0 })
                .collect();
            weighted_order(&scores).into_iter().map(|i| cands[i].clone()).collect()
        })
        .collect();
    let mut left: Vec<usize> = loaded.iter().map(|(sg, _)| sg.count).collect();
    let mut cursor: Vec<usize> = vec![0; loaded.len()];
    let mut guard = 0;
    while picks.len() < size && left.iter().any(|l| *l > 0) && guard < size * 8 {
        guard += 1;
        for i in 0..loaded.len() {
            if left[i] == 0 || picks.len() >= size {
                continue;
            }
            let sg = &loaded[i].0;
            let list = &sampled[i];
            let mut chosen: Option<&Cand> = None;
            while cursor[i] < list.len() {
                let c = &list[cursor[i]];
                cursor[i] += 1;
                let a = artists_of(&c.track.artist).first().cloned().unwrap_or_default();
                if used.contains(&c.key()) || artists_used.get(&a).copied().unwrap_or(0) >= max_per_artist {
                    continue;
                }
                chosen = Some(c);
                break;
            }
            let Some(got) = chosen else {
                left[i] = 0;
                continue;
            };
            used.insert(got.key());
            let a = artists_of(&got.track.artist).first().cloned().unwrap_or_default();
            *artists_used.entry(a.clone()).or_insert(0) += 1;
            let entities = if sg.entities.is_empty() {
                got.genres.iter().take(2).map(|g| format!("g:{g}")).chain(std::iter::once(format!("a:{a}"))).collect()
            } else {
                sg.entities.clone()
            };
            let first = picks.is_empty() && intro;
            picks.push(DjPick {
                track: got.track.clone(),
                tag: sg.tag.clone(),
                why: sg.why.clone(),
                entities,
                explore: sg.explore,
                genres: got.genres.clone(),
                line: script::line_for(&sg.tag, &got.track, got.note.as_deref(), first, req),
            });
            left[i] -= 1;
        }
    }
    // Keep the stretch pick off the very start; the first song should feel safe.
    if picks.len() > 2 && picks[0].explore {
        let first = picks.remove(0);
        picks.insert(1, first);
    }
    Ok(DjSet { theme: script::theme(req, &picks), picks })
}

/// Endless radio: the next songs from your library, seeded by the last song in the queue and by what you like right now.
/// A fresh genre you haven't explored much is mixed in; at most two songs per artist in a batch.
pub async fn radio_batch(http: &Client, queue: &[String], seed_id: Option<&str>, limit: usize) -> Result<Vec<DjPick>, String> {
    use rand::seq::SliceRandom;
    let s = jf::require_session()?;
    let names = genre_names(http, &s).await;
    let raw = |g: &str| names.iter().find(|n| tnorm(n) == g).cloned().unwrap_or_else(|| title_case(g));
    let (profile, _) = taste::profile();

    let mut pool: Vec<String> = match seed_id {
        Some(id) => client::items_by_ids(http, &s, &[id.to_string()])
            .await
            .ok()
            .and_then(|r| r.items.into_iter().next())
            .map(|i| i.genres.iter().take(2).map(|g| tnorm(g)).collect())
            .unwrap_or_default(),
        None => vec![],
    };
    let mut top: Vec<(String, f64)> = profile.genre_scores().into_iter().filter(|(_, v)| *v > 0.1).collect();
    top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    pool.extend(top.into_iter().take(3).map(|t| t.0));
    let mut seen_g = HashSet::new();
    let genres: Vec<String> = pool.into_iter().filter(|g| !g.is_empty() && seen_g.insert(g.clone())).take(4).collect();

    let fresh: Option<String> = {
        let options: Vec<&String> = names
            .iter()
            .filter(|g| {
                let n = tnorm(g);
                profile.genre_score(&n) > -0.25 && profile.genre_evidence(&n) < 3.0
            })
            .collect();
        options.choose(&mut rand::thread_rng()).map(|g| (*g).clone())
    };

    let by_genre = genres.iter().map(|g| songs(http, &s, DjQuery { genres: vec![raw(g)], limit: 40, ..Default::default() }));
    let extra = songs(http, &s, DjQuery { genres: fresh.iter().cloned().collect(), limit: 25, ..Default::default() });
    let fav = songs(http, &s, DjQuery { favourites_only: true, limit: 20, ..Default::default() });
    let (lists, extra, fav) = tokio::join!(join_all(by_genre), extra, fav);
    let mut all: Vec<jf::RawItem> = lists.into_iter().flatten().collect();
    all.extend(extra);
    all.extend(fav);

    let have: HashSet<&String> = queue.iter().collect();
    let cands: Vec<Cand> = distinct(cands_from(&s, &all, None)).into_iter().filter(|c| !have.contains(&c.key())).collect();
    let fresh_n = fresh.as_deref().map(tnorm);
    let scores: Vec<f64> = cands
        .iter()
        .map(|c| {
            let explore = if fresh_n.as_ref().map(|f| c.genres.contains(f)).unwrap_or(false) { 1.0 } else { 0.5 };
            profile.score(&c.key(), &c.track.artist, &c.genres, c.favourite, explore)
        })
        .collect();
    let mut per_artist: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for i in weighted_order(&scores) {
        let c = &cands[i];
        let a = artists_of(&c.track.artist).first().cloned().unwrap_or_default();
        if per_artist.get(&a).copied().unwrap_or(0) >= 2 {
            continue;
        }
        *per_artist.entry(a.clone()).or_insert(0) += 1;
        out.push(DjPick {
            track: c.track.clone(),
            tag: "radio".into(),
            why: "radio".into(),
            entities: c.genres.iter().take(2).map(|g| format!("g:{g}")).chain(std::iter::once(format!("a:{a}"))).collect(),
            explore: false,
            line: None,
            genres: c.genres.clone(),
        });
        if out.len() >= limit {
            break;
        }
    }
    if out.is_empty() {
        return Err("Nothing new to add to the radio right now.".into());
    }
    Ok(out)
}

pub async fn genre_chips(http: &Client) -> Vec<String> {
    let Ok(s) = jf::require_session() else { return vec![] };
    let names = genre_names(http, &s).await;
    let (profile, _) = taste::profile();
    let mut now: Vec<(String, f64)> = profile.genre_scores().into_iter().filter(|(_, v)| *v > 0.15).collect();
    now.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let list: Vec<String> = now
        .into_iter()
        .take(6)
        .map(|(g, _)| names.iter().find(|n| tnorm(n) == g).cloned().unwrap_or_else(|| title_case(&g)))
        .collect();
    if list.is_empty() { names.into_iter().take(8).collect() } else { list }
}

/// What the DJ says. Plain templates with plenty of variety.
mod script {
    use super::*;

    fn greeting() -> &'static str {
        match Local::now().hour() {
            5..=11 => "Good morning",
            12..=16 => "Good afternoon",
            17..=21 => "Good evening",
            _ => "Late night",
        }
    }

    /// Spoken form of a title: drops "(feat. …)", "[Explicit]", "- Remastered 2011" and similar clutter.
    fn say(title: &str) -> String {
        static BR: OnceLock<Regex> = OnceLock::new();
        static DASH: OnceLock<Regex> = OnceLock::new();
        let a = BR.get_or_init(|| Regex::new(r"\s*[\(\[][^\)\]]*[\)\]]").unwrap()).replace_all(title, "").to_string();
        let b = DASH
            .get_or_init(|| Regex::new(r"(?i)\s+-\s+(remaster|remastered|live|mono|stereo|single|radio|deluxe|\d{4}).*").unwrap())
            .replace(&a, "")
            .trim()
            .to_string();
        if b.is_empty() { title.to_string() } else { b }
    }

    /// "A, B, C" or "A & B" read as "A, B and C".
    fn say_artist(a: &str) -> String {
        static SPLIT: OnceLock<Regex> = OnceLock::new();
        let names: Vec<String> = SPLIT
            .get_or_init(|| Regex::new(r"(?i)\s*[;,]\s*|\s+&\s+|\s+and\s+").unwrap())
            .split(a)
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect();
        match names.len() {
            0 | 1 => a.to_string(),
            2 => format!("{} and {}", names[0], names[1]),
            n => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
        }
    }

    fn pick<'a>(options: &[&'a str]) -> &'a str {
        options[rand::thread_rng().gen_range(0..options.len())]
    }

    pub fn theme(req: &Request, picks: &[DjPick]) -> String {
        if req.kind == "auto" || req.kind.is_empty() {
            return picks
                .first()
                .map(|p| {
                    let mut c = p.why.chars();
                    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                })
                .unwrap_or_else(|| "A mix for right now".into());
        }
        req.label()
    }

    fn intro(req: &Request, t: &JfTrackDto) -> String {
        let up = format!("{}, by {}", say(&t.title), say_artist(&t.artist));
        let what = match req.kind.as_str() {
            "genre" => format!("Some {}, coming right up!", req.name),
            "era" => format!("Let's take a trip back to {}!", req.label),
            "tops" => "Your most played, back to back! Let's go!".to_string(),
            "mood" => format!("Something {}, just for you!", req.name),
            "song" => format!("You asked for {}! Here it is, and then more like it!", say(&req.title)),
            "artist" => format!("A whole set of {}, plus a few artists in their orbit!", req.name),
            "discover" => "Let's find you something new, right from your own library!".to_string(),
            "back" => "Time for a trip back through what you used to play!".to_string(),
            _ => pick(&[
                "I've put together a mix of what you usually love around now!",
                "Here's a mix that fits this time of day, just for you!",
                "I picked a few things I think you'll love right now!",
            ])
            .to_string(),
        };
        if req.kind == "song" { format!("{}! {what}", greeting()) } else { format!("{}! {what} Up first, {up}!", greeting()) }
    }

    /// What to say when this pick starts, or None to let the music speak.
    pub fn line_for(tag: &str, t: &JfTrackDto, note: Option<&str>, first: bool, req: &Request) -> Option<String> {
        if first {
            return Some(intro(req, t));
        }
        let up = format!("{}, by {}", say(&t.title), say_artist(&t.artist));
        if tag == "explore" {
            return Some(match rand::thread_rng().gen_range(0..3) {
                0 => format!("Here's something from your library you haven't played yet! {up}!"),
                1 => format!("Let's try something new! {up}. Skip it if it's not for you!"),
                _ => format!("Wildcard time! This one is {up}!"),
            });
        }
        if tag == "memory" {
            if let Some(n) = note {
                let mut c = n.chars();
                let n = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
                return Some(format!("{n}, you were really into {up}!"));
            }
        }
        if tag == "tops" {
            return Some(if rand::thread_rng().gen_bool(0.5) { format!("One of your most played! {up}!") } else { format!("You love this one! {up}!") });
        }
        None
    }
}

#[allow(dead_code)]
fn _unused(_: &Profile) {}

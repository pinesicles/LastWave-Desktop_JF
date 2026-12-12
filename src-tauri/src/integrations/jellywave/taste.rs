//! Taste engine, ported from the Android app so both learn the same way and share what they learn.
//!
//! It learns from what you actually do: finished songs raise artists and genres (more at the hours you usually
//! listen to them), early skips lower them. A skip fades after a few days, and fades slower each time you skip the
//! same thing again. Thumbs and category skips from the DJ count too.
//!
//! **Sync:** each device keeps its own play log and publishes it to the Jellyfin server (the user's custom prefs,
//! `jw.taste.<deviceId>.*`, gzip + base64 in 4000-character pieces). Every device reads the others' logs and learns
//! from the union, so the scores agree wherever you listen. Forgetting an artist/genre and "reset learning" are
//! synced too (newest change wins).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use base64::Engine;
use chrono::{Datelike, Local, TimeZone, Timelike, Weekday};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use regex::Regex;
use reqwest::Client;
use serde::Serialize;
use serde_json::{json, Value};

use crate::integrations::jellyfin::{self as jf, client};

const MAX_EVENTS: usize = 6000;
const PUSH_EVENTS: usize = 3000;
const MIN_EVENTS: usize = 20;
const DAY_MS: f64 = 86_400_000.0;
const DEVICE_NAME: &str = "LastWave Desktop";

// ---- names ----------------------------------------------------------------------------------------

/// Same normalisation as the phone (`TasteEngine.norm`): lowercase, runs of non-letters/digits become one space.
pub fn tnorm(s: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out
}

/// "A, B & C feat. D" -> ["a", "b", "c"] (at most three).
pub fn artists_of(raw: &str) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i),|&| feat\.? | ft\.? | x ").unwrap());
    re.split(raw).map(tnorm).filter(|s| !s.is_empty()).take(3).collect()
}

pub fn key_of(item_id: Option<&str>, artist: &str, title: &str) -> String {
    match item_id.filter(|i| !i.is_empty()) {
        Some(id) => format!("jf:{}", jf::plain_id(id)),
        None => format!("{}|{}", tnorm(artist), tnorm(title)),
    }
}

// ---- data -----------------------------------------------------------------------------------------

/// One finished (or skipped) play. `outcome`: 2 = played through, 1 = partly, 0 = skipped early.
#[derive(Clone, Debug, Default)]
pub struct Ev {
    pub ts: i64,
    pub key: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genres: Vec<String>,
    pub outcome: u8,
    pub listened_ms: i64,
    pub duration_ms: i64,
    /// Skipped, then came back soon after: the wrong moment rather than a bad song.
    pub returned: bool,
    pub activity: Option<String>,
}

impl Ev {
    fn artists(&self) -> Vec<String> {
        artists_of(&self.artist)
    }
    fn entities(&self) -> Vec<String> {
        self.artists().into_iter().map(|a| format!("a:{a}")).chain(self.genres.iter().map(|g| format!("g:{g}"))).collect()
    }
    fn to_wire(&self) -> Value {
        json!([
            self.ts, self.key, self.title, self.artist, self.album, self.genres.join("|"), self.outcome,
            self.listened_ms, self.duration_ms, self.returned as u8, self.activity
        ])
    }
    fn from_wire(v: &Value) -> Option<Ev> {
        let a = v.as_array()?;
        let s = |i: usize| a.get(i).and_then(Value::as_str).unwrap_or("").to_string();
        let n = |i: usize| a.get(i).and_then(Value::as_i64).unwrap_or(0);
        Some(Ev {
            ts: n(0),
            key: s(1),
            title: s(2),
            artist: s(3),
            album: s(4),
            genres: s(5).split('|').filter(|g| !g.is_empty()).map(str::to_string).collect(),
            outcome: n(6).clamp(0, 2) as u8,
            listened_ms: n(7),
            duration_ms: n(8),
            returned: n(9) == 1,
            activity: a.get(10).and_then(Value::as_str).filter(|x| !x.is_empty()).map(str::to_string),
        })
    }
}

/// A thumb or category skip from the DJ. `kind`: up, down or cat. Entities are "a:artist" / "g:genre".
#[derive(Clone, Debug)]
pub struct Fb {
    pub ts: i64,
    pub kind: String,
    pub entities: Vec<String>,
}

impl Fb {
    fn to_wire(&self) -> Value {
        json!([self.ts, self.kind, self.entities.join("|")])
    }
    fn from_wire(v: &Value) -> Option<Fb> {
        let a = v.as_array()?;
        Some(Fb {
            ts: a.first().and_then(Value::as_i64)?,
            kind: a.get(1).and_then(Value::as_str)?.to_string(),
            entities: a.get(2).and_then(Value::as_str).unwrap_or("").split('|').filter(|e| !e.is_empty()).map(str::to_string).collect(),
        })
    }
}

/// What one device has published.
#[derive(Clone, Debug, Default)]
struct Blob {
    name: String,
    at: i64,
    learn_from: i64,
    forgotten: Vec<String>,
    forgotten_at: i64,
    events: Vec<Ev>,
    feedback: Vec<Fb>,
}

impl Blob {
    fn to_json(&self, max_events: usize) -> Value {
        let skip = self.events.len().saturating_sub(max_events);
        json!({
            "v": 1, "n": self.name, "at": self.at, "from": self.learn_from, "fg": self.forgotten, "fgAt": self.forgotten_at,
            "e": self.events[skip..].iter().map(Ev::to_wire).collect::<Vec<_>>(),
            "f": self.feedback.iter().map(Fb::to_wire).collect::<Vec<_>>(),
        })
    }
    fn from_json(v: &Value) -> Blob {
        let arr = |k: &str| v.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
        Blob {
            name: v.get("n").and_then(Value::as_str).unwrap_or("").to_string(),
            at: v.get("at").and_then(Value::as_i64).unwrap_or(0),
            learn_from: v.get("from").and_then(Value::as_i64).unwrap_or(0),
            forgotten: arr("fg").iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            forgotten_at: v.get("fgAt").and_then(Value::as_i64).unwrap_or(0),
            events: arr("e").iter().filter_map(Ev::from_wire).collect(),
            feedback: arr("f").iter().filter_map(Fb::from_wire).collect(),
        }
    }
}

#[derive(Default)]
struct State {
    own: Blob,
    remote: HashMap<String, Blob>,
    last_saved: i64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static LAST_PUSHED: Mutex<String> = Mutex::new(String::new());
static GENRES: Mutex<Option<HashMap<String, Vec<String>>>> = Mutex::new(None);

fn file() -> Option<PathBuf> {
    let dir = dirs::data_dir()?.join("lastwave-jellywave");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("taste.json"))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn load_state() -> State {
    let mut st = State::default();
    st.own.name = DEVICE_NAME.into();
    let Some(v) = file().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        return st;
    };
    if let Some(o) = v.get("own") {
        st.own = Blob::from_json(o);
        st.own.name = DEVICE_NAME.into();
    }
    if let Some(r) = v.get("remote").and_then(Value::as_object) {
        for (k, b) in r {
            st.remote.insert(k.clone(), Blob::from_json(b));
        }
    }
    st
}

fn save_state(st: &mut State, force: bool) {
    let now = now_ms();
    if !force && now - st.last_saved < 20_000 {
        return;
    }
    st.last_saved = now;
    let remote: serde_json::Map<String, Value> = st.remote.iter().map(|(k, b)| (k.clone(), b.to_json(MAX_EVENTS))).collect();
    let v = json!({ "own": st.own.to_json(MAX_EVENTS), "remote": remote });
    if let Some(p) = file() {
        let _ = std::fs::write(p, v.to_string());
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = g.get_or_insert_with(load_state);
    f(st)
}

/// Everything the engine learns from: this device plus every other device, since the last reset, oldest first.
struct View {
    events: Vec<Ev>,
    feedback: Vec<Fb>,
    forgotten: HashSet<String>,
    devices: Vec<DeviceInfo>,
}

fn view(st: &State) -> View {
    let blobs: Vec<&Blob> = std::iter::once(&st.own).chain(st.remote.values()).collect();
    let from = blobs.iter().map(|b| b.learn_from).max().unwrap_or(0);
    let mut events: Vec<Ev> = blobs.iter().flat_map(|b| b.events.iter().cloned()).filter(|e| e.ts >= from).collect();
    events.sort_by_key(|e| e.ts);
    let skip = events.len().saturating_sub(MAX_EVENTS);
    let events = events.split_off(skip);
    let mut feedback: Vec<Fb> = blobs.iter().flat_map(|b| b.feedback.iter().cloned()).filter(|f| f.ts >= from).collect();
    feedback.sort_by_key(|f| f.ts);
    let newest = blobs.iter().max_by_key(|b| b.forgotten_at).map(|b| b.forgotten.clone()).unwrap_or_default();
    let mut devices = vec![DeviceInfo { name: DEVICE_NAME.into(), plays: st.own.events.len(), at: st.own.at, this_device: true }];
    for (id, b) in &st.remote {
        let _ = id;
        devices.push(DeviceInfo { name: if b.name.is_empty() { "Another device".into() } else { b.name.clone() }, plays: b.events.len(), at: b.at, this_device: false });
    }
    View { events, feedback, forgotten: newest.into_iter().collect(), devices }
}

// ---- learning -------------------------------------------------------------------------------------

/// Records a finished or skipped play. `genres` should already be normalised with [`tnorm`].
pub fn record(key: &str, title: &str, artist: &str, album: &str, genres: Vec<String>, position_ms: i64, duration_ms: i64, completed: bool) {
    if position_ms <= 0 || key.is_empty() {
        return;
    }
    let ratio = if duration_ms > 0 { (position_ms as f64 / duration_ms as f64).clamp(0.0, 1.0) } else { 1.0 };
    let outcome: u8 = if completed {
        2
    } else if position_ms < 30_000 || ratio < 0.35 {
        0
    } else {
        1
    };
    let now = now_ms();
    with(|st| {
        // Skipped this exact song in the last 20 minutes and now it's back: that skip was about the moment.
        if outcome >= 1 {
            if let Some(e) = st.own.events.iter_mut().rev().find(|e| e.key == key && e.outcome == 0 && !e.returned && now - e.ts < 20 * 60_000) {
                e.returned = true;
            }
        }
        st.own.events.push(Ev {
            ts: now,
            key: key.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            genres,
            outcome,
            listened_ms: position_ms,
            duration_ms,
            returned: false,
            activity: None,
        });
        if st.own.events.len() > MAX_EVENTS {
            st.own.events.remove(0);
        }
        st.own.at = now;
        save_state(st, false);
    });
}

pub fn feedback(kind: &str, entities: Vec<String>) {
    if entities.is_empty() {
        return;
    }
    let now = now_ms();
    with(|st| {
        st.own.feedback.push(Fb { ts: now, kind: kind.to_string(), entities });
        st.own.at = now;
        save_state(st, true);
    });
}

pub fn forget(entity: &str) {
    let now = now_ms();
    with(|st| {
        let mut set: HashSet<String> = view(st).forgotten;
        set.insert(entity.to_string());
        st.own.forgotten = set.into_iter().collect();
        st.own.forgotten_at = now;
        st.own.at = now;
        save_state(st, true);
    });
}

pub fn restore_forgotten() {
    let now = now_ms();
    with(|st| {
        st.own.forgotten.clear();
        st.own.forgotten_at = now;
        st.own.at = now;
        save_state(st, true);
    });
}

/// Forgets what suggestions learned, on every device. The play log stays.
pub fn reset() {
    let now = now_ms();
    with(|st| {
        st.own.learn_from = now;
        st.own.forgotten.clear();
        st.own.forgotten_at = now;
        st.own.at = now;
        save_state(st, true);
    });
}

pub fn cached_genres(key: &str) -> Option<Vec<String>> {
    GENRES.lock().ok()?.as_ref()?.get(key).cloned()
}

pub fn remember_genres(key: &str, genres: &[String]) {
    if let Ok(mut g) = GENRES.lock() {
        g.get_or_insert_with(HashMap::new).insert(key.to_string(), genres.to_vec());
    }
}

// ---- scoring --------------------------------------------------------------------------------------

#[derive(Default, Clone)]
struct Acc {
    pos: f64,
    neg: f64,
}

fn local_hour(ts: i64) -> (f64, bool) {
    match Local.timestamp_millis_opt(ts).single() {
        Some(t) => (t.hour() as f64 + t.minute() as f64 / 60.0, matches!(t.weekday(), Weekday::Sat | Weekday::Sun)),
        None => (12.0, false),
    }
}

fn skip_weight(e: &Ev) -> f64 {
    if e.listened_ms < 8_000 {
        1.0
    } else if e.listened_ms < 30_000 {
        0.8
    } else {
        0.5
    }
}

pub struct Profile {
    artist: HashMap<String, Acc>,
    genre: HashMap<String, Acc>,
    last_artist: HashMap<String, i64>,
    last_track: HashMap<String, i64>,
    pub now: i64,
}

fn score_of(a: Option<&Acc>) -> f64 {
    match a {
        None => 0.0,
        Some(a) => (a.pos / 2.5).tanh() - 0.9 * (a.neg / 1.5).tanh(),
    }
}

fn evidence_of(a: Option<&Acc>) -> f64 {
    a.map(|a| a.pos + a.neg).unwrap_or(0.0)
}

impl Profile {
    fn build(evs: &[Ev], fbs: &[Fb], forgotten: &HashSet<String>, now: i64) -> Profile {
        let mut p = Profile { artist: HashMap::new(), genre: HashMap::new(), last_artist: HashMap::new(), last_track: HashMap::new(), now };
        let (now_hour, now_weekend) = local_hour(now);

        // Skip streaks (newest first): skips in a row with no full listen in between.
        let mut streak: HashMap<String, u32> = HashMap::new();
        let mut done: HashSet<String> = HashSet::new();
        for e in evs.iter().rev() {
            for k in e.entities() {
                if done.contains(&k) {
                    continue;
                }
                if e.outcome == 0 && !e.returned {
                    *streak.entry(k).or_insert(0) += 1;
                } else {
                    done.insert(k);
                }
            }
        }

        for e in evs {
            let age_days = (now - e.ts) as f64 / DAY_MS;
            let (h, weekend) = local_hour(e.ts);
            let d = (h - now_hour).abs();
            let d = d.min(24.0 - d);
            let cw = (0.35 + 0.65 * (-(d * d) / (2.0 * 2.5 * 2.5)).exp()) * if weekend == now_weekend { 1.0 } else { 0.8 };
            for k in e.entities() {
                if forgotten.contains(&k) {
                    continue;
                }
                let is_artist = k.starts_with("a:");
                let acc = if is_artist { &mut p.artist } else { &mut p.genre }.entry(k[2..].to_string()).or_default();
                if e.outcome >= 1 {
                    acc.pos += if e.outcome == 2 { 1.0 } else { 0.35 } * 0.5f64.powf(age_days / 45.0) * cw;
                } else if e.returned {
                    // Skipped, then came back: not a dislike. A small plus for the artist, nothing against the genre.
                    if is_artist {
                        acc.pos += 0.15 * 0.5f64.powf(age_days / 45.0);
                    }
                } else {
                    // 3 days, then 6, 12, 24 as skips of the same thing pile up.
                    let half_life = 3.0 * 2f64.powi(streak.get(&k).copied().unwrap_or(1).min(4) as i32 - 1);
                    acc.neg += skip_weight(e) * 0.5f64.powf(age_days / half_life) * cw.sqrt();
                }
            }
            for a in e.artists() {
                p.last_artist.insert(a, e.ts);
            }
            p.last_track.insert(e.key.clone(), e.ts);
        }

        // Thumbs and category skips from the DJ. Category skips only count near the hour they happened ("not now")
        // and pile up when the same category is skipped again within two weeks ("not this one").
        let mut cat_count: HashMap<String, u32> = HashMap::new();
        for f in fbs.iter().filter(|f| f.kind == "cat" && (now - f.ts) as f64 / DAY_MS < 14.0) {
            for k in &f.entities {
                *cat_count.entry(k.clone()).or_insert(0) += 1;
            }
        }
        for f in fbs {
            let age_days = (now - f.ts) as f64 / DAY_MS;
            let (h, _) = local_hour(f.ts);
            let d = (h - now_hour).abs();
            let d = d.min(24.0 - d);
            for k in &f.entities {
                if forgotten.contains(k) {
                    continue;
                }
                let acc = if k.starts_with("a:") { &mut p.artist } else { &mut p.genre }.entry(k[2..].to_string()).or_default();
                match f.kind.as_str() {
                    "up" => acc.pos += 0.6 * 0.5f64.powf(age_days / 30.0) * (0.4 + 0.6 * (-(d * d) / 18.0).exp()),
                    "down" => acc.neg += 0.8 * 0.5f64.powf(age_days / 21.0) * (0.4 + 0.6 * (-(d * d) / 18.0).exp()),
                    "cat" => {
                        let c = cat_count.get(k).copied().unwrap_or(1) as f64;
                        acc.neg += 0.7 * (1.0 + 0.5 * (c - 1.0)).min(2.5) * 0.5f64.powf(age_days / 14.0) * (-(d * d) / 4.5).exp();
                    }
                    _ => {}
                }
            }
        }
        p
    }

    pub fn artist_score(&self, name: &str) -> f64 {
        score_of(self.artist.get(name))
    }
    pub fn genre_score(&self, name: &str) -> f64 {
        score_of(self.genre.get(name))
    }
    pub fn genre_evidence(&self, name: &str) -> f64 {
        evidence_of(self.genre.get(name))
    }
    pub fn genre_scores(&self) -> Vec<(String, f64)> {
        self.genre.iter().map(|(k, v)| (k.clone(), score_of(Some(v)))).collect()
    }
    pub fn artist_scores(&self) -> Vec<(String, f64)> {
        self.artist.iter().map(|(k, v)| (k.clone(), score_of(Some(v)))).collect()
    }

    /// Higher = more likely to be wanted right now. `explore` raises the pull of things you haven't heard much.
    pub fn score(&self, key: &str, artist: &str, genres: &[String], favourite: bool, explore: f64) -> f64 {
        let artists = artists_of(artist);
        let a = artists.iter().take(2).map(|x| self.artist_score(x)).fold(f64::NEG_INFINITY, f64::max);
        let a = if a.is_finite() { a } else { 0.0 };
        let g = if genres.is_empty() { 0.0 } else { genres.iter().map(|x| self.genre_score(x)).sum::<f64>() / genres.len() as f64 };
        let base = if genres.is_empty() { a } else { 0.55 * a + 0.45 * g };
        let evid = artists.iter().take(1).map(|x| evidence_of(self.artist.get(x))).sum::<f64>()
            + genres.iter().take(2).map(|x| evidence_of(self.genre.get(x))).sum::<f64>();
        let mut s = base + if favourite { 0.2 } else { 0.0 } + explore * 0.35 / (1.0 + evid);
        if let Some(t) = artists.first().and_then(|x| self.last_artist.get(x)) {
            if self.now - t < 45 * 60_000 {
                s -= 0.35;
            }
        }
        if let Some(t) = self.last_track.get(key) {
            if self.now - t < 24 * 3_600_000 {
                s -= 1.2;
            }
        }
        s
    }

    pub fn last_played(&self, key: &str) -> Option<i64> {
        self.last_track.get(key).copied()
    }
}

/// The current profile (all devices merged) and whether there is enough history to trust it.
pub fn profile() -> (Profile, bool) {
    with(|st| {
        let v = view(st);
        let p = Profile::build(&v.events, &v.feedback, &v.forgotten, now_ms());
        (p, v.events.len() >= MIN_EVENTS)
    })
}

// ---- "what I've learned" ----------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LearnedItem {
    pub name: String,
    pub detail: String,
    pub entity: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayLearned {
    pub label: String,
    pub hours: String,
    pub plays: usize,
    pub genres: Vec<LearnedItem>,
    pub artists: Vec<LearnedItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub name: String,
    pub plays: usize,
    pub at: i64,
    pub this_device: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Learned {
    pub plays: usize,
    pub days: i64,
    pub ready: bool,
    pub day_parts: Vec<DayLearned>,
    pub loved: Vec<LearnedItem>,
    pub avoided: Vec<LearnedItem>,
    pub returned: Vec<LearnedItem>,
    pub category_skips: Vec<LearnedItem>,
    pub thumbs_up: usize,
    pub thumbs_down: usize,
    pub forgotten: Vec<LearnedItem>,
    pub devices: Vec<DeviceInfo>,
}

#[derive(Default)]
struct Tally {
    plays: u32,
    full: u32,
    skips: u32,
    weight: f64,
}

fn pretty(entity: &str) -> String {
    entity
        .get(2..)
        .unwrap_or("")
        .split(' ')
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

fn part_of(hour: u32) -> usize {
    match hour {
        5..=10 => 0,
        11..=16 => 1,
        17..=21 => 2,
        _ => 3,
    }
}

pub fn learned() -> Learned {
    with(|st| {
        let v = view(st);
        let now = now_ms();
        let profile = Profile::build(&v.events, &v.feedback, &v.forgotten, now);
        let mut overall: HashMap<String, Tally> = HashMap::new();
        let mut parts: [HashMap<String, Tally>; 4] = Default::default();
        let mut part_plays = [0usize; 4];
        for e in &v.events {
            let part = Local.timestamp_millis_opt(e.ts).single().map(|t| part_of(t.hour())).unwrap_or(1);
            part_plays[part] += 1;
            let keys: Vec<String> = e.artists().into_iter().take(1).map(|a| format!("a:{a}")).chain(e.genres.iter().map(|g| format!("g:{g}"))).collect();
            for k in keys {
                if v.forgotten.contains(&k) {
                    continue;
                }
                for map in [&mut overall, &mut parts[part]] {
                    let t = map.entry(k.clone()).or_default();
                    t.plays += 1;
                    if e.outcome == 2 {
                        t.full += 1;
                        t.weight += 1.0;
                    } else if e.outcome == 1 {
                        t.weight += 0.35;
                    } else if !e.returned {
                        t.skips += 1;
                    }
                }
            }
        }
        let item = |k: &str, detail: String| LearnedItem { name: pretty(k), detail, entity: Some(k.to_string()) };
        let labels = [("Morning", "5am–11am"), ("Afternoon", "11am–5pm"), ("Evening", "5pm–10pm"), ("Night", "10pm–5am")];
        let day_parts = labels
            .iter()
            .enumerate()
            .map(|(i, (label, hours))| {
                let top = |prefix: &str| {
                    let mut l: Vec<(&String, &Tally)> = parts[i].iter().filter(|(k, t)| k.starts_with(prefix) && t.weight > 0.5).collect();
                    l.sort_by(|a, b| b.1.weight.partial_cmp(&a.1.weight).unwrap_or(std::cmp::Ordering::Equal));
                    l.into_iter().take(3).map(|(k, t)| item(k, format!("{} full plays", t.full))).collect::<Vec<_>>()
                };
                DayLearned { label: label.to_string(), hours: hours.to_string(), plays: part_plays[i], genres: top("g:"), artists: top("a:") }
            })
            .collect();

        let mut loved: Vec<(&String, f64)> = overall
            .iter()
            .filter(|(_, t)| t.plays >= 3)
            .map(|(k, _)| (k, if let Some(a) = k.strip_prefix("a:") { profile.artist_score(a) } else { profile.genre_score(&k[2..]) }))
            .filter(|(_, s)| *s > 0.4)
            .collect();
        loved.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let loved = loved
            .into_iter()
            .take(8)
            .map(|(k, _)| item(k, format!("{} full plays, {} skips", overall[k].full, overall[k].skips)))
            .collect();

        let mut avoided: Vec<(&String, &Tally)> = overall.iter().filter(|(_, t)| t.skips >= 3 && t.skips as f64 >= t.plays as f64 * 0.5).collect();
        avoided.sort_by(|a, b| b.1.skips.cmp(&a.1.skips));
        let avoided = avoided.into_iter().take(8).map(|(k, t)| item(k, format!("skipped {} of {} plays", t.skips, t.plays))).collect();

        let mut ret: HashMap<&str, (usize, &Ev)> = HashMap::new();
        for e in v.events.iter().filter(|e| e.returned) {
            let slot = ret.entry(e.key.as_str()).or_insert((0, e));
            slot.0 += 1;
            if e.ts > slot.1.ts {
                slot.1 = e;
            }
        }
        let mut ret: Vec<(usize, &Ev)> = ret.into_values().collect();
        ret.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.ts.cmp(&a.1.ts)));
        let returned = ret
            .into_iter()
            .take(8)
            .map(|(_, e)| LearnedItem { name: e.title.clone(), detail: format!("{} · skipped, then came back", e.artist), entity: None })
            .collect();

        let mut cats: HashMap<&str, usize> = HashMap::new();
        for f in v.feedback.iter().filter(|f| f.kind == "cat") {
            for e in &f.entities {
                *cats.entry(e.as_str()).or_insert(0) += 1;
            }
        }
        let mut cats: Vec<(&str, usize)> = cats.into_iter().collect();
        cats.sort_by(|a, b| b.1.cmp(&a.1));
        let category_skips = cats.into_iter().take(8).map(|(k, c)| item(k, format!("skipped as a category {c}×"))).collect();

        let first = v.events.first().map(|e| e.ts).unwrap_or(now);
        let mut forgotten: Vec<LearnedItem> = v.forgotten.iter().map(|k| item(k, "not used for suggestions".into())).collect();
        forgotten.sort_by(|a, b| a.name.cmp(&b.name));
        Learned {
            plays: v.events.len(),
            days: (now - first) / 86_400_000 + 1,
            ready: v.events.len() >= MIN_EVENTS,
            day_parts,
            loved,
            avoided,
            returned,
            category_skips,
            thumbs_up: v.feedback.iter().filter(|f| f.kind == "up").count(),
            thumbs_down: v.feedback.iter().filter(|f| f.kind == "down").count(),
            forgotten,
            devices: v.devices,
        }
    })
}

// ---- sync -----------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub devices: usize,
    pub pushed: bool,
}

fn encode(blob: &Value) -> Result<String, String> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(blob.to_string().as_bytes()).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(gz.finish().map_err(|e| e.to_string())?))
}

fn decode(text: &str) -> Option<Value> {
    let raw = base64::engine::general_purpose::STANDARD.decode(text.trim()).ok()?;
    let mut json = String::new();
    GzDecoder::new(&raw[..]).read_to_string(&mut json).ok()?;
    serde_json::from_str(&json).ok()
}

/// Reads the other devices' logs, then publishes this one if it changed.
pub async fn sync(http: &Client) -> Result<SyncReport, String> {
    let s = jf::require_session()?;
    let prefs = client::custom_prefs(http, &s).await?;
    let own_prefix = format!("jw.taste.{}.", s.device_id);

    let mut fetched: HashMap<String, Blob> = HashMap::new();
    for (k, v) in &prefs {
        let Some(dev) = k.strip_prefix("jw.taste.").and_then(|r| r.strip_suffix(".n")) else { continue };
        if dev == s.device_id {
            continue;
        }
        let Some(n) = v.as_str().and_then(|n| n.parse::<usize>().ok()) else { continue };
        let mut text = String::new();
        let mut complete = true;
        for i in 0..n {
            match prefs.get(&format!("jw.taste.{dev}.{i}")).and_then(Value::as_str) {
                Some(p) => text.push_str(p),
                None => {
                    complete = false;
                    break;
                }
            }
        }
        if !complete {
            continue;
        }
        if let Some(b) = decode(&text) {
            fetched.insert(dev.to_string(), Blob::from_json(&b));
        }
    }
    let devices = fetched.len() + 1;
    let (mine, keep_old) = with(|st| {
        // A device whose pieces were mid-write keeps its previous copy.
        let missing: Vec<String> = st.remote.keys().filter(|k| !fetched.contains_key(*k) && prefs.contains_key(&format!("jw.taste.{k}.n"))).cloned().collect();
        let keep: Vec<(String, Blob)> = missing.into_iter().filter_map(|k| st.remote.get(&k).cloned().map(|b| (k, b))).collect();
        (st.own.to_json(PUSH_EVENTS), keep)
    });
    with(|st| {
        st.remote = fetched;
        for (k, b) in keep_old {
            st.remote.insert(k, b);
        }
        save_state(st, true);
    });

    let encoded = encode(&mine)?;
    let unchanged = LAST_PUSHED.lock().map(|l| *l == encoded).unwrap_or(false)
        && prefs.contains_key(&format!("jw.taste.{}.n", s.device_id));
    if unchanged {
        return Ok(SyncReport { devices, pushed: false });
    }
    let mut changes: Vec<(String, Option<String>)> = prefs.keys().filter(|k| k.starts_with(&own_prefix)).map(|k| (k.clone(), None)).collect();
    let chars: Vec<char> = encoded.chars().collect();
    let pieces: Vec<String> = chars.chunks(4000).map(|c| c.iter().collect()).collect();
    changes.push((format!("{own_prefix}n"), Some(pieces.len().to_string())));
    for (i, p) in pieces.into_iter().enumerate() {
        changes.push((format!("{own_prefix}{i}"), Some(p)));
    }
    // `update_custom_prefs` applies in order, so the removals above are replaced by the sets that follow.
    client::update_custom_prefs(http, &s, &changes).await?;
    if let Ok(mut l) = LAST_PUSHED.lock() {
        *l = encoded;
    }
    Ok(SyncReport { devices, pushed: true })
}

// ---- history queries for the DJ -------------------------------------------------------------------

/// Plays between two times (epoch ms), oldest first, from every device.
pub fn plays_between(from: i64, to: i64) -> Vec<Ev> {
    with(|st| view(st).events.into_iter().filter(|e| e.ts >= from && e.ts < to).collect())
}

pub fn first_play_ts() -> Option<i64> {
    with(|st| view(st).events.first().map(|e| e.ts))
}

/// What not to repeat: `recent` = played in the last 6 hours or skipped in the last 4 days; `heard` = ever played.
pub struct Seen {
    pub recent: HashSet<String>,
    pub heard: HashSet<String>,
}

pub fn seen() -> Seen {
    let now = now_ms();
    with(|st| {
        let v = view(st);
        let mut recent = HashSet::new();
        let mut heard = HashSet::new();
        for e in &v.events {
            heard.insert(e.key.clone());
            let age = now - e.ts;
            if (e.outcome >= 1 && age < 6 * 3_600_000) || (e.outcome == 0 && !e.returned && age < 4 * 86_400_000) {
                recent.insert(e.key.clone());
            }
        }
        Seen { recent, heard }
    })
}

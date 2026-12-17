//! Reads the JellyWave "account" blob the Android app keeps on your Jellyfin server (in your user's display
//! preferences, under `jw.acc.*`): Last.fm, Spotify, YouTube Music, ListenBrainz, Genius and DroppedNeedle in one
//! encrypted package. The key comes from your Jellyfin password (PBKDF2-SHA256, 150k rounds), so this runs at sign-in
//! or when you press "Restore" and type the password; the password itself is never stored.
//!
//! Desktop only reads the blob. Writing it back would overwrite the phone's settings with the desktop's.

use std::io::Read;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use flate2::read::GzDecoder;
use serde::Serialize;
use serde_json::Value;

use crate::integrations::jellyfin::{client, JfSession};

/// What the UI needs to finish the job: credentials that go through existing commands
/// (`yt_connect_cookies`, `spotify_connect_sp_dc`) rather than being stored here.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountPull {
    /// "none" (no blob on the server), "ok", "wrongPassword" or "failed".
    pub outcome: String,
    pub genius: bool,
    pub dropped_needle: bool,
    pub listen_brainz: bool,
    pub gemini: bool,
    pub last_fm: bool,
    pub spotify_sp_dc: Option<String>,
    pub yt_cookies: Option<String>,
    pub yt_page_id: Option<String>,
}

pub fn outcome(o: &str) -> AccountPull {
    AccountPull { outcome: o.to_string(), ..Default::default() }
}

fn derive(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), salt, 150_000, &mut key);
    key
}

/// `JW1.` + base64(salt[16] + iv[12] + AES-GCM(gzip(json))).
fn open(blob: &str, password: &str) -> Result<String, ()> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(blob.trim_start_matches("JW1.").trim())
        .map_err(|_| ())?;
    if raw.len() < 16 + 12 + 16 {
        return Err(());
    }
    let key = derive(password, &raw[..16]);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| ())?;
    let plain = cipher
        .decrypt(Nonce::from_slice(&raw[16..28]), &raw[28..])
        .map_err(|_| ())?;
    let mut json = String::new();
    GzDecoder::new(&plain[..]).read_to_string(&mut json).map_err(|_| ())?;
    Ok(json)
}

/// The blob is stored in 4000-character chunks: `jw.acc.n` is the count, `jw.acc.0..n-1` the pieces.
async fn read_blob(http: &reqwest::Client, s: &JfSession) -> Result<Option<String>, String> {
    let url_path = "DisplayPreferences/jellywave";
    let body = client::raw_get(
        http,
        s,
        url_path,
        &[("userId", s.user_id.clone()), ("client", "jellywave".to_string())],
    )
    .await?;
    let v: Value = serde_json::from_str(&body).map_err(|_| "Unexpected response from server".to_string())?;
    let Some(cp) = v.get("CustomPrefs").and_then(Value::as_object) else { return Ok(None) };
    let Some(n) = cp.get("jw.acc.n").and_then(Value::as_str).and_then(|n| n.parse::<usize>().ok()) else {
        return Ok(None);
    };
    let mut out = String::new();
    for i in 0..n {
        match cp.get(&format!("jw.acc.{i}")).and_then(Value::as_str) {
            Some(part) => out.push_str(part),
            None => return Ok(None),
        }
    }
    Ok(Some(out))
}

/// Value of `[type, value]` entries in the snapshot, as a string.
fn entry(group: Option<&Value>, key: &str) -> Option<String> {
    let arr = group?.get(key)?.as_array()?;
    match arr.get(1)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        _ => None,
    }
}

pub struct Decoded {
    pub genius_token: Option<String>,
    /// Gemini API key and the model name the phone uses, from the "lyric model" group.
    pub gemini: Option<(String, Option<String>)>,
    pub dn: Option<(String, String, String, Option<String>, String)>, // url, user, password, token, role
    pub lb: Option<(String, String, String)>,                          // token, user, server
    pub lastfm_keys: Option<(String, String)>,
    pub lastfm_session: Option<(String, String)>,
    pub sp_dc: Option<String>,
    pub yt_cookies: Option<String>,
    pub yt_page_id: Option<String>,
}

pub fn decode(json: &str) -> Option<Decoded> {
    let root: Value = serde_json::from_str(json).ok()?;
    let d = root.get("d");
    let p = root.get("p");
    let genius = p.and_then(|p| p.get("jw_genius"));
    let dn = match (entry(d, "dn_url"), entry(d, "dn_user"), entry(d, "dn_pass")) {
        (Some(u), Some(us), Some(pw)) => Some((u, us, pw, entry(d, "dn_token"), entry(d, "dn_role").unwrap_or_default())),
        _ => None,
    };
    let lb = entry(d, "lw_lb_token")
        .map(|t| (t, entry(d, "lw_lb_user").unwrap_or_default(), entry(d, "lw_lb_server").unwrap_or_default()));
    Some(Decoded {
        genius_token: entry(genius, "token"),
        gemini: {
            let g = p.and_then(|p| p.get("jw_lyric_model"));
            entry(g, "gemini_key").map(|k| (k, entry(g, "gemini_model")))
        },
        dn,
        lb,
        lastfm_keys: entry(d, "lw_apikey").zip(entry(d, "lw_apisecret")),
        lastfm_session: entry(d, "lw_sessionkey").zip(entry(d, "lw_username")),
        sp_dc: entry(d, "spotify_sp_dc"),
        yt_cookies: entry(d, "ytm_cookies"),
        yt_page_id: entry(d, "ytm_page_id"),
    })
}

/// Downloads and decrypts the blob. `Ok(None)` means there is none on the server yet.
pub async fn fetch(http: &reqwest::Client, s: &JfSession, password: &str) -> Result<Option<Decoded>, AccountPull> {
    let blob = match read_blob(http, s).await {
        Ok(Some(b)) => b,
        Ok(None) => return Ok(None),
        Err(_) => return Err(outcome("failed")),
    };
    let json = open(&blob, password).map_err(|_| outcome("wrongPassword"))?;
    decode(&json).map(Some).ok_or_else(|| outcome("failed"))
}

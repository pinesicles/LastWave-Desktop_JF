//! "What the lyrics mean" from Gemini. The API key is the one you added on the phone; it travels in the encrypted account
//! blob on your Jellyfin server (see `account_sync`) and is kept here in the OS keyring, never in a plain file.
//! The same prompt as the phone app is used, so the answers match.

use std::time::Duration;

use serde_json::{json, Value};

use crate::storage::secure_store::SecureStore;

const KEY_API: &str = "gemini_api_key";
const KEY_MODEL: &str = "gemini_model";
const DEFAULT_MODEL: &str = "gemini-3.6-flash";

pub fn key(secure: &SecureStore) -> Option<String> {
    secure.read(KEY_API).filter(|k| !k.trim().is_empty())
}

pub fn save(secure: &SecureStore, key: &str, model: Option<&str>) {
    secure.write(KEY_API, Some(key.trim()));
    if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty()) {
        secure.write(KEY_MODEL, Some(m));
    }
}

pub fn clear(secure: &SecureStore) {
    secure.delete(KEY_API);
    secure.delete(KEY_MODEL);
}

fn model(secure: &SecureStore) -> String {
    secure
        .read(KEY_MODEL)
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL.to_string())
}

fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub async fn explain(
    http: &reqwest::Client,
    secure: &SecureStore,
    title: &str,
    artist: &str,
    lyrics: &str,
    extra: Option<&str>,
) -> Result<String, String> {
    let key = key(secure).ok_or_else(|| {
        "No Gemini key yet. Add it on your phone, then press Restore on the desktop.".to_string()
    })?;
    let model = model(secure);
    if lyrics.trim().is_empty() {
        return Err("There are no lyrics to explain for this song.".into());
    }
    let ask = format!(
        "Song: \"{title}\" by {artist}\nLyrics:\n{}\n{}\nIn two short paragraphs of plain English, say what this song is about and what its tone is. \
         If the lyrics are in another language, explain slang and cultural references. \
         Say clearly whether it is serious or humour, parody or shock-value. Don't quote the lyrics beyond a few words, don't invent facts, and say so if you can't tell.",
        clip(lyrics, 6000),
        extra
            .filter(|e| !e.trim().is_empty())
            .map(|e| format!("\nWhat others have written about it:\n{}\n", clip(e, 1500)))
            .unwrap_or_default(),
    );
    let resp = http
        .post(format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
        ))
        .header("x-goog-api-key", key)
        .timeout(Duration::from_secs(120))
        .json(&json!({ "contents": [{ "parts": [{ "text": ask }] }] }))
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "Gemini took too long to answer.".to_string()
            } else {
                "Couldn't reach Gemini. Check your connection.".to_string()
            }
        })?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let why = body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .map(|m| format!(" \u{201c}{}\u{201d}", clip(m, 200)))
            .unwrap_or_default();
        let short = match status.as_u16() {
            400 | 401 | 403 => "Gemini turned the key down.".to_string(),
            404 => format!("Gemini doesn't know the model \u{201c}{model}\u{201d}."),
            429 => format!("Gemini's free limit for \u{201c}{model}\u{201d} is used up (or 0)."),
            c => format!("Gemini answered {c}."),
        };
        return Err(short + &why);
    }
    let text: String = body
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    let text = text.replace('*', "").trim().to_string();
    if text.is_empty() {
        Err("Gemini gave no answer (it may have refused this song).".into())
    } else {
        Ok(text)
    }
}

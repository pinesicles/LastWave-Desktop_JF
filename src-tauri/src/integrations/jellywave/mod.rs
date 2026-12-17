//! JellyWave extras that sit next to the Jellyfin source: Genius (behind the song), DroppedNeedle (album
//! requests) and the ListenBrainz extras (loves, recommendations). Ported from the Android app's
//! `GeniusClient`, `DroppedNeedleClient` and `ListenBrainzClient`.

pub mod account_sync;
pub mod behind;
pub mod dj;
pub mod dropped_needle;
pub mod gemini;
pub mod genius;
pub mod leftovers;
pub mod listenbrainz;
pub mod taste;

use serde_json::Value;

/// A non-blank string field, or `None` for missing / null / empty.
pub(crate) fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Lowercase letters and digits only. Good enough to compare titles and artists across spellings.
pub(crate) fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// "A, B & C feat. D" -> "A".
pub(crate) fn main_artist(artist: &str) -> String {
    let lower = artist.to_lowercase();
    let mut end = artist.len();
    for sep in [",", " & ", " feat", " ft.", " ft ", " x ", " with ", " and ", ";", " / "] {
        if let Some(i) = lower.find(sep) {
            end = end.min(i);
        }
    }
    artist.get(..end).unwrap_or(artist).trim().to_string()
}

/// Removes "(…)" and "[…]" groups: "Song (Remastered 2011)" -> "Song".
pub(crate) fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

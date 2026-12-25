//! Jamendo: free streaming from independent artists (https://www.jamendo.com).
//! Catalogue reads need a free developer client_id (devportal.jamendo.com),
//! supplied via the JAMENDO_CLIENT_ID environment variable — there is no keyless
//! public API. Like Audius, audio is fetched into memory only for this session
//! (the downloadable copy only when the track's audiodownload_allowed is true).

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEME: &str = "jam://";
const API: &str = "https://api.jamendo.com/v3.0";
/// Longer uploads are usually hour-long DJ mixes: too big to hold in memory as a deck track.
pub const MAX_SECONDS: f64 = 15.0 * 60.0;
const MAX_BYTES: u64 = 60 * 1024 * 1024;
const CACHE_ITEMS: usize = 24;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct JamTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub handle: String,
    pub genre: String,
    pub mood: String,
    pub duration: f64,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub license: Option<String>,
    pub artwork: Option<String>,
    /// Page on jamendo.com (for attribution).
    pub url: String,
    pub plays: u64,
    /// Library id if it's already been added.
    #[serde(default)]
    pub track_id: Option<i64>,
    /// Stream (or allowed download) URL to fetch the audio from.
    #[serde(default)]
    pub audio_url: String,
}

fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(8)).timeout_read(Duration::from_secs(30)).build())
}

fn client_id() -> Result<String> {
    std::env::var("JAMENDO_CLIENT_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("Jamendo needs a free client_id: set the JAMENDO_CLIENT_ID environment variable (get one at devportal.jamendo.com)"))
}

fn parse_with_min(t: &Value, min_secs: f64) -> Option<JamTrack> {
    let duration = t["duration"].as_f64()?;
    if duration < min_secs || duration > MAX_SECONDS {
        return None;
    }
    let audio = t["audio"].as_str().unwrap_or("").trim();
    let download = t["audiodownload"].as_str().unwrap_or("").trim();
    let allowed = t["audiodownload_allowed"].as_bool().unwrap_or(false);
    let audio_url = if allowed && !download.is_empty() { download } else { audio };
    if audio_url.is_empty() {
        return None;
    }
    let s = |v: &Value| v.as_str().unwrap_or("").trim().to_string();
    let id = match &t["id"] {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    let genre = t["musicinfo"]["tags"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some(JamTrack {
        id: format!("jam:{id}"),
        title: s(&t["name"]),
        artist: s(&t["artist_name"]),
        handle: "jamendo.com".into(),
        genre,
        mood: String::new(),
        duration,
        bpm: t["musicinfo"]["bpm"].as_f64().filter(|b| *b > 0.0),
        key: None,
        license: crate::ia::humanize_license(&s(&t["license_ccurl"])),
        artwork: t["image"].as_str().filter(|s| !s.is_empty()).map(String::from),
        url: s(&t["shareurl"]),
        plays: 0,
        track_id: None,
        audio_url: audio_url.to_string(),
    })
}

/// Wire ids carry a "jam:" prefix (the frontend routes on it); backend boundaries strip it.
pub fn raw_id(id: &str) -> &str {
    id.strip_prefix("jam:").unwrap_or(id)
}

/// ureq errors can embed the request URL (with client_id) — never surface it.
fn scrub(s: String) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(i) = rest.find("client_id=") {
        out.push_str(&rest[..i]);
        out.push_str("client_id=REDACTED");
        let after = &rest[i + "client_id=".len()..];
        let end = after.find(|c: char| c == '&' || c.is_whitespace()).unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// Jamendo reports failures (bad key, quota) in the envelope on HTTP 200, not as HTTP errors.
fn check_headers(v: &Value) -> Result<()> {
    if v["headers"]["status"].as_str() == Some("failed") {
        let msg = v["headers"]["error_message"].as_str().unwrap_or("unknown error");
        return Err(anyhow!("Jamendo: {msg}"));
    }
    Ok(())
}

#[allow(dead_code)] // used by tests; search/track go through parse_with_min
fn parse(t: &Value) -> Option<JamTrack> {
    parse_with_min(t, 30.0)
}

pub fn search(query: &str, limit: usize) -> Result<Vec<JamTrack>> {
    search_min(query, limit, 30.0)
}

pub fn search_min(query: &str, limit: usize, min_secs: f64) -> Result<Vec<JamTrack>> {
    let v: Value = agent()
        .get(&format!("{API}/tracks/"))
        .query("client_id", &client_id()?)
        .query("format", "json")
        .query("search", query)
        .query("limit", &(limit * 2).min(100).to_string())
        .query("include", "licenses").query("include", "musicinfo")
        .call()
        .map_err(|e| anyhow!("Jamendo search failed: {}", scrub(e.to_string())))?
        .into_json()
        .map_err(|e| anyhow!("Jamendo search failed: {}", scrub(e.to_string())))?;
    check_headers(&v)?;
    let list = v["results"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().filter_map(|t| parse_with_min(t, min_secs)).take(limit).collect())
}

pub fn track(id: &str) -> Result<JamTrack> {
    let id = raw_id(id);
    let v: Value = agent()
        .get(&format!("{API}/tracks/"))
        .query("client_id", &client_id()?)
        .query("format", "json")
        .query("id", id)
        .query("include", "licenses").query("include", "musicinfo")
        .call()
        .map_err(|e| anyhow!("Jamendo track {id}: {}", scrub(e.to_string())))?
        .into_json()
        .map_err(|e| anyhow!("Jamendo track {id}: {}", scrub(e.to_string())))?;
    check_headers(&v)?;
    v["results"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|t| parse_with_min(t, 0.0))
        .ok_or_else(|| anyhow!("that Jamendo track can't be streamed (removed, or outside the playable length)"))
}

type Cache = Mutex<(HashMap<String, (Arc<Vec<u8>>, String)>, VecDeque<String>)>;
fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The track's audio + its file extension (from the resolved audio URL), fetched once
/// per session and kept in memory (like Audius) — one track() resolution per fetch.
pub fn fetch_audio_ext(id: &str) -> Result<(Arc<Vec<u8>>, String)> {
    let id = raw_id(id);
    if let Some(v) = cache().lock().0.get(id) {
        return Ok(v.clone());
    }
    let t = track(id)?;
    let ext = crate::decode::ext_from_url(&t.audio_url).unwrap_or_else(|| "mp3".to_string());
    let resp = agent()
        .get(&t.audio_url)
        .call()
        .map_err(|e| anyhow!("couldn't stream from Jamendo: {}", scrub(e.to_string())))?;
    let mut buf = Vec::new();
    resp.into_reader().take(MAX_BYTES).read_to_end(&mut buf)?;
    if buf.len() < 10_000 {
        return Err(anyhow!("Jamendo returned no audio for {id}"));
    }
    let v = (Arc::new(buf), ext);
    let mut c = cache().lock();
    c.0.insert(id.to_string(), v.clone());
    c.1.push_back(id.to_string());
    while c.1.len() > CACHE_ITEMS {
        if let Some(old) = c.1.pop_front() {
            c.0.remove(&old);
        }
    }
    Ok(v)
}

pub fn fetch_audio(id: &str) -> Result<Arc<Vec<u8>>> {
    fetch_audio_ext(id).map(|(b, _)| b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_track_and_prefers_allowed_download() {
        let t = json!({
            "id": 1234, "name": "Skyline", "artist_name": "The Examples", "duration": 210,
            "audio": "https://stream.example/skyline.mp3", "audiodownload": "https://dl.example/skyline.mp3",
            "audiodownload_allowed": true,
            "license_ccurl": "https://creativecommons.org/licenses/by-nc-nd/3.0/",
            "image": "https://img.example/skyline.jpg", "shareurl": "https://www.jamendo.com/track/1234",
            "musicinfo": {"tags": ["house", "deep"], "bpm": 124.0}
        });
        let p = parse(&t).expect("parses");
        assert_eq!(p.id, "jam:1234");
        assert_eq!(raw_id(&p.id), "1234");
        assert_eq!(p.audio_url, "https://dl.example/skyline.mp3");
        assert_eq!(p.license.as_deref(), Some("CC BY-NC-ND 3.0"));
        assert_eq!(p.genre, "house");
        assert_eq!(p.bpm, Some(124.0));
    }

    #[test]
    fn falls_back_to_stream_when_download_not_allowed() {
        let mut t = json!({
            "id": "77", "name": "Locked", "artist_name": "A", "duration": 200,
            "audio": "https://stream.example/locked.mp3", "audiodownload": "",
            "audiodownload_allowed": false, "license_ccurl": "", "musicinfo": {}
        });
        assert_eq!(parse(&t).expect("parses").audio_url, "https://stream.example/locked.mp3");
        t["duration"] = json!(20);
        assert!(parse(&t).is_none(), "too short to be a deck track");
    }

    #[test]
    fn scrubs_client_id_from_errors() {
        assert_eq!(scrub("boom client_id=abc123&format=json".into()), "boom client_id=REDACTED&format=json");
        assert_eq!(scrub("plain error".into()), "plain error");
        assert_eq!(scrub("a client_id=one&x client_id=two end".into()), "a client_id=REDACTED&x client_id=REDACTED end");
    }

    #[test]
    fn failed_envelope_is_an_error() {
        let v = json!({"headers": {"status": "failed", "error_message": "invalid client_id"}, "results": []});
        assert_eq!(check_headers(&v).unwrap_err().to_string(), "Jamendo: invalid client_id");
        assert!(check_headers(&json!({"headers": {"status": "success"}})).is_ok());
    }
}

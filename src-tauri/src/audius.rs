//! Audius: free, legal streaming from independent artists (https://audius.co).
//!
//! Audio is fetched into memory only for this session (the Audius API terms allow
//! session-based caching, not storing audio). Library rows keep the track's metadata
//! and our analysis (BPM, grid, waveform); the audio is streamed again next session.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEME: &str = "audius://";
const API: &str = "https://api.audius.co/v1";
const APP: &str = "WADDLE";
/// Longer uploads are usually hour-long DJ mixes: too big to hold in memory as a deck track.
pub const MAX_SECONDS: f64 = 15.0 * 60.0;
const MAX_BYTES: u64 = 60 * 1024 * 1024;
const CACHE_ITEMS: usize = 24;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AudiusTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub handle: String,
    pub genre: String,
    pub mood: String,
    pub duration: f64,
    /// As tagged on Audius (often missing or half/double); our own analysis decides.
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub license: Option<String>,
    pub artwork: Option<String>,
    /// Page on audius.co (for attribution).
    pub url: String,
    pub plays: u64,
    /// Library id if it's already been added.
    #[serde(default)]
    pub track_id: Option<i64>,
}

fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(8)).timeout_read(Duration::from_secs(30)).build())
}

fn parse(t: &Value) -> Option<AudiusTrack> {
    let duration = t["duration"].as_f64()?;
    let streamable = t["is_streamable"].as_bool().unwrap_or(false)
        && !t["is_stream_gated"].as_bool().unwrap_or(false)
        && t["access"]["stream"].as_bool().unwrap_or(true);
    if !streamable || duration > MAX_SECONDS || duration < 30.0 {
        return None;
    }
    let s = |v: &Value| v.as_str().unwrap_or("").trim().to_string();
    Some(AudiusTrack {
        id: s(&t["id"]),
        title: s(&t["title"]),
        artist: s(&t["user"]["name"]),
        handle: s(&t["user"]["handle"]),
        genre: s(&t["genre"]),
        mood: s(&t["mood"]),
        duration,
        bpm: t["bpm"].as_f64().filter(|b| *b > 0.0),
        key: t["musical_key"].as_str().map(String::from).filter(|k| !k.is_empty()),
        license: t["license"].as_str().map(String::from).filter(|k| !k.is_empty()),
        artwork: t["artwork"]["480x480"].as_str().or(t["artwork"]["150x150"].as_str()).map(String::from),
        url: format!("https://audius.co{}", s(&t["permalink"])),
        plays: t["play_count"].as_u64().unwrap_or(0),
        track_id: None,
    })
}

pub fn search(query: &str, limit: usize) -> Result<Vec<AudiusTrack>> {
    let v: Value = agent()
        .get(&format!("{API}/tracks/search"))
        .query("query", query)
        .query("app_name", APP)
        .query("limit", &(limit * 2).min(100).to_string())
        .call()
        .map_err(|e| anyhow!("Audius search failed: {e}"))?
        .into_json()?;
    let list = v["data"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().filter_map(parse).take(limit).collect())
}

/// This week's trending tracks on Audius, optionally in one genre (as Audius names it, e.g. "Drum & Bass").
pub fn trending(genre: Option<&str>, limit: usize) -> Result<Vec<AudiusTrack>> {
    let mut req = agent().get(&format!("{API}/tracks/trending")).query("app_name", APP).query("time", "week");
    if let Some(g) = genre.filter(|g| !g.is_empty()) {
        req = req.query("genre", g);
    }
    let v: Value = req.call().map_err(|e| anyhow!("Audius trending failed: {e}"))?.into_json()?;
    let list = v["data"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().filter_map(parse).take(limit).collect())
}

pub fn track(id: &str) -> Result<AudiusTrack> {
    let v: Value = agent()
        .get(&format!("{API}/tracks/{id}"))
        .query("app_name", APP)
        .call()
        .map_err(|e| anyhow!("Audius track {id}: {e}"))?
        .into_json()?;
    parse(&v["data"]).ok_or_else(|| anyhow!("that Audius track can't be streamed (gated, too long, or removed)"))
}

type Cache = Mutex<(HashMap<String, Arc<Vec<u8>>>, VecDeque<String>)>;
fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The track's audio (MP3), streamed once per session and kept in memory.
pub fn fetch_audio(id: &str) -> Result<Arc<Vec<u8>>> {
    if let Some(b) = cache().lock().0.get(id) {
        return Ok(b.clone());
    }
    let resp = agent()
        .get(&format!("{API}/tracks/{id}/stream"))
        .query("app_name", APP)
        .call()
        .map_err(|e| anyhow!("couldn't stream from Audius: {e}"))?;
    let mut buf = Vec::new();
    resp.into_reader().take(MAX_BYTES).read_to_end(&mut buf)?;
    if buf.len() < 10_000 {
        return Err(anyhow!("Audius returned no audio for {id}"));
    }
    let b = Arc::new(buf);
    let mut c = cache().lock();
    c.0.insert(id.to_string(), b.clone());
    c.1.push_back(id.to_string());
    while c.1.len() > CACHE_ITEMS {
        if let Some(old) = c.1.pop_front() {
            c.0.remove(&old);
        }
    }
    Ok(b)
}

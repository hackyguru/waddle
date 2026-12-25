//! Internet Archive: free, legal streaming from netlabels and open collections
//! (https://archive.org). Keyless public APIs: advancedsearch.php for search,
//! /metadata/<id> for the file list, /download/<id>/<file> for the audio.
//!
//! Like Audius, audio is fetched into memory only for this session; library rows
//! keep metadata + our analysis, and the audio streams again next session.
//! IA items are releases: each audio file in a release becomes one track row.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEME: &str = "ia://";
const API: &str = "https://archive.org";
/// Longer uploads are usually hour-long DJ mixes: too big to hold in memory as a deck track.
pub const MAX_SECONDS: f64 = 15.0 * 60.0;
const MAX_BYTES: u64 = 60 * 1024 * 1024;
const CACHE_ITEMS: usize = 24;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct IaTrack {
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
    /// Page on archive.org (for attribution).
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

/// "https://creativecommons.org/licenses/by-nc-sa/3.0/" -> "CC BY-NC-SA 3.0".
pub(crate) fn humanize_license(url: &str) -> Option<String> {
    let u = url.trim();
    if u.is_empty() {
        return None;
    }
    if u.contains("publicdomain/zero") || u.contains("/cc0") {
        return Some("Public Domain (CC0)".into());
    }
    if u.contains("publicdomain") {
        return Some("Public Domain".into());
    }
    if let Some(rest) = u.split("/licenses/").nth(1) {
        let parts: Vec<&str> = rest.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect();
        if !parts.is_empty() {
            return Some(format!("CC {} {}", parts[0].to_uppercase(), parts.get(1).unwrap_or(&"")));
        }
    }
    Some(u.to_string())
}

/// IA file lengths arrive as "MM:SS", "H:MM:SS" or plain seconds ("114.25").
pub(crate) fn parse_length(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.contains(':') {
        let mut total = 0.0f64;
        for part in s.split(':') {
            total = total * 60.0 + part.trim().parse::<f64>().ok()?;
        }
        return Some(total);
    }
    s.parse::<f64>().ok()
}

fn pct_encode(seg: &str) -> String {
    let mut out = String::new();
    for b in seg.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn meta_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Array(a) => a.iter().filter_map(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        _ => String::new(),
    }
}

fn num_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Playable files of a release: MP3s first (in file order), then FLAC, size/duration capped.
fn pick_files(md: &Value, min_secs: f64) -> Vec<(String, f64, u64)> {
    let files = md["files"].as_array().cloned().unwrap_or_default();
    let mut mp3: Vec<(String, f64, u64)> = Vec::new();
    let mut flac: Vec<(String, f64, u64)> = Vec::new();
    for f in &files {
        let name = match f["name"].as_str() {
            Some(n) if !n.is_empty() => n.to_string(),
            _ => continue,
        };
        let size: u64 = num_str(&f["size"]).and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        if size == 0 || size > MAX_BYTES {
            continue;
        }
        let dur = num_str(&f["length"]).and_then(|s| parse_length(&s)).unwrap_or(0.0);
        if dur < min_secs || dur > MAX_SECONDS {
            continue;
        }
        match f["format"].as_str().unwrap_or("").to_ascii_lowercase().as_str() {
            "mp3" | "vbr mp3" => mp3.push((name, dur, size)),
            "flac" => flac.push((name, dur, size)),
            _ => {}
        }
    }
    mp3.extend(flac);
    mp3
}

fn humanize_title(file_name: &str) -> String {
    let base = file_name.rsplit_once('.').map(|(b, _)| b).unwrap_or(file_name);
    let spaced = base.replace('_', " ").replace('-', " ");
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tracks_from_metadata(identifier: &str, md: &Value, plays: u64, per_item: usize, min_secs: f64) -> Vec<IaTrack> {
    let meta = &md["metadata"];
    let artist = meta_str(&meta["creator"]);
    let genre = meta_str(&meta["genre"]);
    let license = humanize_license(&meta_str(&meta["licenseurl"]));
    pick_files(md, min_secs)
        .into_iter()
        .take(per_item)
        .map(|(name, duration, _)| IaTrack {
            id: format!("ia:{identifier}/{name}"),
            title: humanize_title(&name),
            artist: artist.clone(),
            handle: "archive.org".into(),
            genre: genre.clone(),
            mood: String::new(),
            duration,
            bpm: None,
            key: None,
            license: license.clone(),
            artwork: Some(format!("{API}/services/img/{identifier}")),
            url: format!("{API}/details/{identifier}"),
            plays,
            track_id: None,
        })
        .collect()
}

fn metadata(identifier: &str) -> Result<Value> {
    agent()
        .get(&format!("{API}/metadata/{identifier}"))
        .call()
        .map_err(|e| anyhow!("Internet Archive metadata {identifier}: {e}"))?
        .into_json()
        .map_err(|e| anyhow!("Internet Archive metadata {identifier}: {e}"))
}

pub fn search(query: &str, limit: usize) -> Result<Vec<IaTrack>> {
    search_min(query, limit, 30.0)
}

pub fn search_min(query: &str, limit: usize, min_secs: f64) -> Result<Vec<IaTrack>> {
    let q = query.trim();
    let q = if q.is_empty() {
        "collection:netlabels AND mediatype:audio".to_string()
    } else {
        format!("{q} AND mediatype:audio")
    };
    let rows = (limit * 3).min(60).to_string();
    let v: Value = agent()
        .get(&format!("{API}/advancedsearch.php"))
        .query("q", &q)
        .query("fl[]", "identifier")
        .query("fl[]", "title")
        .query("fl[]", "creator")
        .query("fl[]", "downloads")
        .query("rows", &rows)
        .query("output", "json")
        .call()
        .map_err(|e| anyhow!("Internet Archive search failed: {e}"))?
        .into_json()?;
    let docs = v["response"]["docs"].as_array().cloned().unwrap_or_default();
    let mut out: Vec<IaTrack> = Vec::new();
    let mut inspected = 0usize;
    let mut idx = 0usize;
    while out.len() < limit && inspected < limit * 2 && idx < docs.len() {
        // metadata fan-out in small parallel batches (bounded, order-stable)
        let end = (idx + 6).min(docs.len()).min(idx + (limit * 2 - inspected).max(1));
        let batch = &docs[idx..end];
        idx = end;
        let results: Vec<Option<(String, Value, u64)>> = std::thread::scope(|s| {
            batch
                .iter()
                .map(|d| {
                    s.spawn(|| {
                        let identifier = d["identifier"].as_str().filter(|x| !x.is_empty())?.to_string();
                        let md = metadata(&identifier).ok()?;
                        let plays = d["downloads"].as_u64().unwrap_or(0);
                        Some((identifier, md, plays))
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().ok().flatten())
                .collect()
        });
        for r in results {
            inspected += 1;
            if let Some((identifier, md, plays)) = r {
                out.extend(tracks_from_metadata(&identifier, &md, plays, 2, min_secs));
            }
            if out.len() >= limit || inspected >= limit * 2 {
                break;
            }
        }
    }
    out.truncate(limit);
    Ok(out)
}

/// Wire ids carry an "ia:" prefix (the frontend routes on it, like it does for
/// library paths); backend boundaries strip it back to "<identifier>/<file>".
pub fn raw_id(id: &str) -> &str {
    id.strip_prefix("ia:").unwrap_or(id)
}

pub fn track(id: &str) -> Result<IaTrack> {
    let id = raw_id(id);
    let (identifier, _) = id.split_once('/').ok_or_else(|| anyhow!("bad archive id {id}"))?;
    let md = metadata(identifier)?;
    tracks_from_metadata(identifier, &md, 0, usize::MAX, 0.0)
        .into_iter()
        .find(|t| raw_id(&t.id) == id)
        .ok_or_else(|| anyhow!("that archive file can't be streamed (missing, too long, or removed)"))
}

type Cache = Mutex<(HashMap<String, Arc<Vec<u8>>>, VecDeque<String>)>;
fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The file's audio, fetched once per session and kept in memory (like Audius).
pub fn fetch_audio(id: &str) -> Result<Arc<Vec<u8>>> {
    let id = raw_id(id);
    if let Some(b) = cache().lock().0.get(id) {
        return Ok(b.clone());
    }
    let (identifier, file) = id.split_once('/').ok_or_else(|| anyhow!("bad archive id {id}"))?;
    let url = format!("{API}/download/{identifier}/{}", pct_encode(file));
    let resp = agent()
        .get(&url)
        .call()
        .map_err(|e| anyhow!("couldn't stream from the Internet Archive: {e}"))?;
    let mut buf = Vec::new();
    resp.into_reader().take(MAX_BYTES).read_to_end(&mut buf)?;
    if buf.len() < 10_000 {
        return Err(anyhow!("Internet Archive returned no audio for {id}"));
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn length_parsing() {
        assert_eq!(parse_length("01:57"), Some(117.0));
        assert_eq!(parse_length("114.25"), Some(114.25));
        assert_eq!(parse_length("1:02:03"), Some(3723.0));
        assert_eq!(parse_length("abc"), None);
    }

    #[test]
    fn license_humanizing() {
        assert_eq!(humanize_license("http://creativecommons.org/licenses/by-nc-sa/3.0/").as_deref(), Some("CC BY-NC-SA 3.0"));
        assert_eq!(humanize_license("https://creativecommons.org/licenses/by/4.0/").as_deref(), Some("CC BY 4.0"));
        assert_eq!(humanize_license("http://creativecommons.org/publicdomain/mark/1.0/").as_deref(), Some("Public Domain"));
        assert_eq!(humanize_license("https://creativecommons.org/publicdomain/zero/1.0/").as_deref(), Some("Public Domain (CC0)"));
        assert_eq!(humanize_license(""), None);
    }

    #[test]
    fn picks_mp3s_and_builds_tracks() {
        let md = json!({
            "metadata": {"creator": ["Some Artist"], "licenseurl": "https://creativecommons.org/licenses/by/4.0/", "genre": ["Electronic"]},
            "files": [
                {"name": "a.flac", "format": "FLAC", "size": "30000000", "length": "3:00"},
                {"name": "b_song_one.mp3", "format": "VBR MP3", "size": "3000000", "length": "02:30"},
                {"name": "c_song_two.mp3", "format": "MP3", "size": "3100000", "length": "180"},
                {"name": "d_tiny.mp3", "format": "MP3", "size": "3100000", "length": "00:10"},
                {"name": "e_huge.mp3", "format": "MP3", "size": "99000000", "length": "03:00"},
            ]
        });
        let ts = tracks_from_metadata("rel1", &md, 42, 3, 30.0);
        assert_eq!(ts.len(), 3, "mp3s first, flac fills; short/huge filtered");
        assert_eq!(ts[2].id, "ia:rel1/a.flac");
        assert_eq!(ts[0].id, "ia:rel1/b_song_one.mp3");
        assert_eq!(raw_id(&ts[0].id), "rel1/b_song_one.mp3");
        assert_eq!(ts[0].title, "b song one");
        assert_eq!(ts[0].duration, 150.0);
        assert_eq!(ts[0].license.as_deref(), Some("CC BY 4.0"));
        assert_eq!(ts[0].plays, 42);
        assert_eq!(ts[1].artist, "Some Artist");
    }

    #[test]
    fn numeric_size_and_length_fields_are_accepted() {
        let md = json!({
            "metadata": {"creator": "Num Artist"},
            "files": [
                {"name": "num.mp3", "format": "MP3", "size": 3000000, "length": 180},
                {"name": "str.mp3", "format": "MP3", "size": "3000000", "length": "3:00"}
            ]
        });
        let ts = tracks_from_metadata("rel2", &md, 1, 2, 30.0);
        assert_eq!(ts.len(), 2);
        assert_eq!(ts[0].duration, 180.0);
    }
}

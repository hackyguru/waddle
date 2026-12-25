//! YouTube: keyword search + streaming via yt-dlp, the same approach as RaduTek/YTMusicDL
//! (metadata from the player response, audio extracted locally) — but native here, so no
//! Python/ytmusicapi dependency. No API key needed; yt-dlp (and ffmpeg, for the mp3
//! transcode) must be on PATH. Like the other streamed sources, audio is fetched into
//! memory only for this session; library rows keep metadata + our analysis.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{atomic::AtomicU64, Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEME: &str = "yt://";
/// Longer uploads are usually mixes/streams: too big to hold in memory as a deck track.
pub const MAX_SECONDS: f64 = 15.0 * 60.0;
const MAX_BYTES: u64 = 60 * 1024 * 1024;
const CACHE_ITEMS: usize = 24;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct YtTrack {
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
    /// Watch page on youtube.com (for attribution).
    pub url: String,
    pub plays: u64,
    /// Library id if it's already been added.
    #[serde(default)]
    pub track_id: Option<i64>,
}

/// The yt-dlp command prefix: standalone exe on PATH first, then a python that actually
/// has the yt_dlp module. `.cmd` shims are resolved to the real exe next to them and
/// never run through cmd.exe (its re-parsing mangles queries/ids with special chars).
static ARGV_CACHE: OnceLock<Mutex<Option<(Instant, Option<Vec<String>>)>>> = OnceLock::new();

fn yt_dlp_argv() -> Option<Vec<String>> {
    let m = ARGV_CACHE.get_or_init(|| Mutex::new(None));
    let mut g = m.lock();
    // Positives are cached 300 s, misses 5 s (so a fresh install is picked up quickly),
    // and the python probe below is bounded to 10 s.
    let fresh = g.as_ref().is_some_and(|(t, v)| {
        let ttl = if v.is_some() { Duration::from_secs(300) } else { Duration::from_secs(5) };
        t.elapsed() < ttl
    });
    if !fresh {
        *g = Some((Instant::now(), detect_yt_dlp_argv()));
    }
    g.as_ref().and_then(|(_, v)| v.clone())
}

/// `python -m yt_dlp --version`, killed after 10 s so a hung interpreter can't stall us.
fn python_has_yt_dlp(py: &std::path::Path) -> bool {
    let Ok(mut child) = Command::new(py).args(["-m", "yt_dlp", "--version"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return s.success(),
            Ok(None) => {
                if t0.elapsed() > Duration::from_secs(10) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn detect_yt_dlp_argv() -> Option<Vec<String>> {
    let path = std::env::var_os("PATH")?;
    let dirs: Vec<_> = std::env::split_paths(&path).filter(|d| !d.as_os_str().is_empty()).collect();
    for dir in &dirs {
        let c = dir.join("yt-dlp.exe");
        if c.is_file() {
            return Some(vec![c.to_string_lossy().into_owned()]);
        }
    }
    for dir in &dirs {
        let py = dir.join("python.exe");
        if py.is_file() && python_has_yt_dlp(&py) {
            return Some(vec![py.to_string_lossy().into_owned(), "-m".into(), "yt_dlp".into()]);
        }
    }
    let is_windows = cfg!(target_os = "windows");
    for dir in &dirs {
        for name in ["yt-dlp.cmd", "yt-dlp.bat", "yt-dlp"] {
            let c = dir.join(name);
            if !c.is_file() || (is_windows && name == "yt-dlp") {
                continue;
            }
            for rel in ["yt-dlp.exe", "node_modules/yt-dlp/bin/yt-dlp.exe", "node_modules/@yt-dlp/yt-dlp.exe"] {
                let exe = dir.join(rel);
                if exe.is_file() {
                    return Some(vec![exe.to_string_lossy().into_owned()]);
                }
            }
            if !is_windows {
                return Some(vec![c.to_string_lossy().into_owned()]);
            }
        }
    }
    None
}

/// Kill a child and its whole subtree (yt-dlp spawns ffmpeg grandchildren that would
/// otherwise survive a direct kill and keep the pipes/temp file busy).
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill").args(["/PID", &child.id().to_string(), "/T", "/F"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    #[cfg(not(windows))]
    {
        let _ = child.kill();
    }
}

const NO_YTDLP: &str = "yt-dlp not found — install it (`pip install yt-dlp` or the standalone exe from github.com/yt-dlp/yt-dlp/releases) and restart Waddle";

/// Run yt-dlp with a deadline; returns (stdout, stderr, status). Readers drain the pipes
/// concurrently so multi-megabyte audio can't deadlock on a full pipe buffer.
fn run_capture(args: &[&str], timeout: Duration) -> Result<(Vec<u8>, Vec<u8>, ExitStatus)> {
    let Some(mut argv) = yt_dlp_argv() else {
        return Err(anyhow!("{NO_YTDLP}"));
    };
    argv.extend(args.iter().map(|s| s.to_string()));
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("couldn't run yt-dlp: {e}"))?;
    let mut so = child.stdout.take().expect("piped stdout");
    let mut se = child.stderr.take().expect("piped stderr");
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if t0.elapsed() > timeout {
                    kill_tree(&mut child);
                    let _ = child.wait();
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err(anyhow!("yt-dlp timed out after {}s", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                kill_tree(&mut child);
                let _ = child.wait();
                let _ = t_out.join();
                let _ = t_err.join();
                return Err(anyhow!("yt-dlp failed: {e}"));
            }
        }
    };
    Ok((t_out.join().unwrap_or_default(), t_err.join().unwrap_or_default(), status))
}

fn last_line(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    s.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("WARNING:"))
        .last()
        .unwrap_or("unknown error")
        .trim()
        .to_string()
}

fn run_yt(args: &[&str]) -> Result<String> {
    let (out, err, status) = run_capture(args, Duration::from_secs(120))?;
    if !status.success() {
        return Err(anyhow!("yt-dlp failed: {}", last_line(&err)));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// A YouTube video id is 1–64 chars of [A-Za-z0-9_-]; anything else is rejected before
/// it can reach a watch URL, a temp filename, or an artwork URL.
fn valid_video_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Wire ids carry a "yt:" prefix (the frontend routes on it); backend boundaries strip it
/// back to the raw video id.
pub fn raw_id(id: &str) -> &str {
    id.strip_prefix("yt:").unwrap_or(id)
}

fn tracks_from_entries(entries: &[Value], min_secs: f64, limit: usize) -> Vec<YtTrack> {
    let mut out: Vec<YtTrack> = Vec::new();
    for e in entries {
        if out.len() >= limit {
            break;
        }
        let Some(id) = e["id"].as_str().filter(|s| valid_video_id(s)) else { continue };
        let duration = e["duration"].as_f64().unwrap_or(0.0);
        if duration < min_secs || duration > MAX_SECONDS {
            continue;
        }
        let title = e["title"].as_str().unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let artist = e["uploader"].as_str().or_else(|| e["channel"].as_str()).unwrap_or("").trim().to_string();
        let handle = e["channel"].as_str().or_else(|| e["uploader"].as_str()).unwrap_or("").trim().to_string();
        let artwork = e["thumbnails"]
            .as_array()
            .and_then(|a| a.last())
            .and_then(|t| t["url"].as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")));
        out.push(YtTrack {
            id: format!("yt:{id}"),
            title: title.to_string(),
            artist,
            handle,
            genre: String::new(),
            mood: String::new(),
            duration,
            bpm: None,
            key: None,
            license: None,
            artwork,
            url: format!("https://www.youtube.com/watch?v={id}"),
            plays: e["view_count"].as_u64().unwrap_or(0),
            track_id: None,
        });
    }
    out
}

pub fn search(query: &str, limit: usize) -> Result<Vec<YtTrack>> {
    search_min(query, limit, 30.0)
}

/// Keyword search via yt-dlp's flat playlist extraction (no API key needed).
pub fn search_min(query: &str, limit: usize, min_secs: f64) -> Result<Vec<YtTrack>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let limit = limit.clamp(1, 40);
    let min_secs = if min_secs.is_finite() { min_secs.clamp(0.0, MAX_SECONDS) } else { 30.0 };
    let arg = format!("ytsearch{}:{q}", (limit * 2).max(limit));
    // yt-dlp search intermittently returns empty on success; one retry before reporting no matches
    for attempt in 0..2 {
        let out = run_yt(&["--flat-playlist", "--dump-json", "--no-warnings", "--no-update", &arg])?;
        let entries: Vec<Value> = out.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let tracks = tracks_from_entries(&entries, min_secs, limit);
        if !tracks.is_empty() || attempt == 1 {
            return Ok(tracks);
        }
    }
    Ok(Vec::new())
}

/// Full metadata for one video (by bare id or prefixed wire id).
pub fn track(id: &str) -> Result<YtTrack> {
    let id = raw_id(id);
    if !valid_video_id(id) {
        return Err(anyhow!("bad YouTube id {id}"));
    }
    let url = format!("https://www.youtube.com/watch?v={id}");
    let out = run_yt(&["--dump-json", "--no-warnings", "--no-update", &url])?;
    let v: Value = serde_json::from_str(out.trim()).map_err(|e| anyhow!("bad yt-dlp metadata: {e}"))?;
    tracks_from_entries(std::slice::from_ref(&v), 0.0, 1)
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("that YouTube video can't be streamed (removed, private, or outside the playable length)"))
}

type Cache = Mutex<(HashMap<String, Arc<Vec<u8>>>, VecDeque<String>, u64)>;
fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The video's audio as mp3 (transcoded by yt-dlp+ffmpeg), fetched once per session.
pub fn fetch_audio(id: &str) -> Result<Arc<Vec<u8>>> {
    let id = raw_id(id);
    if !valid_video_id(id) {
        return Err(anyhow!("bad YouTube id {id}"));
    }
    if let Some(b) = cache().lock().0.get(id) {
        return Ok(b.clone());
    }
    let Some(mut argv) = yt_dlp_argv() else {
        return Err(anyhow!("{NO_YTDLP}"));
    };
    let url = format!("https://www.youtube.com/watch?v={id}");
    // NOTE: `-o -` streams the SOURCE format (webm/opus) unconverted — yt-dlp skips
    // postprocessing for stdout pipes, and symphonia then rejects the codec. Download
    // to a temp file instead so ffmpeg actually transcodes to mp3.
    let safe: String = id.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    // unique per invocation: parallel adds/retries of the same id must not share a temp file
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let tmp = std::env::temp_dir().join(format!("waddle-yt-{safe}-{}-{}.mp3", std::process::id(), COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    struct TempGuard(std::path::PathBuf);
    impl Drop for TempGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _guard = TempGuard(tmp.clone());
    for a in ["-x", "--audio-format", "mp3", "--audio-quality", "128K", "--max-filesize", "60M", "-o"] {
        argv.push(a.to_string());
    }
    argv.push(tmp.to_string_lossy().into_owned());
    argv.push("--no-warnings".into());
    argv.push("--no-update".into());
    argv.push(url);
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("couldn't run yt-dlp: {e}"))?;
    let mut se = child.stderr.take().expect("piped stderr");
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if t0.elapsed() > Duration::from_secs(300) {
                    kill_tree(&mut child);
                    let _ = child.wait();
                    let _ = t_err.join();
                    return Err(anyhow!("yt-dlp timed out after 300s"));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                kill_tree(&mut child);
                let _ = child.wait();
                let _ = t_err.join();
                return Err(anyhow!("yt-dlp failed: {e}"));
            }
        }
    };
    let err = t_err.join().unwrap_or_default();
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(anyhow!("yt-dlp couldn't extract the audio: {}", last_line(&err)));
    }
    // stat-then-read capped: never load a >60MB file just to reject it
    let meta_len = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if meta_len > MAX_BYTES {
        return Err(anyhow!("that YouTube audio is too large to stream on a deck (>60 MB)"));
    }
    let mut out = Vec::new();
    use std::io::Read as _;
    std::fs::File::open(&tmp)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut out))
        .map_err(|e| anyhow!("yt-dlp produced no audio file: {e}"))?;
    if out.len() < 10_000 {
        return Err(anyhow!("YouTube returned no audio for {id}"));
    }
    let b = Arc::new(out);
    let blen = b.len() as u64;
    let mut c = cache().lock();
    if let Some(old) = c.0.insert(id.to_string(), b.clone()) {
        c.2 -= old.len() as u64;
    } else {
        c.1.push_back(id.to_string());
    }
    c.2 += blen;
    while c.1.len() > CACHE_ITEMS || c.2 > 512 * 1024 * 1024 {
        if let Some(old) = c.1.pop_front() {
            if let Some(old) = c.0.remove(&old) {
                c.2 -= old.len() as u64;
            }
        } else {
            break;
        }
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flat_entries_become_prefixed_tracks() {
        let entries = vec![
            json!({"id": "abc123", "title": "House Mix", "uploader": "Some Channel", "channel": "Some Channel", "duration": 3226, "view_count": 99}),
            json!({"id": "def456", "title": "Short Loop", "uploader": "Looper", "duration": 5, "view_count": 7}),
            json!({"id": "ghi789", "title": "", "duration": 60}),
            json!({"id": "jkl012", "title": "Real Track", "channel": "The Artist", "duration": 180.5, "thumbnails": [{"url": "https://i.ytimg.com/vi/jkl012/hq720.jpg"}]}),
        ];
        let ts = tracks_from_entries(&entries, 30.0, 10);
        assert_eq!(ts.len(), 1, "long mix and empties filtered at min 30s");
        assert_eq!(ts[0].id, "yt:jkl012");
        assert_eq!(raw_id(&ts[0].id), "jkl012");
        assert_eq!(ts[0].artist, "The Artist");
        assert_eq!(ts[0].artwork.as_deref(), Some("https://i.ytimg.com/vi/jkl012/hq720.jpg"));

        let shorts = tracks_from_entries(&entries, 1.0, 10);
        assert_eq!(shorts.len(), 2, "min 1s admits the short loop");
        assert_eq!(shorts[0].artwork.as_deref(), Some("https://i.ytimg.com/vi/def456/hqdefault.jpg"), "fallback thumbnail constructed from the id");
    }
}

//! Lyrics: Whisper (large-v3-turbo: MLX on Apple silicon, faster-whisper elsewhere) transcribes a song's separated
//! vocals with a time for every word. Search a phrase ("waiting for love") and turn it into a
//! bar-aligned loop the decks can repeat in time.
//!
//! Cached next to the song's stems (`lyrics-v1.json`): in the app data folder for local
//! files, in the session temp folder for streamed (Audius) songs.

use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const WORKER_SCRIPT: &str = include_str!("lyrics_worker.py");
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const PACKAGES: &[&str] = &["mlx-whisper==0.4.3", "scipy"];
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
const PACKAGES: &[&str] = &["faster-whisper", "scipy", "soundfile", "numpy<2"];
/// Bump when PACKAGES change.
const ENV_VERSION: &str = "3";
/// Cache file name: bump to transcribe songs again (e.g. after changing the model).
const FILE: &str = "lyrics-v2.json";

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Word {
    pub w: String,
    /// Seconds into the song.
    pub s: f64,
    pub e: f64,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Line {
    pub text: String,
    pub s: f64,
    pub e: f64,
    /// Its words: `words[w0..w1]`.
    pub w0: usize,
    pub w1: usize,
}

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
pub struct Lyrics {
    pub language: Option<String>,
    pub words: Vec<Word>,
    pub lines: Vec<Line>,
}

/// One place a phrase is sung.
#[derive(Clone, Serialize, Debug, PartialEq)]
pub struct Hit {
    /// 1 = the first time it's sung.
    pub occurrence: usize,
    pub start: f64,
    pub end: f64,
    /// The words as sung.
    pub words: String,
    /// The whole line it's in.
    pub line: String,
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    events: crossbeam_channel::Receiver<Value>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

static CACHE: Mutex<Vec<(i64, Arc<Lyrics>)>> = Mutex::new(Vec::new());
static WORKING: Mutex<Vec<i64>> = Mutex::new(Vec::new());
static FAILED: Mutex<Vec<(i64, String)>> = Mutex::new(Vec::new());
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

fn file_for(tid: i64) -> Result<PathBuf> {
    let lib = crate::stems::library()?;
    let t = lib.track(tid).ok_or_else(|| anyhow!("track {tid} not found"))?;
    if t.path.starts_with(crate::stems::SCHEME) {
        bail!("{} is a stem — lyrics are found on the original song", t.title);
    }
    Ok(crate::stems::stem_dir(tid, &t.path)?.join(FILE))
}

/// A song's lyrics, if they've been transcribed.
pub fn get(tid: i64) -> Option<Arc<Lyrics>> {
    if let Some(l) = CACHE.lock().iter().find(|x| x.0 == tid) {
        return Some(l.1.clone());
    }
    let l: Lyrics = serde_json::from_slice(&std::fs::read(file_for(tid).ok()?).ok()?).ok()?;
    let l = Arc::new(l);
    let mut c = CACHE.lock();
    c.retain(|x| x.0 != tid);
    c.insert(0, (tid, l.clone()));
    c.truncate(16);
    Some(l)
}

/// "ready" / "working" / "error" (with the reason) / "none".
pub fn state(tid: i64) -> (&'static str, Option<String>) {
    if get(tid).is_some() {
        ("ready", None)
    } else if WORKING.lock().contains(&tid) {
        ("working", None)
    } else if let Some(e) = FAILED.lock().iter().find(|x| x.0 == tid) {
        ("error", Some(e.1.clone()))
    } else {
        ("none", None)
    }
}

pub fn busy() -> bool {
    !WORKING.lock().is_empty()
}

struct Working(i64);
impl Drop for Working {
    fn drop(&mut self) {
        WORKING.lock().retain(|x| *x != self.0);
    }
}

/// Transcribe a song (separating its vocals first if needed); waits. Cached.
pub fn ensure(tid: i64) -> Result<Arc<Lyrics>> {
    if let Some(l) = get(tid) {
        return Ok(l);
    }
    let out = file_for(tid)?;
    {
        let mut w = WORKING.lock();
        if !w.contains(&tid) {
            w.push(tid);
        }
    }
    let _w = Working(tid);
    FAILED.lock().retain(|x| x.0 != tid);
    let r = (|| -> Result<Arc<Lyrics>> {
        let dir = crate::stems::ensure_separated(tid)?;
        let mut guard = worker()?; // one song at a time
        if let Some(l) = get(tid) {
            return Ok(l);
        }
        let w = guard.as_mut().ok_or_else(|| anyhow!("lyrics finder not running"))?;
        let t0 = Instant::now();
        let job = json!({"id": tid, "vocals": dir.join("vocals.flac"), "out": out});
        if writeln!(w.stdin, "{job}").and_then(|_| w.stdin.flush()).is_err() {
            *guard = None;
            bail!("the lyrics finder stopped — try again");
        }
        let mut outcome = "done";
        loop {
            let ev = match w.events.recv_timeout(Duration::from_secs(300)) {
                Ok(ev) => ev,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    outcome = "timeout";
                    break;
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    outcome = "disconnected";
                    break;
                }
            };
            if ev["id"].as_i64() != Some(tid) {
                continue;
            }
            if let Some(err) = ev["error"].as_str() {
                if let Some(tr) = ev["trace"].as_str() {
                    crate::stems::log("error", format!("lyrics finder trace: {tr}"));
                }
                bail!("{err}");
            }
            if ev["done"].as_bool() == Some(true) {
                break;
            }
        }
        if outcome != "done" {
            if let Some(wkr) = guard.as_mut() {
                let _ = wkr.child.kill();
                let _ = wkr.child.wait();
            }
            *guard = None;
            bail!(if outcome == "timeout" {
                "the lyrics finder stopped responding"
            } else {
                "the lyrics finder exited — see stems/lyrics.log"
            });
        }
        drop(guard);
        let l = get(tid).ok_or_else(|| anyhow!("lyrics finished without output"))?;
        let name = crate::stems::library().ok().and_then(|lib| lib.track(tid)).map(|t| t.title).unwrap_or_default();
        crate::stems::log("system", format!("Lyrics ready for {name} ({} lines, {:.0} s)", l.lines.len(), t0.elapsed().as_secs_f64()));
        Ok(l)
    })();
    if let Err(e) = &r {
        FAILED.lock().push((tid, e.to_string()));
    }
    r
}

/// Start transcribing in the background (no-op if ready, running or failed).
pub fn ensure_bg(tid: i64) {
    if state(tid).0 != "none" {
        return;
    }
    WORKING.lock().push(tid); // shows "working" right away
    std::thread::spawn(move || {
        WORKING.lock().retain(|x| *x != tid);
        let _ = ensure(tid);
    });
}

/// Set up and model downloaded: songs can be transcribed in the background without a big
/// one-time download nobody asked for.
pub fn set_up() -> bool {
    if !(cfg!(all(target_os = "macos", target_arch = "aarch64")) || cfg!(all(target_os = "windows", target_arch = "x86_64"))) {
        return false;
    }
    crate::stems::data_dir().map(|d| model_marker(&d).exists()).unwrap_or(false)
}

fn model_marker(data: &std::path::Path) -> PathBuf {
    data.join("stems").join("models").join(".whisper-ready")
}

fn worker() -> Result<parking_lot::MutexGuard<'static, Option<Worker>>> {
    let mut g = WORKER.lock();
    if let Some(w) = g.as_mut() {
        if matches!(w.child.try_wait(), Ok(None)) {
            return Ok(g);
        }
        *g = None;
    }
    if !(cfg!(all(target_os = "macos", target_arch = "aarch64")) || cfg!(all(target_os = "windows", target_arch = "x86_64"))) {
        bail!("finding lyrics needs an Apple-silicon Mac or Windows");
    }
    let data = crate::stems::data_dir()?;
    let py = ensure_env()?;
    let dir = data.join("stems");
    let script = dir.join("lyrics_worker.py");
    std::fs::write(&script, WORKER_SCRIPT)?;
    let first = !model_marker(&data).exists();
    if first {
        crate::stems::log("system", "Getting the lyrics model ready (one time: downloads ~1.6 GB)…".into());
    }
    let errlog = std::fs::File::create(dir.join("lyrics.log"))?;
    let mut child = crate::stems::nice_command(&py)
        .args(["-X", "utf8"]) // Windows pipes otherwise decode job JSON as cp1252 (-I ignores PYTHONUTF8)
        .arg("-I")
        .arg(&script)
        .env("HF_HOME", dir.join("models").join("hf"))
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(errlog)
        .spawn()
        .context("couldn't start the lyrics finder")?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if tx.send(v).is_err() {
                    break;
                }
            }
        }
    });
    let ready = match rx.recv_timeout(Duration::from_secs(1800)) {
        Ok(v) => v,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the lyrics finder didn't start (see stems/lyrics.log)");
        }
    };
    if ready["ready"].as_bool() != Some(true) {
        let _ = child.kill();
        let _ = child.wait();
        bail!(match ready["error"].as_str() {
            Some(e) => format!("the lyrics finder couldn't start: {e}"),
            None => "the lyrics finder didn't start".to_string(),
        });
    }
    let _ = std::fs::write(model_marker(&data), "1");
    if first {
        crate::stems::log("system", "Lyrics finder ready".into());
    }
    *g = Some(Worker { child, stdin, events: rx });
    Ok(g)
}

/// Whisper (MLX on Apple silicon, faster-whisper elsewhere) in the stems Python env; installed once.
fn ensure_env() -> Result<PathBuf> {
    let py = crate::stems::ensure_env()?;
    let env = py.parent().and_then(|p| p.parent()).ok_or_else(|| anyhow!("bad env path"))?.to_path_buf();
    let marker = env.join(".djpenguin-lyrics");
    if std::fs::read_to_string(&marker).unwrap_or_default().trim() == ENV_VERSION {
        return Ok(py);
    }
    crate::stems::log("system", "Setting up the lyrics finder (one time)…".into());
    if let Some(uv) = crate::stems::find_uv() {
        crate::stems::run(Command::new(&uv).args(["pip", "install", "-q", "--python"]).arg(&py).args(PACKAGES), "installing Whisper")?;
    } else {
        crate::stems::run(Command::new(&py).args(["-m", "pip", "install", "-q"]).args(PACKAGES), "installing Whisper")?;
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let check = "import mlx_whisper, scipy.signal";
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    let check = "import faster_whisper, soundfile, scipy.signal, numpy; assert int(numpy.__version__.split('.')[0]) < 2";
    crate::stems::run(Command::new(&py).args(["-I", "-c", check]), "checking Whisper")?;
    std::fs::write(&marker, ENV_VERSION)?;
    Ok(py)
}

// ------------------------------------------------------------------ search

/// Lowercase letters and digits only ("Love," → "love", "I'll" → "ill").
fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

fn lev(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + (a[i - 1] != b[j - 1]) as usize);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Sung word `w` matches typed word `q` (a typo or a mis-heard letter is fine; the last typed
/// word may be unfinished).
fn close(w: &str, q: &str, last: bool) -> bool {
    w == q || (q.chars().count() >= 4 && lev(w, q) <= 1) || (last && q.chars().count() >= 2 && w.starts_with(q))
}

/// Every place `phrase` is sung, in order.
pub fn find(l: &Lyrics, phrase: &str) -> Vec<Hit> {
    let q: Vec<String> = phrase.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect();
    if q.is_empty() {
        return vec![];
    }
    let ws: Vec<String> = l.words.iter().map(|w| norm(&w.w)).collect();
    let mut out = vec![];
    let mut i = 0;
    while i + q.len() <= ws.len() {
        if q.iter().enumerate().all(|(j, x)| close(&ws[i + j], x, j + 1 == q.len())) {
            let (a, b) = (&l.words[i], &l.words[i + q.len() - 1]);
            let line = l.lines.iter().find(|x| x.w0 <= i && i < x.w1).map(|x| x.text.clone()).unwrap_or_default();
            let words = l.words[i..i + q.len()].iter().map(|w| w.w.as_str()).collect::<Vec<_>>().join(" ");
            out.push(Hit { occurrence: out.len() + 1, start: a.s, end: b.e, words, line });
            i += q.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Whole bars (0-based, from the first downbeat) that hold `start..end`: from the bar the phrase
/// starts in, 1, 2, 4, 8 or 16 bars long (the shortest that fits), or `bars` if given.
pub fn loop_bars(start: f64, end: f64, first_beat: f64, bpm: f64, total_bars: f64, bars: Option<f64>) -> (f64, f64) {
    let bar = 240.0 / bpm.max(1.0);
    // word times are ±0.1 s: snap to the nearest beat first, so a word sung on the downbeat
    // starts that bar, and a pickup half a beat or more early starts the bar before
    let beats = ((start - first_beat) / (bar / 4.0)).round();
    let sb = (beats / 4.0).floor().max(0.0).min((total_bars - 1.0).max(0.0));
    let n = match bars {
        Some(n) => n.round().max(1.0),
        None => [1.0, 2.0, 4.0, 8.0, 16.0].into_iter().find(|n| first_beat + (sb + n) * bar >= end + 0.05).unwrap_or(16.0),
    };
    (sb, (sb + n).min(total_bars.max(sb + 1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lyr(text: &[(&str, f64)]) -> Lyrics {
        let words: Vec<Word> = text.iter().map(|(w, s)| Word { w: w.to_string(), s: *s, e: s + 0.4 }).collect();
        let n = words.len();
        Lyrics { language: Some("en".into()), lines: vec![Line { text: "x".into(), s: 0.0, e: 99.0, w0: 0, w1: n }], words }
    }

    #[test]
    fn finds_every_time_a_phrase_is_sung() {
        let l = lyr(&[("Thursday,", 1.0), ("waiting", 2.0), ("for", 2.5), ("love,", 3.0), ("waiting", 4.0), ("for", 4.5), ("love.", 5.0), ("I'll", 6.0)]);
        let h = find(&l, "waiting for love");
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].start, h[1].start, h[1].end), (2.0, 4.0, 5.4));
        assert_eq!(h[1].occurrence, 2);
        assert_eq!(find(&l, "Waitin' for LOVE").len(), 2, "typos and case");
        assert_eq!(find(&l, "waiting for lo").len(), 2, "unfinished last word");
        assert_eq!(find(&l, "ill").len(), 1, "apostrophes");
        assert!(find(&l, "waiting for you").is_empty());
    }

    #[test]
    fn loops_are_whole_bars() {
        // 120 BPM: a bar is 2 s; first downbeat at 0.5 s
        assert_eq!(loop_bars(4.6, 5.9, 0.5, 120.0, 100.0, None), (2.0, 3.0), "fits in one bar");
        assert_eq!(loop_bars(4.6, 7.0, 0.5, 120.0, 100.0, None), (2.0, 4.0), "two bars");
        assert_eq!(loop_bars(4.42, 5.0, 0.5, 120.0, 100.0, None), (2.0, 3.0), "a hair before the downbeat → that bar");
        assert_eq!(loop_bars(4.1, 9.0, 0.5, 120.0, 100.0, None), (1.0, 5.0), "a pickup → the bar before; 4 bars");
        assert_eq!(loop_bars(4.6, 5.0, 0.5, 120.0, 100.0, Some(4.0)), (2.0, 6.0), "asked length");
        assert_eq!(loop_bars(198.0, 199.9, 0.5, 120.0, 100.0, None), (98.0, 100.0), "clamped to the song");
    }
}

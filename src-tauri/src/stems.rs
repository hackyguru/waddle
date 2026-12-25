//! Stems: the vocals or the instrumental of a library track, optionally retimed to another
//! tempo with the pitch kept (key lock) and/or transposed, e.g. a 128 BPM pop vocal at 174 for
//! a drum & bass flip.
//!
//! A stem is an ordinary library track whose path is a recipe:
//! `stem://{source_id}/{vocals|instrumental}?bpm={target or 0}&semi={semitones}`.
//! Separation (Demucs, in a Python env the app sets up once with uv) runs the first time a
//! source is needed and is cached; retiming (Signalsmith Stretch) happens on load (~1 s).

use std::path::{Path, PathBuf};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;

use crate::analysis::{self, Analysis, Section, Waveform};
use crate::decode::{self, Decoded};
use crate::engine::TrackBuf;
use serde_json::{json, Value};
use crate::library::Library;

pub const SCHEME: &str = "stem://";
const WORKER_SCRIPT: &str = include_str!("stems_worker.py");
/// PyTorch ≥ 2.1x runs htdemucs on the Mac GPU (~25× real time on Apple silicon).
const PACKAGES: &[&str] = &["torch==2.15.0", "torchaudio==2.11.1", "demucs==4.0.1", "soundfile", "numpy<2"];
/// Bump when PACKAGES change: existing envs get upgraded on next use.
const ENV_VERSION: &str = "2";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Vocals,
    Instrumental,
}

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Part::Vocals => "vocals",
            Part::Instrumental => "instrumental",
        }
    }
    pub fn parse(s: &str) -> Option<Part> {
        match s.to_lowercase().as_str() {
            "vocals" | "vocal" | "voice" | "acapella" | "a cappella" => Some(Part::Vocals),
            "instrumental" | "inst" | "instrumentals" | "music" | "beat" => Some(Part::Instrumental),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Recipe {
    pub src: i64,
    pub part: Part,
    /// Target tempo; None = the source's own.
    pub bpm: Option<f64>,
    pub semi: i32,
}

impl Recipe {
    pub fn path(&self) -> String {
        format!("{SCHEME}{}/{}?bpm={:.2}&semi={}", self.src, self.part.name(), self.bpm.unwrap_or(0.0), self.semi)
    }
    pub fn parse(path: &str) -> Option<Recipe> {
        let rest = path.strip_prefix(SCHEME)?;
        let (head, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (src, part) = head.split_once('/')?;
        let mut r = Recipe { src: src.parse().ok()?, part: Part::parse(part)?, bpm: None, semi: 0 };
        for kv in query.split('&') {
            match kv.split_once('=') {
                Some(("bpm", v)) => r.bpm = v.parse::<f64>().ok().filter(|b| *b > 0.0),
                Some(("semi", v)) => r.semi = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        Some(r)
    }
}

struct Ctx {
    data_dir: PathBuf,
    lib: Arc<Library>,
}
static CTX: OnceLock<Ctx> = OnceLock::new();
type LogFn = Box<dyn Fn(&str, String) + Send + Sync>;
static LOG: OnceLock<LogFn> = OnceLock::new();
/// One separation at a time (the worker handles one song at a time anyway).
static SEPARATING: Mutex<()> = Mutex::new(());
/// Sources waiting for / being separated: (src, started, progress 0..1).
static JOBS: Mutex<Vec<(i64, Option<Instant>, f32)>> = Mutex::new(Vec::new());
static FAILED: Mutex<Vec<(i64, String)>> = Mutex::new(Vec::new());
/// The last few separated sources, decoded (attaching them to a deck is then instant).
static PARTS: Mutex<Vec<(i64, Arc<TrackBuf>, Arc<TrackBuf>)>> = Mutex::new(Vec::new());
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);
/// The song being separated right now, as far as it's got (decks pick it up piece by piece).
static PARTIAL: Mutex<Option<Partial>> = Mutex::new(None);
static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone)]
pub struct Partial {
    pub src: i64,
    pub vocals: Arc<TrackBuf>,
    pub music: Arc<TrackBuf>,
    /// Seconds separated so far.
    pub valid: Vec<[f64; 2]>,
    /// Increases with every update.
    pub gen: u64,
}

/// What's been separated of `src` so far, if it's being separated right now.
pub fn partial(src: i64) -> Option<Partial> {
    PARTIAL.lock().as_ref().filter(|p| p.src == src).cloned()
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    events: crossbeam_channel::Receiver<Value>,
}

/// A separated piece of a song, as soon as it's ready.
pub struct Chunk {
    /// Seconds (of the song).
    pub start: f64,
    pub end: f64,
    /// Length of the whole song in stem frames, and the stems' sample rate.
    pub frames: usize,
    pub sr: u32,
    pub vocals: Vec<f32>,
    pub music: Vec<f32>,
    /// Chunks done so far / in total.
    pub done: usize,
    pub of: usize,
}

/// None = not being separated; Some((None, _)) = waiting its turn; Some((Some(t), p)) = running since t, p done.
pub fn job(src: i64) -> Option<(Option<Instant>, f32)> {
    JOBS.lock().iter().find(|j| j.0 == src).map(|j| (j.1, j.2))
}

/// Anything being separated or waiting to be?
pub fn busy() -> bool {
    !JOBS.lock().is_empty()
}

pub fn last_error(src: i64) -> Option<String> {
    FAILED.lock().iter().find(|j| j.0 == src).map(|j| j.1.clone())
}

struct JobGuard(i64);
impl Drop for JobGuard {
    fn drop(&mut self) {
        JOBS.lock().retain(|j| j.0 != self.0);
    }
}

/// The separated vocals and music of a source (separating first if needed), cached.
pub fn parts(src: i64) -> Result<(Arc<TrackBuf>, Arc<TrackBuf>)> {
    if let Some(p) = PARTS.lock().iter().find(|p| p.0 == src) {
        return Ok((p.1.clone(), p.2.clone()));
    }
    let dir = ensure_separated(src)?;
    let buf = |name: &str| -> Result<Arc<TrackBuf>> {
        let d = decode::decode_file(&dir.join(name))?;
        Ok(Arc::new(TrackBuf { track_id: src, samples: Arc::new(d.samples), sr: d.sample_rate, bpm: 0.0, first_beat: 0.0 }))
    };
    let (v, m) = (buf("vocals.flac")?, buf("instrumental.flac")?);
    let mut c = PARTS.lock();
    c.retain(|p| p.0 != src);
    c.insert(0, (src, v.clone(), m.clone()));
    c.truncate(3);
    Ok((v, m))
}

pub fn init(data_dir: PathBuf, lib: Arc<Library>) {
    // stems of streamed (Audius) tracks only live for the session
    let _ = std::fs::remove_dir_all(session_dir());
    let _ = CTX.set(Ctx { data_dir, lib });
}

pub fn set_logger(f: LogFn) {
    let _ = LOG.set(f);
}

pub(crate) fn log(kind: &str, msg: String) {
    if let Some(f) = LOG.get() {
        f(kind, msg);
    }
}

fn ctx() -> Result<&'static Ctx> {
    CTX.get().ok_or_else(|| anyhow!("stems not initialised"))
}

pub(crate) fn data_dir() -> Result<PathBuf> {
    Ok(ctx()?.data_dir.clone())
}

pub(crate) fn library() -> Result<Arc<Library>> {
    Ok(ctx()?.lib.clone())
}

fn session_dir() -> PathBuf {
    std::env::temp_dir().join("djpenguin-stems")
}

pub(crate) fn stem_dir(src: i64, src_path: &str) -> Result<PathBuf> {
    Ok(if src_path.contains("://") { session_dir().join(src.to_string()) } else { ctx()?.data_dir.join("stems").join(src.to_string()) })
}

fn done(d: &Path) -> bool {
    d.join("vocals.flac").exists() && d.join("instrumental.flac").exists()
}

/// Whether a source's stems are already separated (no wait when loading its stems).
pub fn is_separated(src: i64) -> bool {
    (|| -> Result<bool> {
        let t = ctx()?.lib.track(src).ok_or_else(|| anyhow!("no track"))?;
        Ok(done(&stem_dir(src, &t.path)?))
    })()
    .unwrap_or(false)
}

/// Separate a source into vocals.flac + instrumental.flac (cached).
pub fn ensure_separated(src: i64) -> Result<PathBuf> {
    separate_with(src, 0.0, &mut |_| {})
}

/// Separate a source, starting `first_sec` into the song and handing over every 20 s piece as
/// soon as it's done (so a playing deck can use it right away). Cached once complete.
pub fn separate_with(src: i64, first_sec: f64, on_chunk: &mut dyn FnMut(Chunk)) -> Result<PathBuf> {
    let c = ctx()?;
    let track = c.lib.track(src).ok_or_else(|| anyhow!("source track {src} not found"))?;
    let dir = stem_dir(src, &track.path)?;
    if done(&dir) {
        return Ok(dir);
    }
    {
        let mut j = JOBS.lock();
        if !j.iter().any(|x| x.0 == src) {
            j.push((src, None, 0.0));
        }
    }
    let _job = JobGuard(src);
    let _busy = SEPARATING.lock();
    if done(&dir) {
        return Ok(dir);
    }
    if let Some(j) = JOBS.lock().iter_mut().find(|x| x.0 == src) {
        j.1 = Some(Instant::now());
    }
    FAILED.lock().retain(|x| x.0 != src);
    let r = run_job(src, &track, &dir, first_sec, on_chunk);
    if PARTIAL.lock().as_ref().is_some_and(|p| p.src == src) {
        *PARTIAL.lock() = None;
    }
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("part-") || e.file_name() == "input.f32" {
            let _ = std::fs::remove_file(e.path());
        }
    }
    if let Err(e) = &r {
        FAILED.lock().push((src, e.to_string()));
    }
    r.map(|_| dir)
}

fn run_job(src: i64, track: &crate::library::Track, dir: &Path, first_sec: f64, on_chunk: &mut dyn FnMut(Chunk)) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let audio = decode::load(&track.path).with_context(|| format!("decoding {}", track.title))?;
    let sr = audio.sample_rate;
    let raw = dir.join("input.f32");
    let bytes: Vec<u8> = audio.samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    std::fs::write(&raw, bytes)?;
    drop(audio);
    let t0 = Instant::now();
    let mut guard = worker()?;
    let w = guard.as_mut().ok_or_else(|| anyhow!("stem separator not running"))?;
    let job = json!({"id": src, "input": raw, "sr": sr, "out": dir, "first": first_sec});
    if writeln!(w.stdin, "{job}").and_then(|_| w.stdin.flush()).is_err() {
        *guard = None;
        bail!("the stem separator stopped — try again");
    }
    let mut device = String::new();
    let (mut voc, mut mus, mut valid, mut stem_sr) = (Vec::<f32>::new(), Vec::<f32>::new(), Vec::<[f64; 2]>::new(), 44100u32);
    loop {
        let ev = match w.events.recv_timeout(std::time::Duration::from_secs(600)) {
            Ok(ev) => ev,
            Err(_) => {
                *guard = None;
                bail!("the stem separator stopped responding");
            }
        };
        if let Some(d) = ev["device"].as_str() {
            device = d.to_string();
        }
        if ev["id"].as_i64() != Some(src) {
            continue;
        }
        if let Some(err) = ev["error"].as_str() {
            bail!("{err}");
        }
        if ev["done"].as_bool() == Some(true) {
            break;
        }
        if let Some(k) = ev["chunk"].as_i64() {
            let base = dir.join(format!("part-{k}"));
            let read = |ext: &str| -> Result<Vec<f32>> {
                let p = base.with_extension(ext);
                let b = std::fs::read(&p)?;
                let _ = std::fs::remove_file(&p);
                Ok(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
            };
            let (done_n, of) = (ev["done_chunks"].as_u64().unwrap_or(0) as usize, ev["of"].as_u64().unwrap_or(1) as usize);
            if let Some(j) = JOBS.lock().iter_mut().find(|x| x.0 == src) {
                j.2 = done_n as f32 / of.max(1) as f32;
            }
            let c = Chunk {
                start: ev["start"].as_f64().unwrap_or(0.0),
                end: ev["end"].as_f64().unwrap_or(0.0),
                frames: ev["frames"].as_u64().unwrap_or(0) as usize,
                sr: ev["sr"].as_u64().unwrap_or(44100) as u32,
                vocals: read("v.f32")?,
                music: read("m.f32")?,
                done: done_n,
                of,
            };
            // assemble the whole song as pieces land, and publish it for the decks
            if voc.is_empty() {
                voc = vec![0.0; c.frames * 2];
                mus = vec![0.0; c.frames * 2];
                stem_sr = c.sr;
            }
            let s = ((c.start * c.sr as f64).round() as usize * 2).min(voc.len());
            let n = c.vocals.len().min(c.music.len()).min(voc.len() - s);
            voc[s..s + n].copy_from_slice(&c.vocals[..n]);
            mus[s..s + n].copy_from_slice(&c.music[..n]);
            valid.push([c.start, c.end]);
            // early pieces right away, then every few (each publish copies the song)
            if c.done < c.of && (c.done <= 2 || c.done % 3 == 0) {
                let buf = |x: &Vec<f32>| Arc::new(TrackBuf { track_id: src, samples: Arc::new(x.clone()), sr: stem_sr, bpm: 0.0, first_beat: 0.0 });
                *PARTIAL.lock() = Some(Partial { src, vocals: buf(&voc), music: buf(&mus), valid: valid.clone(), gen: GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) });
            }
            on_chunk(c);
        }
    }
    if PARTIAL.lock().as_ref().is_some_and(|p| p.src == src) {
        *PARTIAL.lock() = None;
    }
    if !done(dir) {
        bail!("stem separation finished without output");
    }
    if !voc.is_empty() {
        // the whole song is in memory already: no need to read the files back
        let mut c = PARTS.lock();
        c.retain(|p| p.0 != src);
        let buf = |x: Vec<f32>| Arc::new(TrackBuf { track_id: src, samples: Arc::new(x), sr: stem_sr, bpm: 0.0, first_beat: 0.0 });
        c.insert(0, (src, buf(voc), buf(mus)));
        c.truncate(3);
    }
    log("system", format!("Stems ready for {} ({:.0} s{})", track.title, t0.elapsed().as_secs_f64(), if device == "mps" { ", GPU" } else { "" }));
    Ok(())
}

/// The running separator (started — and the Python env set up — if needed).
fn worker() -> Result<parking_lot::MutexGuard<'static, Option<Worker>>> {
    let mut g = WORKER.lock();
    if let Some(w) = g.as_mut() {
        if matches!(w.child.try_wait(), Ok(None)) {
            return Ok(g);
        }
        *g = None;
    }
    let c = ctx()?;
    let py = ensure_env()?;
    let script = c.data_dir.join("stems").join("worker.py");
    std::fs::write(&script, WORKER_SCRIPT)?;
    let errlog = std::fs::File::create(c.data_dir.join("stems").join("worker.log"))?;
    let mut cmd = nice_command(&py);
    cmd.args(["-X", "utf8"]).arg("-I") // Windows pipes otherwise decode job JSON as cp1252
        .arg(&script)
        .env("TORCH_HOME", c.data_dir.join("stems").join("models"));
    #[cfg(unix)]
    cmd.env("PYTORCH_ENABLE_MPS_FALLBACK", "1");
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(errlog)
        .spawn()
        .context("couldn't start the stem separator")?;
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
    // first start downloads the model (~80 MB)
    let ready = rx.recv_timeout(std::time::Duration::from_secs(300)).map_err(|_| anyhow!("the stem separator didn't start (see stems/worker.log)"))?;
    if ready["ready"].as_bool() != Some(true) {
        bail!("the stem separator didn't start");
    }
    log("system", format!("Stem separator ready ({})", if ready["device"] == "mps" { "GPU" } else { "CPU" }));
    *g = Some(Worker { child, stdin, events: rx });
    Ok(g)
}

/// Start the separator in the background so the first song doesn't wait for it (only if
/// it's already set up: the one-time install happens when it's first needed).
pub fn warm_up() {
    std::thread::spawn(|| {
        let ok = ctx().map(|c| std::fs::read_to_string(c.data_dir.join("stems-env").join(".djpenguin-ready")).unwrap_or_default().trim() == ENV_VERSION).unwrap_or(false);
        if ok {
            let _ = worker();
        }
    });
}

pub(crate) fn find_uv() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "uv.exe" } else { "uv" };
    let home = if cfg!(target_os = "windows") {
        std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"))
    } else {
        std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
    }
    .unwrap_or_default();
    let mut c: Vec<PathBuf> = vec![PathBuf::from(&home).join(".local/bin").join(exe), PathBuf::from(&home).join(".cargo/bin").join(exe)];
    #[cfg(unix)]
    c.extend([PathBuf::from("/opt/homebrew/bin/uv"), PathBuf::from("/usr/local/bin/uv")]);
    if let Ok(path) = std::env::var("PATH") {
        c.extend(std::env::split_paths(&path).map(|p| p.join(exe)));
    }
    c.into_iter().find(|p| p.is_file())
}

/// `nice -n 10 program` on unix; plain `program` elsewhere (Windows has no nice;
/// process priority classes are a later refinement).
pub(crate) fn nice_command(program: &std::path::Path) -> Command {
    #[cfg(unix)]
    {
        let mut c = Command::new("/usr/bin/nice");
        c.args(["-n", "10"]).arg(program);
        c
    }
    #[cfg(not(unix))]
    {
        Command::new(program)
    }
}

/// A system Python for `python -m venv` when uv isn't around: `/usr/bin/python3`
/// on unix, otherwise `python3`/`python` probing on PATH (Windows).
fn system_python() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        let p = Path::new("/usr/bin/python3");
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    for exe in ["python3", "python"] {
        if Command::new(exe).arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false) {
            return Some(PathBuf::from(exe));
        }
    }
    None
}

pub(crate) fn run(cmd: &mut Command, what: &str) -> Result<()> {
    let out = cmd.output().with_context(|| format!("{what}: couldn't start"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{what} failed: {}", err.lines().last().unwrap_or(""));
    }
    Ok(())
}

/// The Python env with Demucs; created (or upgraded) once.
pub(crate) fn ensure_env() -> Result<PathBuf> {
    let c = ctx()?;
    std::fs::create_dir_all(c.data_dir.join("stems"))?;
    let env = c.data_dir.join("stems-env");
    let py = if cfg!(windows) { env.join("Scripts").join("python.exe") } else { env.join("bin/python") };
    let marker = env.join(".djpenguin-ready");
    if py.exists() && std::fs::read_to_string(&marker).unwrap_or_default().trim() == ENV_VERSION {
        return Ok(py);
    }
    log("system", "Setting up stem separation (one time: downloads ~300 MB, a few minutes)…".into());
    if let Some(uv) = find_uv() {
        run(Command::new(&uv).args(["venv", "--allow-existing", "-q", "--python", "3.11"]).arg(&env), "creating the Python env")?;
        run(Command::new(&uv).args(["pip", "install", "-q", "--python"]).arg(&py).args(PACKAGES), "installing Demucs")?;
    } else if let Some(sys_py) = system_python() {
        // numpy<2 (in PACKAGES) has no wheels for Python 3.13+: fail with a clear message.
        let ver = Command::new(&sys_py)
            .args(["-c", "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}')"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        if ver.as_deref() != Some("3.11") && ver.as_deref() != Some("3.12") {
            bail!(format!(
                "stem separation needs Python 3.11 or 3.12 (or uv): found {} — install uv (astral.sh/uv) or Python 3.11/3.12",
                ver.as_deref().unwrap_or("unknown version")
            ));
        }
        if !py.exists() {
            run(Command::new(&sys_py).args(["-m", "venv"]).arg(&env), "creating the Python env")?;
        }
        run(Command::new(&py).args(["-m", "pip", "install", "-q", "--upgrade"]).args(PACKAGES), "installing Demucs")?;
    } else {
        bail!("stem separation needs Python 3.11+ on PATH or uv (astral.sh/uv)");
    }
    run(Command::new(&py).args(["-I", "-c", "import demucs.pretrained, soundfile"]), "checking Demucs")?;
    std::fs::write(&marker, ENV_VERSION)?;
    log("system", "Stem separation is set up".into());
    Ok(py)
}

/// Render a stem: separated audio, retimed (pitch kept) and transposed per the recipe.
pub fn load(path: &str) -> Result<Decoded> {
    let r = Recipe::parse(path).ok_or_else(|| anyhow!("bad stem path {path}"))?;
    let c = ctx()?;
    let dir = ensure_separated(r.src)?;
    let d = decode::decode_file(&dir.join(format!("{}.flac", r.part.name())))?;
    let src_bpm = c.lib.analysis(r.src).map(|a| a.bpm).ok_or_else(|| anyhow!("source track {} isn't analyzed", r.src))?;
    let ratio = r.bpm.map(|b| b / src_bpm).unwrap_or(1.0);
    if (ratio - 1.0).abs() < 1e-4 && r.semi == 0 {
        return Ok(d);
    }
    let frames = d.frames();
    let out_frames = (frames as f64 / ratio).round() as usize;
    let mut out = vec![0f32; out_frames * 2];
    let mut st = signalsmith_stretch::Stretch::preset_default(2, d.sample_rate);
    if r.semi != 0 {
        st.set_transpose_factor_semitones(r.semi as f32, None);
        // keep the voice's character (formants) when shifting the key
        st.set_formant_factor(1.0, true);
    }
    st.exact(&d.samples, &mut out);
    Ok(Decoded { samples: out, sample_rate: d.sample_rate })
}

/// Analysis of a rendered stem: the source's beat grid scaled to the new tempo (detecting tempo
/// on a vocal alone is unreliable), the key shifted, and for vocals, sections from where the
/// singing is: intro / verse / hook / break / outro.
pub fn analyze(lib: &Library, path: &str, d: &Decoded) -> Result<(Analysis, Waveform)> {
    let r = Recipe::parse(path).ok_or_else(|| anyhow!("bad stem path {path}"))?;
    let src = lib.analysis(r.src).ok_or_else(|| anyhow!("source track {} isn't analyzed", r.src))?;
    let ratio = r.bpm.map(|b| b / src.bpm).unwrap_or(1.0);
    let (key, camelot) = shift_key(&src.camelot, r.semi).unwrap_or((src.key.clone(), src.camelot.clone()));
    let (mut a, wf) = analysis::analyze_with_grid(&d.samples, d.sample_rate, src.bpm * ratio, src.first_beat / ratio, key, camelot);
    match r.part {
        Part::Instrumental => {
            a.sections = src.sections.iter().filter(|s| s.start_bar < a.bars).map(|s| Section { kind: s.kind.clone(), start_bar: s.start_bar, end_bar: s.end_bar.min(a.bars) }).collect();
            a.mix_out_bar = src.mix_out_bar.min(a.bars);
        }
        Part::Vocals => {
            a.sections = vocal_sections(&a.bar_energy, &src.bar_energy, a.bars);
            a.mix_out_bar = a.sections.iter().rev().find(|s| s.kind == "hook").map(|s| s.start_bar).unwrap_or(a.mix_out_bar);
        }
    }
    Ok((a, wf))
}

/// Sections of a vocal stem from per-bar vocal level (`voc`) and the full mix's level (`mix`):
/// sung phrases snapped to 4-bar boundaries; the loudest phrases (the chorus) are "hook".
pub fn vocal_sections(voc: &[f32], mix: &[f32], bars: usize) -> Vec<Section> {
    let bars = bars.min(voc.len());
    let mut on: Vec<bool> = (0..bars).map(|b| voc[b] > 0.18).collect();
    // fill 1-bar breaths, drop lone blips
    for b in 1..bars.saturating_sub(1) {
        if !on[b] && on[b - 1] && on[b + 1] {
            on[b] = true;
        }
    }
    let mut runs: Vec<(usize, usize)> = vec![];
    let mut b = 0;
    while b < bars {
        if on[b] {
            let s = b;
            while b < bars && on[b] {
                b += 1;
            }
            if b - s >= 2 {
                let (s4, e4) = (s / 4 * 4, ((b + 3) / 4 * 4).min(bars));
                match runs.last_mut() {
                    Some(last) if s4 <= last.1 => last.1 = e4,
                    _ => runs.push((s4, e4)),
                }
            }
        } else {
            b += 1;
        }
    }
    if runs.is_empty() {
        return vec![Section { kind: "instrumental".into(), start_bar: 0, end_bar: bars }];
    }
    // split long runs into 8-bar phrases and score them
    let mean = |v: &[f32], s: usize, e: usize| v.get(s..e.min(v.len())).map(|x| x.iter().sum::<f32>() / x.len().max(1) as f32).unwrap_or(0.0);
    let mut chunks: Vec<(usize, usize, f32)> = vec![];
    for &(s, e) in &runs {
        let step = if e - s > 16 { 8 } else { e - s };
        let mut c = s;
        while c < e {
            let ce = (c + step).min(e);
            chunks.push((c, ce, mean(mix, c, ce) + 0.5 * mean(voc, c, ce)));
            c = ce;
        }
    }
    let best = chunks.iter().map(|c| c.2).fold(0.0f32, f32::max);
    let mut out: Vec<Section> = vec![];
    let mut cursor = 0;
    for (i, &(s, e, score)) in chunks.iter().enumerate() {
        if s > cursor {
            out.push(Section { kind: if i == 0 { "intro" } else { "break" }.into(), start_bar: cursor, end_bar: s });
        }
        let kind = if score >= 0.88 * best { "hook" } else { "verse" };
        match out.last_mut() {
            Some(l) if l.kind == kind && l.end_bar == s => l.end_bar = e,
            _ => out.push(Section { kind: kind.into(), start_bar: s, end_bar: e }),
        }
        cursor = e;
    }
    if cursor < bars {
        out.push(Section { kind: "outro".into(), start_bar: cursor, end_bar: bars });
    }
    out
}

const KEY_NAMES: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

fn parse_camelot(c: &str) -> Option<(i32, bool)> {
    let c = c.trim();
    let minor = c.ends_with('A') || c.ends_with('a');
    let n: i32 = c[..c.len().checked_sub(1)?].parse().ok()?;
    (1..=12).contains(&n).then_some((n, minor))
}

/// Key + Camelot code after transposing by `semi` semitones (one semitone = 7 steps on the wheel).
pub fn shift_key(camelot: &str, semi: i32) -> Option<(String, String)> {
    let (n, minor) = parse_camelot(camelot)?;
    let n2 = (n - 1 + 7 * semi).rem_euclid(12) + 1;
    let pc = if minor { (9 + 7 * (n2 - 8)).rem_euclid(12) } else { (7 * (n2 - 8)).rem_euclid(12) };
    Some((format!("{}{}", KEY_NAMES[pc as usize], if minor { "m" } else { "" }), format!("{n2}{}", if minor { "A" } else { "B" })))
}

/// 0 = same key, 1 = a smooth neighbour (±1 on the wheel or relative major/minor), 2 = clash.
pub fn key_distance(a: &str, b: &str) -> u32 {
    match (parse_camelot(a), parse_camelot(b)) {
        (Some((n1, m1)), Some((n2, m2))) => {
            let d = (n1 - n2).rem_euclid(12).min((n2 - n1).rem_euclid(12));
            if m1 == m2 && d == 0 {
                0
            } else if (m1 == m2 && d == 1) || (m1 != m2 && d == 0) {
                1
            } else {
                2
            }
        }
        _ => 2,
    }
}

/// Smallest transposition (|semi| ≤ 3) that puts `src` in key with `target`.
pub fn match_semitones(src: &str, target: &str) -> i32 {
    (-3..=3)
        .min_by_key(|&s| {
            let c = shift_key(src, s).map(|k| k.1).unwrap_or_default();
            key_distance(&c, target) * 10 + (s as i32).unsigned_abs() * 2 + (s > 0) as u32
        })
        .unwrap_or(0)
}

/// Tempo for a stem of a `src_bpm` track to sit in a `target` set: full-time, half-time or
/// double-time, whichever needs the least stretch (or the feel asked for).
pub fn choose_bpm(src_bpm: f64, target: f64, feel: &str) -> f64 {
    let cands: Vec<f64> = match feel {
        "full" => vec![target],
        "half" => vec![target / 2.0],
        _ => vec![target, target / 2.0, target * 2.0],
    };
    cands.into_iter().min_by(|a, b| (a / src_bpm).ln().abs().total_cmp(&(b / src_bpm).ln().abs())).unwrap_or(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_and_tempo() {
        assert_eq!(shift_key("8A", 0).unwrap(), ("Am".into(), "8A".into()));
        assert_eq!(shift_key("5A", 0).unwrap().0, "Cm");
        assert_eq!(shift_key("8B", 0).unwrap().0, "C");
        assert_eq!(shift_key("8A", 1).unwrap(), ("Bbm".into(), "3A".into()));
        assert_eq!(shift_key("8A", -2).unwrap().0, "Gm");
        assert_eq!(key_distance("8A", "9A"), 1);
        assert_eq!(key_distance("8A", "8B"), 1);
        assert_eq!(key_distance("8A", "10A"), 2);
        assert_eq!(match_semitones("9A", "10A"), 0); // already a neighbour
        let s = match_semitones("6A", "10A");
        assert!(key_distance(&shift_key("6A", s).unwrap().1, "10A") <= 1 && s.abs() <= 2, "{s}");
        assert_eq!(choose_bpm(128.0, 174.0, "auto"), 174.0);
        assert_eq!(choose_bpm(100.0, 174.0, "auto"), 87.0);
        assert_eq!(choose_bpm(128.0, 174.0, "half"), 87.0);
        let r = Recipe { src: 11, part: Part::Vocals, bpm: Some(174.0), semi: -1 };
        let p = Recipe::parse(&r.path()).unwrap();
        assert_eq!((p.src, p.part, p.bpm, p.semi), (11, Part::Vocals, Some(174.0), -1));
    }
    #[test]
    fn vocal_sections_find_the_hook() {
        // 4 bars intro, 16 verse (quiet mix), 4 gap, 8 chorus (loud mix), 4 outro
        let mut voc = vec![0.0f32; 36];
        let mut mix = vec![0.3f32; 36];
        for b in 4..20 { voc[b] = 0.6; }
        for b in 24..32 { voc[b] = 0.9; mix[b] = 1.0; }
        let s = vocal_sections(&voc, &mix, 36);
        let k: Vec<(&str, usize, usize)> = s.iter().map(|x| (x.kind.as_str(), x.start_bar, x.end_bar)).collect();
        assert_eq!(k, vec![("intro", 0, 4), ("verse", 4, 20), ("break", 20, 24), ("hook", 24, 32), ("outro", 32, 36)]);
    }
}

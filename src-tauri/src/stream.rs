//! Going live on streaming platforms: Twitch, YouTube, Kick, Mixcloud or any RTMP server (the mix
//! with the visualizer drawn live), and Icecast web radios (sound only).
//!
//! Optional, like Logos radio (radio.rs): the encoder (ffmpeg) is downloaded when the DJ asks for
//! it. Picture and sound are cut from the same stream of samples, so they can't drift apart.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, PipeWriter, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::radio::{download, to_s16, Asset};
use crate::recorder::RecTap;

#[cfg(target_arch = "aarch64")]
const ENCODER: Asset = Asset {
    file: "ffmpeg.gz",
    url: "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-darwin-arm64.gz",
    size: 19_246_198,
    sha256: "8923876afa8db5585022d7860ec7e589af192f441c56793971276d450ed3bbfa",
};
#[cfg(not(target_arch = "aarch64"))]
const ENCODER: Asset = Asset {
    file: "ffmpeg.gz",
    url: "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-darwin-x64.gz",
    size: 25_296_431,
    sha256: "929b375c1182d956c51f7ac25e0b2b0411fb01f6f407aa15c9758efeb4242106",
};

/// ffmpeg already on the system PATH (the Windows route: the downloadable ENCODER above is
/// a darwin build in both arch branches, and ffmpeg-static ships no Windows binary).
pub(crate) fn system_ffmpeg() -> Option<PathBuf> {
    let exe = if cfg!(target_os = "windows") { "ffmpeg.exe" } else { "ffmpeg" };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe)).find(|c| c.is_file())
}

const W: usize = 1280;
const H: usize = 720;
const FPS: usize = 30;
/// Samples around each video frame: what the visualizer looks at.
const WINDOW: usize = 2048;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Twitch,
    YouTube,
    Kick,
    Mixcloud,
    Icecast,
    Custom,
}

/// How to reach a platform. Remembered between sessions in platforms.json: mode 0o600 on
/// unix, a user-only ACL (icacls, best-effort) on Windows, over per-user AppData ACLs.
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
#[serde(default)]
pub struct Target {
    /// Kick, Icecast and Custom: the address. The others have a fixed one.
    pub server: String,
    /// Stream key; Icecast: the source password.
    pub key: String,
    /// Icecast: the station's name.
    pub name: String,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    None,
    Setup,
    Ready,
    Connecting,
    Live,
    Reconnecting,
    Stopping,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Status {
    pub available: bool,
    /// Video streaming works (macOS only today; Windows is audio-only/Icecast).
    pub video: bool,
    pub phase: Phase,
    pub progress: f32,
    pub download: u64,
    pub platform: Option<Platform>,
    pub secs: f64,
    pub error: Option<String>,
    /// Platforms with a remembered key (the keys themselves never leave this side), their address and name.
    pub saved: BTreeMap<Platform, (String, String)>,
}

/// What the audience hears right now.
#[derive(Clone, Default)]
pub struct OnAir {
    /// 0 = deck 1 … 1 = deck 2.
    pub balance: f32,
    /// (title, artist)
    pub song: Option<(String, String)>,
}

pub struct Hooks {
    pub tap: Box<dyn Fn(Option<Box<RecTap>>) + Send + Sync>,
    pub sample_rate: Box<dyn Fn() -> u32 + Send + Sync>,
    pub on_air: Arc<dyn Fn() -> OnAir + Send + Sync>,
    pub log: Box<dyn Fn(&str, String) + Send + Sync>,
}

pub struct Stream {
    dir: PathBuf,
    hooks: Hooks,
    status: Mutex<Status>,
    started: Mutex<Option<Instant>>,
    targets: Mutex<BTreeMap<Platform, Target>>,
    cancel: AtomicBool,
}

impl Stream {
    pub fn new(dir: PathBuf, hooks: Hooks) -> Arc<Stream> {
        let targets = std::fs::read_to_string(dir.join("platforms.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let _ = std::fs::create_dir_all(&dir); // remember() writes platforms.json here, setup or not
        let s = Stream {
            dir,
            hooks,
            status: Mutex::new(Status { available: cfg!(any(target_os = "macos", target_os = "windows")), video: cfg!(target_os = "macos"), download: if cfg!(target_os = "windows") { 0 } else { ENCODER.size }, ..Default::default() }),
            started: Mutex::new(None),
            targets: Mutex::new(targets),
            cancel: AtomicBool::new(false),
        };
        s.status.lock().phase = s.idle_phase();
        s.list_saved();
        Arc::new(s)
    }

    pub fn status(&self) -> Status {
        let mut s = self.status.lock().clone();
        s.secs = self.started.lock().map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        s
    }

    fn local_ffmpeg(&self) -> PathBuf {
        self.dir.join(if cfg!(target_os = "windows") { "ffmpeg.exe" } else { "ffmpeg" })
    }
    fn ffmpeg(&self) -> PathBuf {
        let local = self.local_ffmpeg();
        if local.exists() {
            local
        } else {
            system_ffmpeg().unwrap_or(local)
        }
    }
    fn idle_phase(&self) -> Phase {
        if self.ffmpeg().exists() { Phase::Ready } else { Phase::None }
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn list_saved(&self) {
        let saved = self.targets.lock().iter().map(|(p, t)| (*p, (t.server.clone(), t.name.clone()))).collect();
        self.status.lock().saved = saved;
    }

    fn begin(self: &Arc<Self>, from: Phase, phase: Phase, platform: Option<Platform>, work: impl FnOnce(&Stream) -> Result<()> + Send + 'static) -> Result<()> {
        {
            let mut s = self.status.lock();
            if !s.available || s.phase != from {
                bail!("Already busy");
            }
            (s.phase, s.progress, s.error, s.platform) = (phase, 0.0, None, platform);
        }
        self.cancel.store(false, Ordering::Relaxed);
        let me = self.clone();
        std::thread::Builder::new().name("stream".into()).spawn(move || {
            let res = work(&me);
            *me.started.lock() = None;
            let failed = res.err().filter(|_| !me.cancelled()).map(|e| format!("{e:#}"));
            if let Some(e) = &failed {
                (me.hooks.log)("error", format!("Streaming: {e}"));
            }
            let mut s = me.status.lock();
            s.phase = me.idle_phase();
            s.error = failed;
        })?;
        Ok(())
    }

    pub fn setup(self: &Arc<Self>) -> Result<()> {
        self.begin(Phase::None, Phase::Setup, None, |s| {
            std::fs::create_dir_all(&s.dir)?;
            if cfg!(target_os = "windows") {
                if system_ffmpeg().is_some() {
                    return Ok(());
                }
                bail!("ffmpeg is not on PATH — install it (`winget install Gyan.FFmpeg`) and restart Waddle; the one-click encoder download is for macOS/Linux only");
            }
            download(&ENCODER, &s.dir, &|| s.cancelled(), &|n| s.status.lock().progress = n as f32 / ENCODER.size as f32)?;
            let gz = s.dir.join(ENCODER.file);
            let part = s.dir.join("ffmpeg.part");
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            opts.mode(0o755);
            let out = opts.open(&part)?;
            let ok = Command::new("/usr/bin/gunzip").arg("-c").arg(&gz).stdin(Stdio::null()).stdout(out).stderr(Stdio::null()).status()?.success();
            if !ok {
                bail!("couldn't unpack the encoder");
            }
            std::fs::rename(&part, s.local_ffmpeg())?;
            let _ = std::fs::remove_file(&gz);
            Ok(())
        })
    }

    /// Go live. Empty fields of `t` are filled from what's remembered for the platform.
    pub fn start(self: &Arc<Self>, p: Platform, mut t: Target) -> Result<()> {
        if let Some(old) = self.targets.lock().get(&p) {
            // the key only goes back to the server it was entered for
            if t.key.trim().is_empty() && (t.server.trim().is_empty() || t.server.trim() == old.server) {
                t.key = old.key.clone();
            }
        }
        t = Target { server: t.server.trim().into(), key: t.key.trim().into(), name: t.name.trim().into() };
        let out = Output::new(p, &t)?;
        if !out.audio_only && !cfg!(target_os = "macos") {
            bail!("Video streaming isn't available on this platform yet — use Icecast (audio-only)");
        }
        self.begin(Phase::Ready, Phase::Connecting, Some(p), move |s| {
            s.remember(p, Some(t))?;
            s.broadcast(&out)
        })
    }

    /// Forget a platform's key.
    pub fn forget(&self, p: Platform) -> Result<()> {
        self.remember(p, None)
    }

    fn remember(&self, p: Platform, t: Option<Target>) -> Result<()> {
        // Serialize the prospective map and persist first; only mutate the in-memory
        // targets after the file is safely renamed, so a failed write cannot diverge them.
        let json = {
            let mut all = self.targets.lock().clone();
            match &t {
                Some(t) => all.insert(p, t.clone()),
                None => all.remove(&p),
            };
            serde_json::to_string_pretty(&all)?
        };
        let tmp = self.dir.join("platforms.json.tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        opts.open(&tmp)?.write_all(json.as_bytes())?;
        std::fs::rename(&tmp, self.dir.join("platforms.json"))?;
        match t {
            Some(t) => self.targets.lock().insert(p, t),
            None => self.targets.lock().remove(&p),
        };
        #[cfg(windows)]
        {
            // No unix mode bits on Windows: give the secrets file a user-only DACL
            // (best-effort; per-user AppData ACLs are the fallback).
            if let Ok(user) = std::env::var("USERNAME") {
                let _ = Command::new("icacls")
                    .args([self.dir.join("platforms.json").to_string_lossy().into_owned(), "/inheritance:r".into(), "/grant:r".into(), format!("{user}:F")])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
        self.list_saved();
        Ok(())
    }

    /// Go off air, or cancel the download.
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let mut s = self.status.lock();
        if matches!(s.phase, Phase::Connecting | Phase::Live | Phase::Reconnecting) {
            s.phase = Phase::Stopping;
        }
    }

    fn set_phase(&self, p: Phase) {
        let mut s = self.status.lock();
        if s.phase != Phase::Stopping {
            s.phase = p;
        }
    }

    fn broadcast(&self, out: &Output) -> Result<()> {
        let mut was_live = false;
        let mut fails = 0;
        let mut told: Option<(String, String)> = None;
        while !self.cancelled() {
            self.set_phase(if was_live { Phase::Reconnecting } else { Phase::Connecting });
            let sr = (self.hooks.sample_rate)().max(8000);
            let (mut enc, tap) = Encoder::start(&self.ffmpeg(), out, sr, self.hooks.on_air.clone())?;
            (self.hooks.tap)(Some(Box::new(tap)));
            let t0 = Instant::now();
            let mut live_at: Option<Instant> = None;
            let why = loop {
                std::thread::sleep(Duration::from_millis(200));
                if self.cancelled() {
                    break None;
                }
                if !enc.alive() {
                    break Some(enc.why(out));
                }
                if (self.hooks.sample_rate)().max(8000) != sr {
                    break None; // the sound card changed: start over at its rate
                }
                if live_at.is_none() && enc.sent() >= 2.0 {
                    live_at = Some(Instant::now());
                    was_live = true;
                    self.started.lock().get_or_insert_with(Instant::now);
                    self.set_phase(Phase::Live);
                    told = None;
                }
                if live_at.is_none() && t0.elapsed() > Duration::from_secs(30) {
                    break Some("The server doesn't answer".into());
                }
                if live_at.is_some_and(|t| t.elapsed() > Duration::from_secs(30)) {
                    fails = 0;
                }
                if live_at.is_some() && out.audio_only {
                    let song = (self.hooks.on_air)().song;
                    if song.is_some() && song != told {
                        out.tell_song(song.as_ref().unwrap());
                        told = song;
                    }
                }
            };
            (self.hooks.tap)(None);
            enc.finish();
            if let Some(why) = why {
                fails += 1;
                // a wrong key never gets far; a bad connection deserves patience
                if fails >= if was_live { 8 } else { 2 } {
                    bail!(why);
                }
                self.set_phase(if was_live { Phase::Reconnecting } else { Phase::Connecting });
                for _ in 0..(10 * fails.min(10)) {
                    if !self.cancelled() {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Where ffmpeg sends the stream.
struct Output {
    url: String,
    key: String,
    audio_only: bool,
    tls: bool,
    name: String,
    /// Icecast: host:port, mount.
    icecast: Option<(String, String)>,
}

impl Output {
    fn new(p: Platform, t: &Target) -> Result<Output> {
        let key = t.key.as_str();
        if key.is_empty() && p != Platform::Custom {
            bail!(if p == Platform::Icecast { "Enter the source password" } else { "Enter your stream key" });
        }
        if [key, &t.server, &t.name].iter().any(|s| s.chars().any(|c| c.is_control())) || key.contains(char::is_whitespace) || t.server.contains(char::is_whitespace) {
            bail!("That has a space or line break in it");
        }
        let mut out = Output { url: String::new(), key: key.into(), audio_only: false, tls: false, name: t.name.clone(), icecast: None };
        let server = match p {
            Platform::Twitch => "rtmps://ingest.global-contribute.live-video.net:443/app",
            Platform::YouTube => "rtmps://a.rtmps.youtube.com:443/live2",
            Platform::Mixcloud => "rtmp://rtmp.mixcloud.com/broadcast",
            Platform::Kick | Platform::Custom => t.server.trim_end_matches('/'),
            Platform::Icecast => {
                let s = t.server.as_str();
                out.tls = s.starts_with("https://");
                let s = s.split_once("://").map_or(s, |x| x.1);
                let s = s.rsplit_once('@').map_or(s, |x| x.1);
                let (host, mount) = s.split_once('/').unwrap_or((s, ""));
                if host.is_empty() || mount.is_empty() {
                    bail!("Enter the server with its mount point, like radio.example.com:8000/live");
                }
                let host = if host.contains(':') { host.to_string() } else { format!("{host}:{}", if out.tls { 443 } else { 8000 }) };
                out.audio_only = true;
                out.url = format!("icecast://source:{}@{host}/{mount}", percent(key));
                out.icecast = Some((host, format!("/{mount}")));
                return Ok(out);
            }
        };
        let rest = server.strip_prefix("rtmps://").or(server.strip_prefix("rtmp://")).filter(|r| !r.is_empty());
        let Some(rest) = rest else { bail!("The server address starts with rtmp:// or rtmps://") };
        // Kick shows its address without the app part
        let server = if p == Platform::Kick && !rest.contains('/') { format!("{}{}/app", server, if rest.contains(':') { "" } else { ":443" }) } else { server.to_string() };
        out.url = if key.is_empty() { server } else { format!("{server}/{key}") };
        Ok(out)
    }

    fn args(&self, sr: u32) -> Vec<String> {
        let sound = format!("-f s16le -ar {sr} -ac 2 -thread_queue_size 1024");
        let mut a: Vec<String> = "-hide_banner -loglevel error -nostats -progress pipe:1 -stats_period 0.5".split(' ').map(Into::into).collect();
        let mut add = |s: &str| a.extend(s.split(' ').map(String::from));
        if self.audio_only {
            add(&format!("{sound} -i pipe:0 -c:a libmp3lame -b:a 192k -ar {} -content_type audio/mpeg", if sr == 48000 { 48000 } else { 44100 }));
            if self.tls {
                add("-tls 1");
            }
            if !self.name.is_empty() {
                a.extend(["-ice_name".into(), self.name.clone()]);
            }
            a.extend(["-f".into(), "mp3".into()]);
        } else {
            add(&format!("-f rawvideo -pix_fmt bgra -s {W}x{H} -r {FPS} -thread_queue_size 16 -i pipe:0 {sound} -i pipe:3 -map 0:v -map 1:a"));
            // a keyframe every 2 s is what the platforms ask for
            add(&format!("-c:v h264_videotoolbox -realtime 1 -allow_sw 1 -profile:v main -pix_fmt nv12 -b:v 3000k -maxrate 3500k -bufsize 6000k -g {} -bf 0", FPS * 2));
            add(&format!("-c:a aac -b:a 160k -ar {} -flvflags no_duration_filesize -f flv", if sr == 48000 { 48000 } else { 44100 }));
        }
        a.push(self.url.clone());
        a
    }

    /// Icecast: the title players show.
    fn tell_song(&self, (title, artist): &(String, String)) {
        let Some((host, mount)) = &self.icecast else { return };
        let song = if artist.is_empty() { title.clone() } else { format!("{artist} - {title}") };
        let url = format!("http{}://{host}/admin/metadata?mode=updinfo&charset=UTF-8&mount={}&song={}", if self.tls { "s" } else { "" }, percent(mount), percent(&song));
        let auth = format!("Basic {}", base64(format!("source:{}", self.key).as_bytes()));
        std::thread::spawn(move || {
            let _ = ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(8)).build().get(&url).set("Authorization", &auth).call();
        });
    }

    /// ffmpeg's complaint in plain words, without the key.
    fn explain(&self, errors: &str) -> String {
        let e = errors.to_lowercase();
        let has = |w: &[&str]| w.iter().any(|w| e.contains(w));
        let secret = if self.audio_only { "password" } else { "stream key" };
        if has(&["401", "403", "unauthorized", "forbidden", "authentication", "not authorized"]) {
            return format!("The server refused the {secret}");
        }
        if has(&["failed to resolve", "connection refused", "timed out", "no route", "unreachable", "nodename"]) {
            return "Couldn't reach the server".into();
        }
        if has(&["broken pipe", "input/output error", "connection reset", "end of file", "server error"]) || e.trim().is_empty() {
            return format!("The server closed the connection. Check the {secret}");
        }
        let line = errors.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        let line = line.replace(&self.url, "the server");
        let line = if self.key.is_empty() { line } else { line.replace(&self.key, "…").replace(&percent(&self.key), "…") };
        line.chars().take(160).collect()
    }
}

fn percent(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    b.chunks(3)
        .flat_map(|c| {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            (0..4).map(move |i| if i <= c.len() { A[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' })
        })
        .collect()
}

/// ffmpeg with its feeder threads.
struct Encoder {
    child: Child,
    stop: Arc<AtomicBool>,
    /// Seconds it has sent.
    sent: Arc<Mutex<f64>>,
    errors: Arc<Mutex<String>>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Encoder {
    fn start(ffmpeg: &Path, out: &Output, sr: u32, on_air: Arc<dyn Fn() -> OnAir + Send + Sync>) -> Result<(Encoder, RecTap)> {
        let mut cmd = Command::new(ffmpeg);
        cmd.args(out.args(sr)).stdout(Stdio::piped()).stderr(Stdio::piped());
        // with a picture: video on fd 0, sound on fd 3
        let (first_rx, first) = std::io::pipe()?;
        cmd.stdin(first_rx);
        #[allow(unused_mut)] // assigned only in the unix fd-3 block below
        let mut sound: Option<PipeWriter> = None;
        #[allow(unused_mut)]
        let mut sound_rx: Option<std::io::PipeReader> = None;
        // The fd-3 sound pipe is POSIX-only (pre_exec/dup2). On other platforms the picture
        // path stays unavailable (draw() is a no-op there too) and sound stays unwired.
        #[cfg(unix)]
        if !out.audio_only {
            let (rx, tx) = std::io::pipe()?;
            let fd = rx.as_raw_fd();
            unsafe {
                cmd.pre_exec(move || {
                    // dup2 onto itself would keep close-on-exec
                    let r = if fd == 3 { libc::fcntl(3, libc::F_SETFD, 0) } else { libc::dup2(fd, 3) };
                    if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
                });
            }
            sound = Some(tx);
            sound_rx = Some(rx);
        }
        let mut child = cmd.spawn().context("couldn't start the encoder")?;
        drop(cmd); // our copies of the read ends: the writers must notice when ffmpeg is gone
        drop(sound_rx);

        let sent = Arc::new(Mutex::new(0.0));
        let (s2, stdout) = (sent.clone(), child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(us) = l.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
                    *s2.lock() = us / 1e6;
                }
            }
        });
        let errors = Arc::new(Mutex::new(String::new()));
        let (e2, stderr) = (errors.clone(), child.stderr.take().unwrap());
        let reader = std::thread::spawn(move || {
            for l in BufReader::new(stderr).lines().map_while(Result::ok) {
                let mut e = e2.lock();
                if e.len() < 4000 {
                    e.push_str(&l);
                    e.push('\n');
                }
            }
        });

        let stop = Arc::new(AtomicBool::new(false));
        let (tap, full, free) = crate::recorder::pool();
        let st = stop.clone();
        std::thread::Builder::new().name("stream-sound".into()).spawn(move || {
            let Some(sound) = sound else { return feed(full, free, sr, &st, first, None) };
            let (tx, rx) = crossbeam_channel::unbounded::<Vec<f32>>();
            let st2 = st.clone();
            let _ = std::thread::Builder::new().name("stream-picture".into()).spawn(move || draw(rx, sr, &st2, first, on_air));
            feed(full, free, sr, &st, sound, Some(tx));
        })?;
        Ok((Encoder { child, stop, sent, errors, reader: Some(reader) }, tap))
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    fn sent(&self) -> f64 {
        *self.sent.lock()
    }
    fn why(&mut self, out: &Output) -> String {
        if let Some(r) = self.reader.take() {
            let _ = r.join(); // ffmpeg is gone: read what it said to the end
        }
        out.explain(&self.errors.lock())
    }

    /// Let it say goodbye to the server.
    fn finish(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let t0 = Instant::now();
        while self.alive() && t0.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Write the sound, and hand the picture thread the samples around each video frame.
fn feed(full: crossbeam_channel::Receiver<Vec<f32>>, free: crossbeam_channel::Sender<Vec<f32>>, sr: u32, stop: &AtomicBool, mut pipe: PipeWriter, frames: Option<crossbeam_channel::Sender<Vec<f32>>>) {
    let mut cutter = Cutter::new(sr);
    let mut bytes = Vec::new();
    let silence = vec![0f32; sr as usize / 4 * 2];
    let mut heard = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let got = full.recv_timeout(Duration::from_millis(100));
        let x: &[f32] = match &got {
            Ok(b) => b,
            // no sound card for a moment: keep the stream up
            Err(crossbeam_channel::RecvTimeoutError::Timeout) if heard.elapsed() > Duration::from_millis(500) => &silence,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        heard = if got.is_ok() { Instant::now() } else { heard + Duration::from_millis(250) };
        if let Some(tx) = &frames {
            cutter.push(x, |w| {
                let _ = tx.send(w);
            });
        }
        to_s16(x, &mut bytes);
        if pipe.write_all(&bytes).is_err() {
            break;
        }
        if let Ok(mut b) = got {
            b.clear();
            let _ = free.try_send(b);
        }
    }
}

/// Cuts the sound into one window per video frame, counted in samples.
struct Cutter {
    sr: u64,
    buf: Vec<f32>,
    /// Sample (frame) number of buf[0].
    base: u64,
    next: u64,
}

impl Cutter {
    fn new(sr: u32) -> Cutter {
        // half a window of silence before the first sample
        Cutter { sr: sr as u64, buf: vec![0.0; WINDOW], base: 0, next: 0 }
    }
    fn push(&mut self, x: &[f32], mut cut: impl FnMut(Vec<f32>)) {
        self.buf.extend_from_slice(x);
        loop {
            let start = self.next * self.sr / FPS as u64; // (shifted by the half window in front)
            let i = (start - self.base) as usize * 2;
            if i + WINDOW * 2 > self.buf.len() {
                let i = i.min(self.buf.len());
                self.buf.drain(..i);
                self.base += i as u64 / 2;
                return;
            }
            cut(self.buf[i..i + WINDOW * 2].to_vec());
            self.next += 1;
        }
    }
}

#[cfg(target_os = "macos")]
fn draw(frames: crossbeam_channel::Receiver<Vec<f32>>, sr: u32, stop: &AtomicBool, mut pipe: PipeWriter, on_air: Arc<dyn Fn() -> OnAir + Send + Sync>) {
    let mut viz = crate::viz::Live::new(W, H, FPS, sr);
    let mut now = on_air();
    let mut title = now.song.clone();
    let mut since = 0; // frames another song has been the louder one
    for (n, pcm) in frames.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if n % 8 == 7 {
            now = on_air();
            since = if now.song.is_some() && now.song != title { since + 8 } else { 0 };
            // a quick blend doesn't flash the next title
            if since > 0 && (title.is_none() || since >= 4 * FPS) {
                title = now.song.clone();
                since = 0;
            }
        }
        if pipe.write_all(viz.frame(&pcm, now.balance, title.as_ref())).is_err() {
            break;
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn draw(_: crossbeam_channel::Receiver<Vec<f32>>, _: u32, _: &AtomicBool, _: PipeWriter, _: Arc<dyn Fn() -> OnAir + Send + Sync>) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(server: &str, key: &str) -> Target {
        Target { server: server.into(), key: key.into(), name: String::new() }
    }
    fn url(p: Platform, server: &str, key: &str) -> String {
        Output::new(p, &t(server, key)).map(|o| o.url).unwrap_or_else(|e| format!("! {e}"))
    }

    #[test]
    fn builds_addresses() {
        assert_eq!(url(Platform::YouTube, "", "ab-cd"), "rtmps://a.rtmps.youtube.com:443/live2/ab-cd");
        assert_eq!(url(Platform::Kick, "rtmps://fa7.global-contribute.live-video.net", "sk"), "rtmps://fa7.global-contribute.live-video.net:443/app/sk");
        assert_eq!(url(Platform::Kick, "rtmps://fa7.example.net:443/app/", "sk"), "rtmps://fa7.example.net:443/app/sk");
        assert_eq!(url(Platform::Custom, "rtmp://localhost/live", ""), "rtmp://localhost/live");
        assert_eq!(url(Platform::Icecast, "radio.example.com/live", "p@s:s"), "icecast://source:p%40s%3As@radio.example.com:8000/live");
        assert_eq!(url(Platform::Icecast, "https://r.example.com:8443/a", "x"), "icecast://source:x@r.example.com:8443/a");
        for bad in [url(Platform::Twitch, "", ""), url(Platform::Custom, "/tmp/file", "x"), url(Platform::Custom, "file:///tmp", ""), url(Platform::Icecast, "host", "x"), url(Platform::Twitch, "", "a b")] {
            assert!(bad.starts_with("! "), "{bad}");
        }
    }

    #[test]
    fn errors_never_show_the_key() {
        let o = Output::new(Platform::Twitch, &t("", "live_SECRET")).unwrap();
        let e = o.explain(&format!("[out#0/flv @ 0x1] Something odd with {} happened", o.url));
        assert!(!e.contains("SECRET") && e.contains("odd"), "{e}");
        assert_eq!(o.explain("rtmps://x/live_SECRET: Input/output error"), "The server closed the connection. Check the stream key");
        assert_eq!(o.explain("HTTP error 401 Unauthorized"), "The server refused the stream key");
    }

    #[test]
    fn encodes_base64() {
        assert_eq!([&b"source:hackme"[..], b"ab", b"abc"].map(base64), ["c291cmNlOmhhY2ttZQ==", "YWI=", "YWJj"]);
    }

    #[test]
    fn one_window_per_video_frame() {
        for sr in [44100u32, 48000] {
            let mut c = Cutter::new(sr);
            let mut got = Vec::new();
            let mut n = 0u32;
            while n < sr * 10 {
                let b: Vec<f32> = (0..4096).flat_map(|i| [(n + i) as f32; 2]).collect();
                n += 4096;
                c.push(&b, |w| got.push(w[WINDOW])); // the sample in the middle
            }
            let want = (n as usize - WINDOW / 2) * FPS / sr as usize;
            assert!(got.len().abs_diff(want) <= 1, "{} {want}", got.len());
            // frame k shows the sound at k/30 s
            assert!(got.iter().enumerate().all(|(k, x)| (*x as f64 - (k as f64 * sr as f64 / FPS as f64)).abs() <= 1.0));
            assert!(c.buf.len() < 4 * WINDOW * 2);
        }
    }

    #[cfg(unix)] // asserts the 0o600 file mode, which only exists on unix
    #[test]
    fn keys_are_kept_private_and_tied_to_their_server() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("waddle-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hooks = || Hooks { tap: Box::new(|_| {}), sample_rate: Box::new(|| 48000), on_air: Arc::new(OnAir::default), log: Box::new(|_, _| {}) };
        let s = Stream::new(dir.clone(), hooks());
        s.remember(Platform::Custom, Some(t("rtmp://mine/live", "SECRET"))).unwrap();
        assert_eq!(std::fs::metadata(dir.join("platforms.json")).unwrap().permissions().mode() & 0o777, 0o600);
        let s = Stream::new(dir.clone(), hooks());
        assert!(!serde_json::to_string(&s.status()).unwrap().contains("SECRET"));
        assert_eq!(s.status().saved[&Platform::Custom].0, "rtmp://mine/live");
        s.forget(Platform::Custom).unwrap();
        assert!(s.status().saved.is_empty() && !std::fs::read_to_string(dir.join("platforms.json")).unwrap().contains("SECRET"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn fresh_dir_is_created_and_remember_persists() {
        let dir = std::env::temp_dir().join(format!("waddle-stream-win-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hooks = || Hooks { tap: Box::new(|_| {}), sample_rate: Box::new(|| 48000), on_air: Arc::new(OnAir::default), log: Box::new(|_, _| {}) };
        let s = Stream::new(dir.clone(), hooks());
        assert!(dir.exists(), "Stream::new must create its data dir (fresh-install remember() regression)");
        s.remember(Platform::Custom, Some(t("rtmp://mine/live", "SECRET"))).unwrap();
        let s = Stream::new(dir.clone(), hooks());
        assert!(!serde_json::to_string(&s.status()).unwrap().contains("SECRET"));
        assert_eq!(s.status().saved[&Platform::Custom].0, "rtmp://mine/live");
        s.forget(Platform::Custom).unwrap();
        assert!(s.status().saved.is_empty() && !std::fs::read_to_string(dir.join("platforms.json")).unwrap().contains("SECRET"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn video_platforms_are_refused_off_macos_without_side_effects() {
        let dir = std::env::temp_dir().join(format!("waddle-stream-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hooks = || Hooks { tap: Box::new(|_| {}), sample_rate: Box::new(|| 48000), on_air: Arc::new(OnAir::default), log: Box::new(|_, _| {}) };
        let s = Stream::new(dir.clone(), hooks());
        let before = s.status().phase;
        assert!(s.start(Platform::Twitch, t("", "live_SECRET")).is_err());
        assert_eq!(s.status().phase, before);
        assert!(!dir.join("platforms.json").exists(), "a refused start must not persist anything");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// For real, to $WADDLE_STREAM_TO (platform server key, e.g. "custom rtmp://127.0.0.1/live k"),
    /// with the encoder in $WADDLE_STREAM_DIR, for $WADDLE_STREAM_SECS.
    #[test]
    #[ignore]
    fn streams() {
        let env = |k: &str| std::env::var(k).unwrap();
        let to = env("WADDLE_STREAM_TO");
        let to: Vec<&str> = to.split(' ').collect();
        let tap: Arc<Mutex<Option<Box<RecTap>>>> = Default::default();
        let (t2, t3) = (tap.clone(), tap.clone());
        std::thread::spawn(move || {
            let (t0, mut n) = (Instant::now(), 0u64);
            loop {
                while n < (t0.elapsed().as_secs_f64() * 48000.0) as u64 {
                    let (t, note) = ((n % 24000) as f64 / 48000.0, [55.0, 277.18, 329.63, 440.0][(n / 24000 % 4) as usize]);
                    let x = ((t * note * std::f64::consts::TAU).sin() * 0.6 * (-t * 5.0).exp()) as f32;
                    if let Some(t) = t2.lock().as_mut() {
                        t.push(x, x);
                    }
                    n += 1;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let s = Stream::new(
            PathBuf::from(env("WADDLE_STREAM_DIR")),
            Hooks {
                tap: Box::new(move |t| *t3.lock() = t),
                sample_rate: Box::new(|| 48000),
                on_air: Arc::new(|| OnAir { balance: 0.3, song: Some(("Harbour Lights".into(), "Mara Venn".into())) }),
                log: Box::new(|k, m| println!("[{k}] {m}")),
            },
        );
        if s.status().phase == Phase::None {
            s.setup().unwrap();
            while s.status().phase == Phase::Setup {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        s.start(serde_json::from_value(serde_json::json!(to[0])).unwrap(), Target { server: to[1].into(), key: to[2].into(), name: "Waddle test".into() }).unwrap();
        let t0 = Instant::now();
        let mut last = Phase::None;
        while t0.elapsed().as_secs() < env("WADDLE_STREAM_SECS").parse().unwrap() {
            let st = s.status();
            if st.phase != last {
                println!("{:>5.1} s {:?} {:?}", t0.elapsed().as_secs_f64(), st.phase, st.error);
                last = st.phase;
            }
            if st.phase == Phase::Ready {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        s.stop();
        while s.status().phase != Phase::Ready {
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("{:>5.1} s stopped {:?}", t0.elapsed().as_secs_f64(), s.status().error);
        assert!(tap.lock().is_none());
    }
}

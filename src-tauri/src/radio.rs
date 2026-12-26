//! Going live on Logos radio: the master output as a station in Booth
//! (github.com/xAlisher/booth-basecamp), which people hear in the Receiver module of Logos Basecamp.
//!
//! Optional. Nothing is downloaded until the DJ asks for it: `setup` fetches the headless Logos
//! runtime (logosctl) and the modules Booth needs, pinned by checksum, into `<app data>/radio`.
//! While on air, a daemon runs from there with its own home folder (so it never touches a
//! Basecamp on the same Mac), and the mix goes: engine tap → ffmpeg (AAC) → Booth → Tor.

use std::io::{BufRead, Read, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt as WindowsCommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::recorder::RecTap;

/// Booth and logosctl have a build for this Mac (Apple silicon) or for Windows x86_64 —
/// but the Booth modules (.lgx) upstream only ship darwin/linux variants, so on Windows
/// setup is refused with a clear message until upstream publishes Windows variants.
pub const AVAILABLE: bool = cfg!(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "windows", target_arch = "x86_64")));

pub(crate) struct Asset {
    pub file: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

#[cfg(not(target_os = "windows"))]
const RUNTIME: &str = "logosctl-aarch64-macos";
#[cfg(target_os = "windows")]
const RUNTIME: &str = "logosctl-x86_64-windows";

/// The runtime first, then modules in the order they depend on each other.
#[cfg(not(target_os = "windows"))]
const FIRST: Asset = Asset {
    file: "logosctl.tar.gz",
    url: "https://github.com/logos-co/logos-logoscore-cli/releases/download/0.4.0/logosctl-aarch64-macos.tar.gz",
    size: 145_763_533,
    sha256: "6ef53497a62ef66dc08c0bfb8259f7aecdb59f0f0d2a97674e16335b0e67d6a3",
};
#[cfg(target_os = "windows")]
const FIRST: Asset = Asset {
    file: "logosctl.zip",
    url: "https://github.com/logos-co/logos-logoscore-cli/releases/download/0.4.0/logosctl-x86_64-windows.zip",
    size: 114_185_352,
    sha256: "f653cb356483fd57c65d1e1d7de622d6866587088efeb14d0dbc28c60d29fbe5",
};
const ASSETS: &[Asset] = &[
    FIRST,
    Asset {
        file: "libp2p_module.lgx",
        url: "https://github.com/logos-co/logos-modules-release/releases/download/libp2p_module-v1.1.2/libp2p_module-1.1.2.lgx",
        size: 35_918_824,
        sha256: "26aae89d3449c1e2e8a76e83d08f635610a0bc2d74648a63112894323d6c7e0c",
    },
    Asset {
        file: "rln_lez_module.lgx",
        url: "https://github.com/logos-co/logos-modules-release/releases/download/rln_lez_module-v6.3.1/rln_lez_module-6.3.1.lgx",
        size: 222_239_076,
        sha256: "128d15b67fd976e9946f9ebe74b611a100ec8c8a60294c9cfbfabd4f1feb2bf0",
    },
    Asset {
        file: "membership_allocation_client_module.lgx",
        url: "https://github.com/logos-co/logos-modules-release/releases/download/membership_allocation_client_module-v0.3.4/membership_allocation_client_module-0.3.4.lgx",
        size: 38_191_039,
        sha256: "a8ecdb9de0f84ec7834eda0c99cfb2059be1e8d5547e93d1842e85fdb920cf66",
    },
    Asset {
        file: "rln_module.lgx",
        url: "https://github.com/logos-co/logos-modules-release/releases/download/rln_module-v0.20.2/rln_module-0.20.2.lgx",
        size: 51_612_024,
        sha256: "242f419ea42224c2258facb97bfc013b78fa9d42e6415d0bb17ceb640f336edd",
    },
    Asset {
        file: "delivery_module.lgx",
        url: "https://github.com/logos-co/logos-modules-release/releases/download/delivery_module-v0.4.2/delivery_module-0.4.2.lgx",
        size: 116_279_149,
        sha256: "35864062a013a1ff2beebb18c431adef852fbc9f08480b937ea656bc3e57ec53",
    },
    Asset {
        file: "radio_module.lgx",
        url: "https://github.com/xAlisher/booth-basecamp/releases/download/v0.3.6/radio_module-0.2.3-darwin-arm64.lgx",
        size: 24_691_204,
        sha256: "f9731b914c36847ee66eb9907811233a7168a5021a0e76396fc573020892a9df",
    },
];
/// Bump when ASSETS change: an older setup is then made again (the station's identity is kept).
#[cfg(windows)]
const SETUP_VERSION: &str = "2";
#[cfg(not(windows))]
const SETUP_VERSION: &str = "1";

/// Away from Booth's usual ports, so a Basecamp on this Mac can be on air too; moved further up
/// when something else has them (Booth can't say so: the station would just stay silent).
const TCP_PORTS: &[(&str, u16)] = &[("RADIO_RTMP_PORT", 19350), ("RADIO_WHIP_PORT", 18889), ("RADIO_HLS_PORT", 18888), ("RADIO_API_PORT", 19997)];
const UDP_PORTS: &[(&str, u16)] = &[("RADIO_SRT_PORT", 18890), ("RADIO_WEBRTC_UDP_PORT", 18189)];

/// How far to move the ports so that all of them are free.
fn free_ports() -> u16 {
    (0..20)
        .map(|i| i * 20)
        .find(|o| {
            TCP_PORTS.iter().all(|(_, p)| std::net::TcpListener::bind(("::", p + o)).is_ok()) && UDP_PORTS.iter().all(|(_, p)| std::net::UdpSocket::bind(("::", p + o)).is_ok())
        })
        .unwrap_or(0)
}

/// Booth's advice for listeners over Tor: 160k stutters, 96k is the safest.
const BITRATE: &str = "96k";

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Not set up.
    #[default]
    None,
    /// Downloading / installing.
    Setup,
    /// Set up, off air.
    Ready,
    Starting,
    /// The stream runs, but listeners can't find the station yet (Tor address, or the one-time
    /// network membership that announcing needs).
    Connecting,
    Live,
    Stopping,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    /// Booth doesn't have our sound yet.
    #[default]
    Sound,
    Tor,
    /// The network registers the station (once; minutes, sometimes more than ten).
    Join,
    /// Registered; the first announce is on its way.
    Announce,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Status {
    pub available: bool,
    /// Setup can actually succeed here (not yet on Windows: no upstream Booth modules).
    pub installable: bool,
    pub phase: Phase,
    /// Connecting: what it's waiting for.
    pub step: Step,
    /// Setup: 0..1.
    pub progress: f32,
    /// Download size in bytes.
    pub download: u64,
    pub name: String,
    pub public: bool,
    /// Three words that identify the station (names can be copied, these can't).
    pub fingerprint: Option<String>,
    /// Seconds since going live.
    pub secs: f64,
    /// Why the last attempt ended, or what's wrong right now.
    pub error: Option<String>,
}

/// What the radio needs from the app.
pub struct Hooks {
    /// Give the engine a tap on the master output (None = take it away).
    pub tap: Box<dyn Fn(Option<Box<RecTap>>) + Send + Sync>,
    pub sample_rate: Box<dyn Fn() -> u32 + Send + Sync>,
    /// "Artist – Title" of what the audience hears.
    pub now_playing: Box<dyn Fn() -> Option<String> + Send + Sync>,
    pub log: Box<dyn Fn(&str, String) + Send + Sync>,
}

pub struct Station {
    pub name: String,
    /// None = in the public directory; Some = only for people with the name and this password.
    pub password: Option<String>,
}

pub struct Radio {
    dir: PathBuf,
    hooks: Hooks,
    status: Mutex<Status>,
    started: Mutex<Option<Instant>>,
    /// Stop what's running (a setup, or the broadcast).
    cancel: AtomicBool,
    /// Added to the port numbers.
    ports: AtomicU16,
}

impl Radio {
    pub fn new(dir: PathBuf, hooks: Hooks) -> Arc<Radio> {
        let r = Radio {
            dir,
            hooks,
            status: Mutex::new(Status { available: AVAILABLE, installable: cfg!(not(target_os = "windows")), download: ASSETS.iter().map(|a| a.size).sum(), ..Default::default() }),
            started: Mutex::new(None),
            cancel: AtomicBool::new(false),
            ports: AtomicU16::new(0),
        };
        r.status.lock().phase = r.idle_phase();
        if r.marker().exists() {
            r.stop_daemon_later(); // the app was killed while on air
        }
        Arc::new(r)
    }

    pub fn status(&self) -> Status {
        let mut s = self.status.lock().clone();
        s.secs = self.started.lock().map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        s
    }

    fn installed(&self) -> bool {
        std::fs::read_to_string(self.dir.join("installed")).is_ok_and(|v| v == SETUP_VERSION)
    }
    fn idle_phase(&self) -> Phase {
        if self.installed() { Phase::Ready } else { Phase::None }
    }
    /// Exists while our daemon may be running.
    fn marker(&self) -> PathBuf {
        self.dir.join("running")
    }
    fn ctl(&self) -> PathBuf {
        let exe = if cfg!(target_os = "windows") { "logosctl.exe" } else { "logosctl" };
        self.dir.join(RUNTIME).join("bin").join(exe)
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Run `work` in the background if nothing else is running.
    fn begin(self: &Arc<Self>, from: &[Phase], phase: Phase, work: impl FnOnce(&Radio) -> Result<()> + Send + 'static) -> Result<()> {
        if !AVAILABLE {
            bail!("Logos radio needs an Apple-silicon Mac or Windows");
        }
        {
            let mut s = self.status.lock();
            if !from.contains(&s.phase) {
                bail!("The radio is busy");
            }
            s.phase = phase;
            s.progress = 0.0;
            s.error = None;
            s.fingerprint = None;
            s.step = Step::Sound;
        }
        self.cancel.store(false, Ordering::Relaxed);
        let me = self.clone();
        std::thread::Builder::new().name("radio".into()).spawn(move || {
            let res = work(&me);
            *me.started.lock() = None;
            let failed = res.err().filter(|_| !me.cancelled()).map(|e| format!("{e:#}"));
            if let Some(e) = &failed {
                (me.hooks.log)("error", format!("Logos radio: {e}"));
            }
            let mut s = me.status.lock();
            s.phase = me.idle_phase();
            s.error = failed;
        })?;
        Ok(())
    }

    // ------------------------------------------------------------ setup

    pub fn setup(self: &Arc<Self>) -> Result<()> {
        self.begin(&[Phase::None], Phase::Setup, |r| r.install())
    }

    /// Delete the download. The station's identity goes too.
    pub fn remove(self: &Arc<Self>) -> Result<()> {
        self.begin(&[Phase::None, Phase::Ready], Phase::Stopping, |r| {
            r.wait_for_cleanup();
            std::fs::remove_dir_all(&r.dir).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
            Ok(())
        })
    }

    fn install(&self) -> Result<()> {
        if cfg!(target_os = "windows") {
            bail!("Logos radio on Windows is blocked upstream: the Booth modules ship only for macOS/Linux — no station can go live yet");
        }
        let dl = self.dir.join("download");
        std::fs::create_dir_all(&dl)?;
        std::fs::create_dir_all(self.dir.join("home"))?;
        self.wait_for_cleanup();
        // a setup that stopped halfway, or an older version
        let _ = std::fs::remove_dir_all(self.dir.join(RUNTIME));
        let _ = std::fs::remove_dir_all(self.dir.join("session"));

        // downloading is the first 80 %
        let total: u64 = ASSETS.iter().map(|a| a.size).sum();
        let mut before = 0;
        for a in ASSETS {
            download(a, &dl, &|| self.cancelled(), &|n| self.status.lock().progress = 0.8 * (before + n) as f32 / total as f32)?;
            before += a.size;
        }
        #[cfg(not(target_os = "windows"))]
        let out = Command::new("/usr/bin/tar").arg("-xzf").arg(dl.join(ASSETS[0].file)).arg("-C").arg(&self.dir).output()?;
        #[cfg(target_os = "windows")]
        let out = {
            // System32 bsdtar reads the zip; a PATH tar (e.g. Git for Windows) may not.
            let tar = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32").join("tar.exe")).filter(|p| p.exists());
            match tar {
                Some(t) => Command::new(t),
                None => Command::new("tar"),
            }
            .arg("-xf")
            .arg(dl.join(ASSETS[0].file))
            .arg("-C")
            .arg(&self.dir)
            .output()?
        };
        if !out.status.success() {
            bail!("couldn't unpack the download: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let res = (|| {
            self.start_daemon()?;
            // plain downloads for anything it looks up itself
            self.run(&["catalog", "source", "http"], 60)?;
            for (i, a) in ASSETS[1..].iter().enumerate() {
                if self.cancelled() {
                    bail!("cancelled");
                }
                self.status.lock().progress = 0.84 + 0.16 * i as f32 / (ASSETS.len() - 1) as f32;
                let f = dl.join(a.file);
                self.run(&["install", &f.to_string_lossy(), "-y"], 300).with_context(|| format!("couldn't install {}", a.file))?;
            }
            Ok(())
        })();
        self.stop_daemon();
        res?;
        std::fs::write(self.dir.join("installed"), SETUP_VERSION)?;
        let _ = std::fs::remove_dir_all(&dl);
        (self.hooks.log)("system", "Logos radio is set up".into());
        Ok(())
    }

    // ------------------------------------------------------------ the Logos daemon

    fn command(&self) -> Command {
        let mut c = Command::new(self.ctl());
        let home = self.dir.join("home");
        c.env("LOGOSCTL_CONFIG_DIR", self.dir.join("session")).env("HOME", &home).env("CFFIXED_USER_HOME", &home);
        let off = self.ports.load(Ordering::Relaxed);
        c.envs(TCP_PORTS.iter().chain(UDP_PORTS).map(|(k, p)| (k, (p + off).to_string()))).current_dir(&self.dir).stdin(Stdio::null());
        c
    }

    /// Run logosctl and read its JSON answer. Output goes through a file: the daemon it may leave
    /// behind would keep a pipe open.
    fn run(&self, args: &[&str], timeout: u64) -> Result<Value> {
        let what = args.iter().take(3).copied().collect::<Vec<_>>().join(" "); // never the arguments: they hold secrets
        let out = self.dir.join(format!("out-{:?}", std::thread::current().id()));
        let mut child = self.command().args(args).stdout(std::fs::File::create(&out)?).stderr(Stdio::null()).spawn().context("couldn't start logosctl")?;
        let t0 = Instant::now();
        let st = loop {
            if let Some(s) = child.try_wait()? {
                break Some(s);
            }
            if t0.elapsed() > Duration::from_secs(timeout) {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(40));
        };
        let text = std::fs::read_to_string(&out).unwrap_or_default();
        let _ = std::fs::remove_file(&out);
        let st = st.ok_or_else(|| anyhow!("{what}: no answer after {timeout} s"))?;
        let v = serde_json::from_str::<Value>(text.trim()).unwrap_or(Value::Null);
        if !st.success() || v["status"] == "error" {
            let why = v["message"].as_str().or(v["error"].as_str()).unwrap_or("failed");
            bail!("{what}: {why}");
        }
        Ok(v)
    }

    /// Call a module's method; its own JSON answer.
    fn call(&self, module: &str, method: &str, arg: Option<String>, timeout: u64) -> Result<Value> {
        let arg = arg.map(|a| format!("str:{a}"));
        let mut args = vec!["call", module, method];
        args.extend(arg.as_deref());
        let v = answer(&self.run(&args, timeout)?);
        if v["ok"] == false {
            bail!("{}", v["error"].as_str().unwrap_or("failed"));
        }
        Ok(v)
    }

    fn start_daemon(&self) -> Result<()> {
        std::fs::write(self.marker(), "")?;
        let _ = self.run(&["daemon", "stop"], 20); // normally "not running"
        self.ports.store(free_ports(), Ordering::Relaxed);
        self.run(&["daemon", "start", "--detach"], 120).context("couldn't start Logos")?;
        Ok(())
    }

    fn stop_daemon(&self) {
        let _ = self.run(&["daemon", "stop"], 30);
        let _ = std::fs::remove_file(self.marker());
    }

    /// Stop the daemon without waiting for it (the app is quitting, or was killed while on air).
    fn stop_daemon_later(&self) {
        if !self.ctl().exists() {
            let _ = std::fs::remove_file(self.marker());
            return;
        }
        #[cfg(windows)]
        {
            // Detached helper script, not an in-process thread: ours dies with the app on
            // quit, the script runs to completion after we are gone.
            let script = self.dir.join("stop-daemon.cmd");
            let body = format!("@echo off\r\n\"{}\" call radio_module stopStream\r\n\"{}\" daemon stop\r\ndel /q \"{}\"\r\n", self.ctl().display(), self.ctl().display(), self.marker().display());
            if std::fs::write(&script, body).is_ok() {
                let mut c = Command::new("cmd.exe");
                c.args(["/c", &script.to_string_lossy()])
                    .envs(self.command().get_envs().filter_map(|(k, v)| Some((k, v?))))
                    .current_dir(&self.dir);
                c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                c.creation_flags(0x0000_0200 | 0x0800_0000); // CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
                let _ = c.spawn();
            }
        }
        #[cfg(not(windows))]
        {
            let env = self.command();
            let mut c = Command::new("/bin/sh");
            c.args(["-c", "\"$0\" call radio_module stopStream; \"$0\" daemon stop; rm -f \"$1\""]).arg(self.ctl()).arg(self.marker());
            c.envs(env.get_envs().filter_map(|(k, v)| Some((k, v?)))).current_dir(&self.dir);
            c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            c.process_group(0);
            if let Ok(mut child) = c.spawn() {
                std::thread::spawn(move || child.wait());
            }
        }
    }

    /// That must be over before a new daemon starts, or it would stop the new one.
    fn wait_for_cleanup(&self) {
        let t0 = Instant::now();
        while self.marker().exists() && t0.elapsed() < Duration::from_secs(45) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    // ------------------------------------------------------------ on air

    pub fn start(self: &Arc<Self>, station: Station) -> Result<()> {
        let name = station.name.trim().to_string();
        if name.is_empty() {
            bail!("Give the station a name");
        }
        if station.password.as_ref().is_some_and(|p| p.trim().is_empty()) {
            bail!("A private station needs a password");
        }
        let public = station.password.is_none();
        self.begin(&[Phase::Ready], Phase::Starting, move |r| {
            {
                let mut s = r.status.lock();
                s.name = name.clone();
                s.public = public;
            }
            r.wait_for_cleanup();
            let res = r.start_daemon().and_then(|_| r.on_air(&name, station.password.as_deref()));
            r.status.lock().phase = Phase::Stopping;
            (r.hooks.tap)(None);
            let _ = r.call("radio_module", "stopStream", None, 15);
            r.stop_daemon();
            res
        })
    }

    /// Go off air, or cancel a setup.
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let mut s = self.status.lock();
        if matches!(s.phase, Phase::Starting | Phase::Connecting | Phase::Live) {
            s.phase = Phase::Stopping;
        }
    }

    /// The app is quitting.
    pub fn quit(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if self.marker().exists() {
            self.stop_daemon_later();
        }
    }

    fn set_phase(&self, p: Phase) {
        let mut s = self.status.lock();
        if s.phase != Phase::Stopping {
            s.phase = p;
        }
    }

    /// Start the station and look after it until it's stopped.
    fn on_air(&self, name: &str, password: Option<&str>) -> Result<()> {
        self.run(&["module", "load", "radio_module"], 120).context("couldn't load Booth")?;
        // Booth resumes a stream that was cut off by a crash; start clean
        let _ = self.call("radio_module", "stopStream", None, 15);
        if self.cancelled() {
            return Ok(());
        }
        let mut cfg = json!({
            "name": name,
            "visibility": if password.is_some() { "private" } else { "public" },
            "privacy": "onion",
            "keySource": "autogen",
        });
        if let Some(p) = password {
            cfg["pass"] = json!(p);
        }
        let card = self.call("radio_module", "startStream", Some(cfg.to_string()), 60).context("Booth couldn't start the station")?;
        let url = match (card["rtmpUrl"].as_str(), card["streamKey"].as_str()) {
            (Some(u), Some(k)) => format!("{u}/{k}"),
            _ => bail!("Booth didn't say where to send the stream"),
        };
        self.status.lock().fingerprint = card["fingerprint"].as_str().filter(|f| !f.is_empty()).map(Into::into);
        self.set_phase(Phase::Connecting);

        let mut enc: Option<Encoder> = None;
        let mut announced: Option<Announced> = None;
        let mut fails = 0;
        let mut silent_since = Instant::now();
        let mut member = false;
        let mut heard: Option<String> = None; // seen on the last round
        let mut told: Option<String> = None;
        while !self.cancelled() {
            let sr = (self.hooks.sample_rate)().max(8000);
            if !enc.as_mut().is_some_and(|e| e.sr == sr && e.alive()) {
                drop(enc.take());
                let (e, tap) = Encoder::start(&self.ffmpeg(), &url, sr)?;
                (self.hooks.tap)(Some(Box::new(tap)));
                enc = Some(e);
            }
            // a song has to last two rounds: no flicker in the middle of a mix
            let now = (self.hooks.now_playing)();
            if now.is_some() && now == heard && now != told && self.call("radio_module", "setNowPlaying", now.clone(), 10).is_ok() {
                told = now.clone();
            }
            heard = now;

            if !announced.as_mut().is_some_and(|a| a.alive()) {
                announced = Some(Announced::watch(self.command())?);
            }
            let listed = announced.as_ref().is_some_and(|a| a.lately());
            match self.call("radio_module", "getStreamStatus", None, 10) {
                Ok(s) if s["state"] == "idle" => bail!("Booth stopped the stream"),
                Ok(s) => {
                    fails = 0;
                    let sound = s["state"] == "live";
                    if sound {
                        silent_since = Instant::now();
                    } else if silent_since.elapsed() > Duration::from_secs(45) {
                        bail!("Booth isn't getting the sound");
                    }
                    let up = sound && s["onionReady"] == true;
                    if up && !listed && !member {
                        member = self.is_member();
                    }
                    self.status.lock().step = if !sound { Step::Sound } else if !up { Step::Tor } else if !member { Step::Join } else { Step::Announce };
                    if up && listed {
                        let mut t = self.started.lock();
                        if t.is_none() {
                            *t = Some(Instant::now());
                            (self.hooks.log)("system", format!("On air: {name}"));
                        }
                        drop(t);
                        self.set_phase(Phase::Live);
                    } else {
                        self.set_phase(Phase::Connecting);
                    }
                    self.status.lock().error = s["onionError"].as_str().filter(|e| !e.is_empty()).map(|_| "Tor can't be reached".into());
                }
                Err(e) => {
                    fails += 1;
                    if fails >= 5 {
                        return Err(e.context("Booth stopped answering"));
                    }
                }
            }
            for _ in 0..20 {
                if !self.cancelled() {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        Ok(())
    }

    /// The network has registered us (needed to announce the station).
    fn is_member(&self) -> bool {
        let reg = self.call("delivery_module", "rlnState", None, 10).ok().and_then(|v| Some(v.pointer("/value/registryId")?.as_str()?.to_string()));
        let Some(reg) = reg else { return false };
        self.call("rln_module", "get_memberships", Some(reg), 10)
            .is_ok_and(|v| v["memberships"].as_array().is_some_and(|m| m.iter().any(|m| m["state"] == "active")))
    }

    fn ffmpeg(&self) -> PathBuf {
        let exe = if cfg!(target_os = "windows") { "ffmpeg.exe" } else { "ffmpeg" };
        self.dir.join("session/modules/radio_module/bin").join(exe)
    }
}

/// Fetch one file (carrying on where a cancelled download stopped) and check it.
pub(crate) fn download(a: &Asset, dl: &Path, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(u64)) -> Result<()> {
    let path = dl.join(a.file);
    if path.exists() {
        progress(a.size);
        return Ok(()); // checked before it got this name
    }
    let part = dl.join(format!("{}.part", a.file));
    let mut have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have >= a.size {
        let _ = std::fs::remove_file(&part);
        have = 0;
    }
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(20)).timeout_read(Duration::from_secs(30)).build();
    let mut req = agent.get(a.url);
    if have > 0 {
        req = req.set("Range", &format!("bytes={have}-"));
    }
    let resp = req.call().map_err(|e| anyhow!("couldn't download {}: {e}", a.file))?;
    let mut sum = Sha256::new();
    let mut f = if have > 0 && resp.status() == 206 {
        let mut old = std::fs::File::open(&part)?;
        let mut buf = vec![0u8; 1 << 17];
        loop {
            match old.read(&mut buf)? {
                0 => break,
                n => sum.update(&buf[..n]),
            }
        }
        std::fs::OpenOptions::new().append(true).open(&part)?
    } else {
        have = 0;
        std::fs::File::create(&part)?
    };
    let mut body = resp.into_reader().take(a.size + 1);
    let mut buf = vec![0u8; 1 << 17];
    loop {
        if cancelled() {
            bail!("cancelled");
        }
        let n = body.read(&mut buf).with_context(|| format!("the download of {} was interrupted", a.file))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n])?;
        sum.update(&buf[..n]);
        have += n as u64;
        progress(have.min(a.size));
    }
    if have < a.size {
        bail!("the download of {} was interrupted", a.file); // kept: the next try carries on
    }
    if hex(&sum.finalize()) != a.sha256 {
        let _ = std::fs::remove_file(&part);
        bail!("{} isn't the file we expected (wrong checksum)", a.file);
    }
    std::fs::rename(&part, &path)?;
    Ok(())
}

/// The module's own answer inside logosctl's: usually JSON in a string.
fn answer(v: &Value) -> Value {
    match &v["result"] {
        Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| v["result"].clone()),
        r => r.clone(),
    }
}

/// Booth announces the station every 15 s and receivers forget it after 45 s of silence. Whether an
/// announce got out only shows in the delivery module's events: calls report success long before
/// the network has granted the membership that sending needs (minutes, the first time).
const FORGOTTEN: Duration = Duration::from_secs(45);

struct Announced {
    child: Child,
    last: Arc<Mutex<Option<Instant>>>,
}

impl Announced {
    fn watch(mut logosctl: Command) -> Result<Announced> {
        let mut child = logosctl.args(["watch", "delivery_module"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let out = child.stdout.take().unwrap();
        let last = Arc::new(Mutex::new(None));
        let l = last.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                if announce_confirmed(&line) {
                    *l.lock() = Some(Instant::now());
                }
            }
        });
        Ok(Announced { child, last })
    }
    fn lately(&self) -> bool {
        self.last.lock().is_some_and(|t| t.elapsed() < FORGOTTEN)
    }
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Announced {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A node on the network confirmed it has our message (Booth sends nothing but announces).
fn announce_confirmed(event: &str) -> bool {
    serde_json::from_str::<Value>(event).is_ok_and(|v| v["event"] == "messageSent")
}

/// ffmpeg, fed by the engine's tap.
struct Encoder {
    sr: u32,
    child: Child,
}

impl Encoder {
    fn start(ffmpeg: &Path, url: &str, sr: u32) -> Result<(Encoder, RecTap)> {
        let mut child = Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "quiet", "-f", "s16le", "-ar", &sr.to_string(), "-ac", "2", "-i", "pipe:0"])
            .args(["-c:a", "aac", "-b:a", BITRATE, "-f", "flv", url])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("couldn't start the encoder")?;
        let mut pipe = child.stdin.take().unwrap();
        let (tap, full, free) = crate::recorder::pool();
        std::thread::Builder::new().name("radio-encoder".into()).spawn(move || {
            const GAP: Duration = Duration::from_millis(500);
            let silence = vec![0u8; sr as usize / 2 * 4];
            let mut bytes = Vec::new();
            loop {
                let ok = match full.recv_timeout(GAP) {
                    Ok(mut b) => {
                        to_s16(&b, &mut bytes);
                        b.clear();
                        let _ = free.try_send(b);
                        pipe.write_all(&bytes)
                    }
                    // no audio device for a moment: keep the station up
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => pipe.write_all(&silence),
                    Err(_) => break,
                };
                if ok.is_err() {
                    break; // ffmpeg ended; the radio thread starts a new one
                }
            }
        })?;
        Ok((Encoder { sr, child }, tap))
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn to_s16(x: &[f32], out: &mut Vec<u8>) {
    out.clear();
    for v in x {
        out.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hooks(tap: Box<dyn Fn(Option<Box<RecTap>>) + Send + Sync>) -> Hooks {
        Hooks {
            tap,
            sample_rate: Box::new(|| 48000),
            now_playing: Box::new(|| Some("Waddle – Test tone".into())),
            log: Box::new(|k, m| println!("[{k}] {m}")),
        }
    }

    #[test]
    fn reads_module_answers() {
        let v = json!({"status": "ok", "result": "{\"ok\":true,\"state\":\"live\"}"});
        assert_eq!(answer(&v)["state"], "live");
        assert_eq!(answer(&json!({"result": {"value": {"state": "Ready"}}})).pointer("/value/state").unwrap(), "Ready");
        assert_eq!(answer(&json!({"result": "plain"})), "plain");
    }

    #[test]
    fn only_confirmed_announces_count() {
        assert!(announce_confirmed(r#"{"data":{"arg0":"0x74"},"event":"messageSent","module":"delivery_module"}"#));
        for e in ["messagePropagated", "messageError", "messageReceived"] {
            assert!(!announce_confirmed(&format!(r#"{{"event":"{e}","module":"delivery_module"}}"#)));
        }
        assert!(!announce_confirmed("not json"));
    }

    #[test]
    fn avoids_taken_ports() {
        let o = free_ports();
        let held = std::net::TcpListener::bind(("::", TCP_PORTS[0].1 + o)).unwrap();
        assert!(free_ports() > o);
        drop(held);
    }

    #[test]
    fn converts_samples() {
        let mut b = Vec::new();
        to_s16(&[0.0, 1.0, -2.0], &mut b);
        assert_eq!(b, [0, 0, 0xff, 0x7f, 0x01, 0x80]);
    }

    #[test]
    fn starts_only_when_set_up_and_complete() {
        let dir = std::env::temp_dir().join(format!("waddle-radio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = |n: &str, p: Option<&str>| Station { name: n.into(), password: p.map(Into::into) };
        let r = Radio::new(dir.clone(), hooks(Box::new(|_| {})));
        assert_eq!(r.status().phase, Phase::None);
        assert!(r.start(st("A", None)).is_err()); // nothing downloaded behind the DJ's back
        assert!(!dir.exists());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("installed"), SETUP_VERSION).unwrap();
        let r = Radio::new(dir.clone(), hooks(Box::new(|_| {})));
        assert_eq!(r.status().phase, Phase::Ready);
        assert!(r.start(st("  ", None)).is_err());
        assert!(r.start(st("A", Some(" "))).is_err());
        assert_eq!(r.status().phase, Phase::Ready);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The whole thing for real: sets up in $WADDLE_RADIO_DIR (~640 MB), then puts a private
    /// station on air with a test sound until it's live, and stops.
    /// WADDLE_RADIO_DIR=/some/dir cargo test --lib radio::tests::goes_live -- --ignored --nocapture
    /// To listen in a Receiver: WADDLE_RADIO_PASSWORD=… and WADDLE_RADIO_HOLD=seconds.
    #[test]
    #[ignore]
    fn goes_live() {
        let dir = PathBuf::from(std::env::var("WADDLE_RADIO_DIR").unwrap());
        let tap: Arc<Mutex<Option<Box<RecTap>>>> = Default::default();
        let t2 = tap.clone();
        std::thread::spawn(move || {
            let (t0, mut n) = (Instant::now(), 0u64);
            loop {
                while n < (t0.elapsed().as_secs_f64() * 48000.0) as u64 {
                    // a slow arpeggio
                    let (t, note) = ((n % 24000) as f64 / 48000.0, [220.0, 277.18, 329.63, 440.0][(n / 24000 % 4) as usize]);
                    let x = ((t * note * std::f64::consts::TAU).sin() * 0.25 * (t * 200.0).min(1.0) * (-t * 5.0).exp()) as f32;
                    if let Some(t) = t2.lock().as_mut() {
                        t.push(x, x);
                    }
                    n += 1;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let t3 = tap.clone();
        let r = Radio::new(dir.clone(), hooks(Box::new(move |t| *t3.lock() = t)));
        let wait = |until: &[Phase], secs: u64| {
            let t0 = Instant::now();
            let mut last = Phase::None;
            loop {
                let s = r.status();
                if s.phase != last {
                    println!("{:>6.1} s  {:?} {:?}", t0.elapsed().as_secs_f64(), s.phase, s.error);
                    last = s.phase;
                }
                if until.contains(&s.phase) {
                    return s;
                }
                assert!(t0.elapsed().as_secs() < secs, "timed out in {:?}: {s:?}", s.phase);
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        if r.status().phase == Phase::None {
            r.setup().unwrap();
            let s = wait(&[Phase::Ready, Phase::None], 1500);
            assert_eq!(s.phase, Phase::Ready, "{s:?}");
        }
        let pass = std::env::var("WADDLE_RADIO_PASSWORD").unwrap_or_else(|_| hex(&Sha256::digest(format!("{:?}{}", std::time::SystemTime::now(), std::process::id()))));
        r.start(Station { name: "Waddle test".into(), password: Some(pass) }).unwrap();
        let s = wait(&[Phase::Live, Phase::Ready], 900);
        assert_eq!(s.phase, Phase::Live, "{s:?}");
        assert_eq!(s.fingerprint.as_ref().map(|f| f.split(' ').count()), Some(3));
        let hold = std::env::var("WADDLE_RADIO_HOLD").ok().and_then(|s| s.parse().ok()).unwrap_or(5);
        std::thread::sleep(Duration::from_secs(hold));
        assert_eq!(r.status().phase, Phase::Live);
        r.stop();
        let s = wait(&[Phase::Ready], 60);
        assert!(s.error.is_none() && tap.lock().is_none() && !dir.join("running").exists());
    }
}

//! Visualizer videos of a recorded mix (see viz.m): while recording, sample which deck is on
//! air; afterwards render the WAV to an MP4 whose visuals follow the music and the tracks.
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{anyhow, Result};

use crate::engine::EngineHandle;

/// How often the on-air timeline is sampled.
pub const DT: f64 = 0.25;

/// One timeline sample: 0 = deck 1 on air … 1 = deck 2, and the louder deck's track.
#[derive(Clone, Copy)]
pub struct Sample {
    pub balance: f32,
    pub track: Option<i64>,
}

/// Samples the decks while a video recording runs.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Vec<Sample>>,
}

impl Capture {
    pub fn start(engine: EngineHandle) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut bal = 0.0f32;
            let t0 = std::time::Instant::now();
            while !s.load(Ordering::Relaxed) {
                let st = engine.status();
                let w: Vec<f32> = st.decks.iter().map(|d| if d.playing && d.track_id.is_some() { d.level } else { 0.0 }).collect();
                if w[0] + w[1] > 0.01 {
                    bal = w[1] / (w[0] + w[1]);
                }
                let louder = if w[1] > w[0] { 1 } else { 0 };
                let track = if w[louder] > 0.01 { st.decks[louder].track_id } else { None };
                out.push(Sample { balance: bal, track });
                // stay on the grid even if a status read was slow
                let next = Duration::from_secs_f64(out.len() as f64 * DT);
                std::thread::sleep(next.saturating_sub(t0.elapsed()));
            }
            out
        });
        Capture { stop, thread }
    }

    pub fn finish(self) -> Vec<Sample> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap_or_default()
    }
}

/// When each track took over: a deck has to be the louder one for a few seconds (so a
/// quick blend doesn't flash the next title), then the title appears as it took over.
pub fn cues(samples: &[Sample]) -> Vec<(f64, i64)> {
    const HOLD: usize = (4.0 / DT) as usize;
    let mut out: Vec<(f64, i64)> = Vec::new();
    let mut run: Option<(i64, usize)> = None; // candidate, since sample
    for (i, s) in samples.iter().enumerate() {
        let cur = out.last().map(|c| c.1);
        match s.track {
            Some(id) if Some(id) != cur => match run {
                Some((c, since)) if c == id => {
                    if i - since + 1 >= HOLD || out.is_empty() {
                        out.push(((since as f64 * DT).max(0.3), id));
                        run = None;
                    }
                }
                _ => run = Some((id, i)),
            },
            _ => run = None,
        }
    }
    out
}

/// A render in progress (for the UI's progress and cancelling).
#[derive(Default)]
pub struct Job {
    progress: AtomicU64,
    cancel: AtomicI32,
}

impl Job {
    pub fn progress(&self) -> f64 {
        f64::from_bits(self.progress.load(Ordering::Relaxed))
    }
    pub fn cancel(&self) {
        self.cancel.store(1, Ordering::Relaxed);
    }
}

// ---- Pure-Rust visualizer (non-macOS): a port of viz.m's analyzer + painter. macOS keeps
// the FFI path below untouched. Text (titles/brand) goes through ffmpeg drawtext in render();
// the accent bar and progress strip are drawn here, on the clean copy (kept out of the trails).

#[cfg(not(target_os = "macos"))]
const FFT_N: usize = 2048;
#[cfg(not(target_os = "macos"))]
const BANDS: usize = 64;
#[cfg(not(target_os = "macos"))]
const SCOPE_PTS: usize = 900;
#[cfg(not(target_os = "macos"))]
const DECK_A: (f32, f32, f32) = (0.22, 0.74, 0.97);
#[cfg(not(target_os = "macos"))]
const DECK_B: (f32, f32, f32) = (0.96, 0.45, 0.71);
#[cfg(not(target_os = "macos"))]
const ACCENT: (f32, f32, f32) = (0.55, 0.49, 1.0);

#[cfg(not(target_os = "macos"))]
fn mixc(a: (f32, f32, f32), b: (f32, f32, f32), t: f32) -> (f32, f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

/// Mono window of FFT_N samples centred on `at` (0 outside the buffer).
#[cfg(not(target_os = "macos"))]
fn mono_window(samples: &[f32], at: usize) -> Vec<f32> {
    let frames = samples.len() / 2;
    (0..FFT_N)
        .map(|i| {
            let k = at as i64 - FFT_N as i64 / 2 + i as i64;
            if k >= 0 && (k as usize) < frames {
                0.5 * (samples[2 * k as usize] + samples[2 * k as usize + 1])
            } else {
                0.0
            }
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
struct Analyzer {
    planner: rustfft::FftPlanner<f32>,
    window: Vec<f32>,
    lo: [usize; BANDS],
    hi: [usize; BANDS],
    tilt: [f32; BANDS],
    bands: [f32; BANDS],
    peaks: [f32; BANDS],
    bass_slow: f32,
    pulse: f32,
}

#[cfg(not(target_os = "macos"))]
impl Analyzer {
    fn new(sr: u32) -> Analyzer {
        let mut an = Analyzer {
            planner: rustfft::FftPlanner::new(),
            // Hann, gain-normalised (vDSP_HANN_NORM): a full-scale sine peaks at N/2.
            window: (0..FFT_N).map(|i| 1.0 - (2.0 * std::f32::consts::PI * i as f32 / FFT_N as f32).cos()).collect(),
            lo: [1; BANDS],
            hi: [2; BANDS],
            tilt: [0.0; BANDS],
            bands: [0.0; BANDS],
            peaks: [0.0; BANDS],
            bass_slow: 0.0,
            pulse: 0.0,
        };
        let f0 = 35.0f64;
        let f1 = ((sr as f64) * 0.45).min(16000.0);
        for i in 0..BANDS {
            let fa = f0 * (f1 / f0).powf(i as f64 / BANDS as f64);
            let fb = f0 * (f1 / f0).powf((i + 1) as f64 / BANDS as f64);
            let ka = ((fa * FFT_N as f64 / sr as f64).floor() as i64).max(1) as usize;
            let mut kb = ((fb * FFT_N as f64 / sr as f64).ceil() as i64).max(ka as i64 + 1) as usize;
            if kb > FFT_N / 2 {
                kb = FFT_N / 2;
            }
            an.lo[i] = ka;
            an.hi[i] = kb.max(ka + 1).min(FFT_N / 2);
            an.tilt[i] = (3.0 * ((fa * fb).sqrt() / 1000.0).log2()) as f32;
        }
        an
    }

    fn analyze(&mut self, mono: &[f32]) {
        use rustfft::num_complex::Complex;
        let fft = self.planner.plan_fft_forward(FFT_N);
        let mut buf: Vec<Complex<f32>> = (0..FFT_N)
            .map(|i| Complex::new(mono.get(i).copied().unwrap_or(0.0) * self.window[i], 0.0))
            .collect();
        fft.process(&mut buf);
        let reference = (FFT_N as f32) * (FFT_N as f32) / 4.0; // full-scale sine, squared magnitude
        let mut bass = 0.0f32;
        let mut nb = 0usize;
        for i in 0..BANDS {
            let m = buf[self.lo[i]..self.hi[i]].iter().map(|c| c.norm_sqr()).fold(0.0f32, f32::max);
            let db = 10.0 * (m / reference + 1e-12).log10() + self.tilt[i];
            let v = ((db + 50.0) / 46.0).clamp(0.0, 1.0);
            self.bands[i] = v.max(self.bands[i] * 0.84);
            self.peaks[i] = self.bands[i].max(self.peaks[i] - 0.011);
            if i < 9 {
                bass += v;
                nb += 1;
            }
        }
        let bass = bass / nb.max(1) as f32;
        self.bass_slow = self.bass_slow * 0.97 + bass * 0.03;
        let kick = ((bass - self.bass_slow) * 4.0).clamp(0.0, 1.0);
        self.pulse = kick.max(self.pulse * 0.86);
    }
}

#[cfg(not(target_os = "macos"))]
fn blend_px(buf: &mut [u8], w: usize, h: usize, x: f32, y: f32, col: (f32, f32, f32), alpha: f32) {
    let (ix, iy) = (x.round() as i64, y.round() as i64);
    if ix < 0 || iy < 0 || ix >= w as i64 || iy >= h as i64 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let i = ((iy as usize) * w + ix as usize) * 4;
    buf[i] = ((col.2 * a + buf[i] as f32 / 255.0 * (1.0 - a)) * 255.0) as u8;
    buf[i + 1] = ((col.1 * a + buf[i + 1] as f32 / 255.0 * (1.0 - a)) * 255.0) as u8;
    buf[i + 2] = ((col.0 * a + buf[i + 2] as f32 / 255.0 * (1.0 - a)) * 255.0) as u8;
}

#[cfg(not(target_os = "macos"))]
fn stamp_circle(buf: &mut [u8], w: usize, h: usize, cx: f32, cy: f32, r: f32, col: (f32, f32, f32), alpha: f32) {
    let (x0, x1) = (((cx - r).floor() as i64).max(0), ((cx + r).ceil() as i64).min(w as i64 - 1));
    let (y0, y1) = (((cy - r).floor() as i64).max(0), ((cy + r).ceil() as i64).min(h as i64 - 1));
    for y in y0..=y1 {
        for x in x0..=x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            if dx * dx + dy * dy <= r * r {
                blend_px(buf, w, h, x as f32, y as f32, col, alpha);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn stamp_line(buf: &mut [u8], w: usize, h: usize, p0: (f32, f32), p1: (f32, f32), width: f32, col: (f32, f32, f32), alpha: f32) {
    let dist = ((p1.0 - p0.0).powi(2) + (p1.1 - p0.1).powi(2)).sqrt();
    let steps = (dist / (width * 0.5).max(1.0)).ceil() as usize;
    for s in 0..=steps {
        let t = if steps == 0 { 0.0 } else { s as f32 / steps as f32 };
        stamp_circle(buf, w, h, p0.0 + (p1.0 - p0.0) * t, p0.1 + (p1.1 - p0.1) * t, width / 2.0, col, alpha);
    }
}

#[cfg(not(target_os = "macos"))]
fn fill_rect(buf: &mut [u8], w: usize, h: usize, x: f32, y: f32, rw: f32, rh: f32, col: (f32, f32, f32), alpha: f32) {
    let (x0, x1) = ((x.floor() as i64).max(0), ((x + rw).ceil() as i64).min(w as i64));
    let (y0, y1) = ((y.floor() as i64).max(0), ((y + rh).ceil() as i64).min(h as i64));
    for yy in y0..y1 {
        for xx in x0..x1 {
            blend_px(buf, w, h, xx as f32, yy as f32, col, alpha);
        }
    }
}

#[cfg(not(target_os = "macos"))]
struct Painter {
    w: usize,
    h: usize,
    canvas: Vec<u8>,
    tmp: Vec<u8>,
    out: Vec<u8>,
}

#[cfg(not(target_os = "macos"))]
impl Painter {
    fn new(w: usize, h: usize) -> Painter {
        let mut canvas = vec![0u8; w * h * 4];
        for px in canvas.chunks_exact_mut(4) {
            px.copy_from_slice(&[11, 9, 9, 255]);
        }
        Painter { w, h, tmp: vec![0u8; w * h * 4], out: vec![0u8; w * h * 4], canvas }
    }

    /// One frame into the feedback canvas: trails, oscilloscope, inner disc, spectrum ring.
    /// `scope(k)` is the mono sample at frame k (0 outside). Coordinates are top-down.
    fn paint(&mut self, a: &Analyzer, scope: &dyn Fn(usize) -> f32, at: usize, bal: f32, t: f64) {
        let (w, h) = (self.w, self.h);
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        let col = mixc(DECK_A, DECK_B, bal);
        let col2 = mixc(col, ACCENT, 0.45);

        // trails: previous frame zoomed out from the centre and faded toward the background
        self.tmp.copy_from_slice(&self.canvas);
        let z = 1.018 + 0.03 * a.pulse;
        let rot = 0.0025 * (t * 0.21).sin() as f32;
        let (sin, cos) = rot.sin_cos();
        for y in 0..h {
            for x in 0..w {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let sx = ((cos * dx + sin * dy) / z + cx).round() as i64;
                let sy = ((-sin * dx + cos * dy) / z + cy).round() as i64;
                let di = (y * w + x) * 4;
                if sx >= 0 && sx < w as i64 && sy >= 0 && sy < h as i64 {
                    let si = ((sy as usize) * w + sx as usize) * 4;
                    self.canvas[di..di + 3].copy_from_slice(&self.tmp[si..si + 3]);
                } else {
                    self.canvas[di] = 11;
                    self.canvas[di + 1] = 9;
                    self.canvas[di + 2] = 9;
                }
                self.canvas[di + 3] = 255;
            }
        }
        for px in self.canvas.chunks_exact_mut(4) {
            px[0] = ((px[0] as u32 * 215 + 11 * 41) >> 8) as u8;
            px[1] = ((px[1] as u32 * 215 + 9 * 41) >> 8) as u8;
            px[2] = ((px[2] as u32 * 215 + 9 * 41) >> 8) as u8;
        }

        // oscilloscope across the frame (glow pass, then the line)
        let pts: Vec<(f32, f32)> = (0..SCOPE_PTS)
            .map(|i| {
                let k = at as i64 - SCOPE_PTS as i64 + 2 * i as i64;
                let s = if k >= 0 { scope(k as usize) } else { 0.0 };
                (w as f32 * i as f32 / (SCOPE_PTS - 1) as f32, cy - s * h as f32 * 0.2)
            })
            .collect();
        let scope_w = h as f32 * 0.0026;
        let light = (col2.0 * 0.6 + 0.4, col2.1 * 0.6 + 0.4, col2.2 * 0.6 + 0.4);
        for pass in [(col2, scope_w * 3.0, 0.15), (light, scope_w, 0.75)] {
            for seg in pts.windows(2) {
                stamp_line(&mut self.canvas, w, h, seg[0], seg[1], pass.1, pass.0, pass.2);
            }
        }

        // inner disc: dark fill, then a radial gradient of the deck colour
        let r_frac = h as f32 * 0.15 * (1.0 + 0.16 * a.pulse);
        let rr = r_frac * 0.94;
        stamp_circle(&mut self.canvas, w, h, cx, cy, rr, (0.035, 0.035, 0.043), 1.0);
        let a0 = 0.10 + 0.35 * a.pulse;
        let (x0, x1) = (((cx - rr).floor() as i64).max(0), ((cx + rr).ceil() as i64).min(w as i64 - 1));
        let (y0, y1) = (((cy - rr).floor() as i64).max(0), ((cy + rr).ceil() as i64).min(h as i64 - 1));
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                if d <= rr {
                    blend_px(&mut self.canvas, w, h, x as f32, y as f32, col, a0 * (1.0 - d / rr));
                }
            }
        }

        // spectrum ring, mirrored left/right, lows at the top (glow pass, core, peak caps)
        let l = h as f32 * 0.2;
        let width = (2.0 * std::f32::consts::PI * r_frac / (2.0 * BANDS as f32)) * 0.55;
        for side in [-1.0f32, 1.0] {
            for i in 0..BANDS {
                let th = std::f32::consts::FRAC_PI_2 - side * (i as f32 + 0.5) / BANDS as f32 * std::f32::consts::PI;
                let (dx, dy) = (th.cos(), th.sin()); // dy is CG-up; screen y flips below
                let pt = |r: f32| (cx + dx * r, cy - dy * r);
                let r1 = r_frac + h as f32 * 0.006 + a.bands[i] * l;
                stamp_line(&mut self.canvas, w, h, pt(r_frac), pt(r1), width * 2.4, col, 0.16);
                stamp_line(&mut self.canvas, w, h, pt(r_frac), pt(r1), width, col, 1.0);
                let rp = r_frac + h as f32 * 0.012 + a.peaks[i] * l;
                stamp_line(&mut self.canvas, w, h, pt(rp), pt(rp + h as f32 * 0.004), width, (1.0, 1.0, 1.0), 0.85);
            }
        }
    }

    /// The frame to show/encode: the canvas plus the clean overlays (accent bar, progress).
    /// `age`: seconds since the current song took over (drives the accent-bar fade-in).
    fn frame_with_overlays(&mut self, bal: f32, age: Option<f64>, progress: Option<f64>) -> &[u8] {
        self.out.copy_from_slice(&self.canvas);
        let (w, h) = (self.w as f32, self.h as f32);
        if let Some(age) = age {
            let a = (age / 0.9).clamp(0.0, 1.0) as f32;
            if a > 0.0 {
                let rise = (1.0 - a).powi(2) * h * 0.02;
                let yb = h * 0.075 + rise; // CG bottom-based bar base
                fill_rect(&mut self.out, self.w, self.h, w * 0.045, h - yb - h * 0.082, h * 0.004, h * 0.082, mixc(DECK_A, DECK_B, bal), a);
            }
        }
        if let Some(p) = progress {
            fill_rect(&mut self.out, self.w, self.h, 0.0, h - h * 0.004, w, h * 0.004, (1.0, 1.0, 1.0), 0.08);
            fill_rect(&mut self.out, self.w, self.h, 0.0, h - h * 0.004, w * (p as f32).clamp(0.0, 1.0), h * 0.004, mixc(DECK_A, DECK_B, bal), 0.8);
        }
        &self.out
    }
}

/// The visualizer drawn live, frame by frame (for streaming). No text rasteriser exists
/// off-macOS yet, so song titles are not drawn here (the accent bar is); render() adds
/// titles via ffmpeg drawtext.
#[cfg(not(target_os = "macos"))]
pub struct Live {
    painter: Painter,
    analyzer: Analyzer,
    bal: f32,
    title_at: f64,
    frame: u64,
    fps: usize,
    last_song: Option<(String, String)>,
}

#[cfg(not(target_os = "macos"))]
impl Live {
    pub fn new(width: usize, height: usize, fps: usize, sr: u32) -> Live {
        Live { painter: Painter::new(width, height), analyzer: Analyzer::new(sr), bal: 0.0, title_at: 0.0, frame: 0, fps: fps.max(1), last_song: None }
    }

    /// The next frame (BGRA). pcm: interleaved stereo around this moment.
    pub fn frame(&mut self, pcm: &[f32], balance: f32, song: Option<&(String, String)>) -> &[u8] {
        let t = self.frame as f64 / self.fps as f64;
        self.frame += 1;
        self.bal += (balance - self.bal) * 0.06;
        let frames = pcm.len() / 2;
        let at = frames / 2;
        let window = mono_window(pcm, at);
        self.analyzer.analyze(&window);
        let scope = |k: usize| {
            if k < frames {
                0.5 * (pcm[2 * k] + pcm[2 * k + 1])
            } else {
                0.0
            }
        };
        self.painter.paint(&self.analyzer, &scope, at, self.bal, t);
        let cur = song.map(|s| (s.0.clone(), s.1.clone()));
        if cur != self.last_song {
            self.last_song = cur;
            self.title_at = t;
        }
        let age = if self.last_song.is_some() { Some((t - self.title_at).max(0.0)) } else { None };
        self.painter.frame_with_overlays(self.bal, age, None)
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct CCue {
    t: f64,
    title: *const std::os::raw::c_char,
    artist: *const std::os::raw::c_char,
}

#[cfg(target_os = "macos")]
extern "C" {
    #[allow(clippy::too_many_arguments)]
    fn waddle_viz_render(
        wav: *const std::os::raw::c_char,
        out: *const std::os::raw::c_char,
        balance: *const f32,
        nbal: i32,
        bal_dt: f64,
        cues: *const CCue,
        ncues: i32,
        width: i32,
        height: i32,
        fps: i32,
        progress: *mut f64,
        cancel: *const i32,
        err: *mut u8,
        errlen: i32,
    ) -> i32;
}

#[cfg(target_os = "macos")]
extern "C" {
    fn waddle_viz_live_new(width: i32, height: i32, fps: i32, sr: i32) -> *mut std::ffi::c_void;
    fn waddle_viz_live_frame(h: *mut std::ffi::c_void, pcm: *const f32, frames: i32, balance: f32, title: *const std::os::raw::c_char, artist: *const std::os::raw::c_char, out: *mut u8);
    fn waddle_viz_live_free(h: *mut std::ffi::c_void);
}

/// The visualizer drawn live, frame by frame (for streaming).
#[cfg(target_os = "macos")]
pub struct Live {
    h: *mut std::ffi::c_void,
    out: Vec<u8>,
}

// used by one thread at a time (it has no thread affinity)
#[cfg(target_os = "macos")]
unsafe impl Send for Live {}

#[cfg(target_os = "macos")]
impl Live {
    pub fn new(width: usize, height: usize, fps: usize, sr: u32) -> Live {
        Live { h: unsafe { waddle_viz_live_new(width as i32, height as i32, fps as i32, sr as i32) }, out: vec![0; width * height * 4] }
    }

    /// The next frame (BGRA). pcm: interleaved stereo around this moment.
    pub fn frame(&mut self, pcm: &[f32], balance: f32, song: Option<&(String, String)>) -> &[u8] {
        let c = |s: &str| std::ffi::CString::new(s.replace('\0', "")).unwrap_or_default();
        let song = song.map(|(t, a)| (c(t), c(a)));
        let (t, a) = song.as_ref().map_or((std::ptr::null(), std::ptr::null()), |(t, a)| (t.as_ptr(), a.as_ptr()));
        unsafe { waddle_viz_live_frame(self.h, pcm.as_ptr(), (pcm.len() / 2) as i32, balance, t, a, self.out.as_mut_ptr()) };
        &self.out
    }
}

#[cfg(target_os = "macos")]
impl Drop for Live {
    fn drop(&mut self) {
        unsafe { waddle_viz_live_free(self.h) }
    }
}

/// Render `wav` to `out`. cues: (seconds, title, artist). Blocks for a while (~¼ of the mix's length).
#[cfg(target_os = "macos")]
pub fn render(wav: &Path, out: &Path, samples: &[Sample], cues: &[(f64, String, String)], job: &Job) -> Result<()> {
    use std::ffi::CString;
    let cs = |p: &Path| CString::new(p.to_string_lossy().as_bytes()).map_err(|e| anyhow!("{e}"));
    let (w, o) = (cs(wav)?, cs(out)?);
    let bal: Vec<f32> = samples.iter().map(|s| s.balance).collect();
    let strs: Vec<(CString, CString)> = cues
        .iter()
        .map(|(_, t, a)| (CString::new(t.replace('\0', "")).unwrap_or_default(), CString::new(a.replace('\0', "")).unwrap_or_default()))
        .collect();
    let cc: Vec<CCue> = cues.iter().zip(&strs).map(|((t, _, _), (ti, ar))| CCue { t: *t, title: ti.as_ptr(), artist: ar.as_ptr() }).collect();
    let mut err = [0u8; 512];
    let rc = unsafe {
        waddle_viz_render(
            w.as_ptr(),
            o.as_ptr(),
            bal.as_ptr(),
            bal.len() as i32,
            DT,
            cc.as_ptr(),
            cc.len() as i32,
            1920,
            1080,
            30,
            job.progress.as_ptr() as *mut f64,
            job.cancel.as_ptr(),
            err.as_mut_ptr(),
            err.len() as i32,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let end = err.iter().position(|&b| b == 0).unwrap_or(err.len());
    Err(anyhow!(String::from_utf8_lossy(&err[..end]).into_owned()))
}

#[cfg(not(target_os = "macos"))]
fn drawtext_escape(s: &str) -> String {
    // For the brand text only (titles go through textfile). A literal % would start a
    // drawtext expansion (and this ffmpeg build rejects stray % outright), so use the
    // fullwidth form, which Segoe UI renders identically.
    s.chars()
        .map(|c| match c {
            '\\' => "\\\\".to_string(),
            '\'' => "\\'".to_string(),
            ':' => "\\:".to_string(),
            '%' => "％".to_string(),
            ',' | '[' | ']' | ';' | '(' | ')' | ' ' => format!("\\{c}"),
            '\n' | '\r' => " ".to_string(),
            _ => c.to_string(),
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn system_font(bold: bool) -> String {
    let names: &[&str] = if bold { &["seguisb.ttf", "arialbd.ttf"] } else { &["segoeui.ttf", "arial.ttf"] };
    for n in names {
        let p = std::path::Path::new("C:\\Windows\\Fonts").join(n);
        if p.is_file() {
            return p.to_string_lossy().replace('\\', "/").replace(':', "\\:");
        }
    }
    "Arial".to_string()
}

/// The ffmpeg filtergraph: the raw frames ([0:v]) plus the titles and the brand,
/// mirroring viz.m's overlays() positions (converted from CG bottom-origin to top-down).
/// Titles go through textfile (raw content; only % needs swapping for the fullwidth form),
/// and expressions escape their commas — this ffmpeg build's filter parser rejects quoted
/// commas and apostrophes in text (verified by smoke encodes). Returns the filtergraph and
/// the temp text files to clean up afterwards.
#[cfg(not(target_os = "macos"))]
fn drawtext_filter(cues: &[(f64, String, String)], dur: f64, text_dir: &Path) -> Result<(String, Vec<std::path::PathBuf>)> {
    let (w, h) = (1920.0f64, 1080.0f64);
    let x0 = w * 0.045;
    let tx = x0 + h * 0.022;
    let bold = system_font(true);
    let regular = system_font(false);
    let mut parts: Vec<String> = Vec::new();
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    parts.push(format!(
        "drawtext=fontfile='{bold}':text={}:fontsize={:.0}:fontcolor=white:alpha=0.45:x={x0:.0}:y={:.0}",
        drawtext_escape("W A D D L E"),
        h * 0.022,
        h - h * 0.92 - h * 0.022 * 0.8
    ));
    for (i, (t0, title, artist)) in cues.iter().enumerate() {
        let t1 = cues.get(i + 1).map(|c| c.0).unwrap_or(dur + 60.0);
        if t1 <= *t0 {
            continue;
        }
        let fade = format!("if(lt(t\\,{t0:.3}+0.9)\\,(t-{t0:.3})/0.9\\,1)");
        let enable = format!("between(t\\,{t0:.3}\\,{t1:.3})");
        if !title.trim().is_empty() {
            let p = text_dir.join(format!("viz-title-{i}.txt"));
            std::fs::write(&p, title.replace('%', "％"))?;
            files.push(p.clone());
            let tf = format!("'{}'", p.to_string_lossy().replace('\\', "/").replace(':', "\\:"));
            parts.push(format!(
                "drawtext=fontfile='{bold}':textfile={tf}:fontsize={:.0}:fontcolor=white:x={tx:.0}:y={:.0}:alpha={fade}:enable={enable}",
                h * 0.046,
                h - h * 0.118 - h * 0.046 * 0.8
            ));
        }
        if !artist.trim().is_empty() {
            let p = text_dir.join(format!("viz-artist-{i}.txt"));
            std::fs::write(&p, artist.replace('%', "％"))?;
            files.push(p.clone());
            let tf = format!("'{}'", p.to_string_lossy().replace('\\', "/").replace(':', "\\:"));
            parts.push(format!(
                "drawtext=fontfile='{regular}':textfile={tf}:fontsize={:.0}:fontcolor=white:x={tx:.0}:y={:.0}:alpha=0.7*({fade}):enable={enable}",
                h * 0.028,
                h - h * 0.078 - h * 0.028 * 0.8
            ));
        }
    }
    Ok((format!("[0:v]{}[v]", parts.join(",")), files))
}

/// Render `wav` to `out`. cues: (seconds, title, artist). Blocks while it renders.
#[cfg(not(target_os = "macos"))]
pub fn render(wav: &Path, out: &Path, samples: &[Sample], cues: &[(f64, String, String)], job: &Job) -> Result<()> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};

    let ffmpeg = crate::stream::system_ffmpeg().ok_or_else(|| anyhow!("ffmpeg not found on PATH — install it (`winget install Gyan.FFmpeg`) to export video"))?;
    let dec = crate::decode::decode_file(wav)?;
    let (w, h, fps) = (1920usize, 1080usize, 30usize);
    let dur = dec.duration().max(0.0);
    let nframes = ((dur * fps as f64).ceil() as usize).max(1);
    let text_dir = std::env::temp_dir().join(format!("waddle-viz-text-{}", std::process::id()));
    std::fs::create_dir_all(&text_dir)?;
    let (filter, text_files) = drawtext_filter(cues, dur, &text_dir)?;

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(["-y", "-f", "rawvideo", "-pix_fmt", "bgra", "-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-i", "pipe:0", "-i"])
        .arg(wav)
        .args(["-filter_complex", &filter, "-map", "[v]", "-map", "1:a", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-b:v", &format!("{}", w * h * 5), "-g", &format!("{}", fps * 2), "-preset", "veryfast", "-c:a", "aac", "-b:a", "256k"])
        .arg(out)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| anyhow!("couldn't start ffmpeg: {e}"))?;
    let mut stdin = child.stdin.take().ok_or_else(|| anyhow!("no ffmpeg stdin"))?;
    let mut stderr = child.stderr.take();
    let err_thread = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(mut s) = stderr.take() {
            let _ = s.read_to_end(&mut v);
        }
        v
    });

    let mut analyzer = Analyzer::new(dec.sample_rate);
    let mut painter = Painter::new(w, h);
    let sr = dec.sample_rate as f64;
    let mut bal_s = samples.first().map(|s| s.balance).unwrap_or(0.0);
    let total_frames = dec.frames();
    let scope = |k: usize| {
        if k < total_frames {
            0.5 * (dec.samples[2 * k] + dec.samples[2 * k + 1])
        } else {
            0.0
        }
    };
    let mut fail: Option<String> = None;
    for f in 0..nframes {
        if job.cancel.load(Ordering::Relaxed) != 0 {
            fail = Some("cancelled".into());
            break;
        }
        let t = f as f64 / fps as f64;
        if !samples.is_empty() {
            let bi = ((t / DT) as usize).min(samples.len() - 1);
            bal_s += (samples[bi].balance - bal_s) * 0.06;
        }
        let at = (t * sr) as usize;
        let window = mono_window(&dec.samples, at);
        analyzer.analyze(&window);
        painter.paint(&analyzer, &scope, at, bal_s, t);
        let age = cues.iter().rev().find(|c| c.0 <= t).map(|c| t - c.0);
        let frame = painter.frame_with_overlays(bal_s, age, Some(if dur > 0.0 { t / dur } else { 0.0 }));
        if let Err(e) = stdin.write_all(frame) {
            fail = Some(format!("ffmpeg stopped accepting frames: {e}"));
            break;
        }
        job.progress.store(((f + 1) as f64 / nframes as f64).to_bits(), Ordering::Relaxed);
    }
    drop(stdin);
    if fail.is_some() {
        let _ = child.kill();
    }
    let status = child.wait();
    let err_text = err_thread.join().unwrap_or_default();
    for f in &text_files {
        let _ = std::fs::remove_file(f);
    }
    let _ = std::fs::remove_dir(&text_dir);
    if let Some(f) = fail {
        let _ = std::fs::remove_file(out);
        return Err(anyhow!(f));
    }
    match status {
        Ok(s) if s.success() => Ok(()),
        _ => {
            let _ = std::fs::remove_file(out);
            let text = String::from_utf8_lossy(&err_text);
            let tail: String = text.chars().rev().take(400).collect::<String>().chars().rev().collect();
            Err(anyhow!("ffmpeg couldn't encode the video: {}", tail.trim()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(track: Option<i64>, n: usize) -> Vec<Sample> {
        vec![Sample { balance: 0.0, track }; n]
    }

    #[test]
    fn cues_need_a_hold() {
        let mut v = s(None, 4);
        v.extend(s(Some(1), 100));
        v.extend(s(Some(2), 6)); // a short blend: no title
        v.extend(s(Some(1), 20));
        v.extend(s(Some(2), 40));
        let c = cues(&v);
        assert_eq!(c.iter().map(|c| c.1).collect::<Vec<_>>(), vec![1, 2]);
        assert!((c[0].0 - 1.0).abs() < 1e-9);
        assert!((c[1].0 - 130.0 * DT).abs() < 1e-9);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn painter_puts_music_on_screen() {
        let sr = 48000usize;
        let samples: Vec<f32> = (0..sr * 2)
            .map(|i| {
                let t = (i / 2) as f32 / sr as f32;
                0.5 * (2.0 * std::f32::consts::PI * 110.0 * t).sin()
            })
            .collect();
        let mut an = Analyzer::new(sr as u32);
        an.analyze(&mono_window(&samples, sr / 2));
        assert!(an.bands.iter().copied().fold(0.0f32, f32::max) > 0.3, "a loud tone must light up some bands");
        let mut p = Painter::new(320, 180);
        let scope = |k: usize| if k < sr { 0.5 * (samples[2 * k] + samples[2 * k + 1]) } else { 0.0 };
        p.paint(&an, &scope, sr / 2, 0.5, 0.0);
        let frame = p.frame_with_overlays(0.5, Some(1.0), Some(0.5));
        assert_eq!(frame.len(), 320 * 180 * 4);
        assert!(frame.chunks_exact(4).any(|px| px != [11, 9, 9, 255]), "the frame must differ from the background");
        assert!(frame.chunks_exact(4).all(|px| px[3] == 255));
    }
}

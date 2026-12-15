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
pub fn render(_: &Path, _: &Path, _: &[Sample], _: &[(f64, String, String)], _: &Job) -> Result<()> {
    Err(anyhow!("video export is only available on macOS"))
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
}

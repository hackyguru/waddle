//! Track analysis: tempo + beat grid, downbeats, key (Camelot), per-bar energy,
//! phrase sections (intro / drop / breakdown / outro), mix points and a 3-band waveform.
//!
//! Bar 0 always starts on the first detected downbeat (`first_beat` seconds into the file).

use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Section {
    pub kind: String,
    pub start_bar: usize,
    pub end_bar: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Analysis {
    pub bpm: f64,
    /// Seconds from file start to the first downbeat (bar 0, beat 0).
    pub first_beat: f64,
    pub duration: f64,
    pub key: String,
    pub camelot: String,
    pub bars: usize,
    /// Overall loudness per bar, 0..1 (relative to the loudest bar).
    pub bar_energy: Vec<f32>,
    /// Bass (<150 Hz) presence per bar, 0..1.
    pub bar_bass: Vec<f32>,
    pub sections: Vec<Section>,
    /// Suggested bar to start this track from when mixing it in.
    pub mix_in_bar: usize,
    /// Suggested bar at which to begin mixing out of this track.
    pub mix_out_bar: usize,
    /// Heuristic 1..10 energy score (loudness, brightness, rhythmic density).
    pub energy: f32,
    pub brightness: f32,
    pub loudness_db: f32,
    /// The grid as analyzed (bpm, first_beat), kept once it has been edited by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_orig: Option<[f64; 2]>,
    /// Song structure from the audio: per 8-bar phrase (bar 0, 8, 16, …), which phrase it
    /// repeats — phrases with the same number sound the same (harmony + timbre + energy);
    /// numbered in order of first appearance. Empty = not worked out yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phrase_group: Vec<u8>,
}

/// Move an analysis onto a new beat grid: per-bar data is re-binned by time, phrases and the
/// mix-out point are found again on the new bars.
pub fn regrid(a: &mut Analysis, bpm: f64, first_beat: f64) {
    if a.grid_orig.is_none() {
        a.grid_orig = Some([a.bpm, a.first_beat]);
    }
    a.phrase_group.clear(); // phrases move with the grid: worked out again in the background
    let (ob, of) = (240.0 / a.bpm.max(1.0), a.first_beat);
    let nb = 240.0 / bpm.max(1.0);
    let bars = (((a.duration - first_beat) / nb).floor().max(0.0)) as usize;
    let pick = |v: &Vec<f32>| -> Vec<f32> {
        (0..bars)
            .map(|k| {
                let t = first_beat + (k as f64 + 0.5) * nb;
                let i = ((t - of) / ob).floor();
                if i < 0.0 || v.is_empty() { 0.0 } else { v[(i as usize).min(v.len() - 1)] }
            })
            .collect()
    };
    a.bar_energy = pick(&a.bar_energy);
    a.bar_bass = pick(&a.bar_bass);
    a.bpm = bpm;
    a.first_beat = first_beat;
    a.bars = bars;
    a.sections = detect_sections(&a.bar_energy, &a.bar_bass);
    a.mix_in_bar = 0;
    a.mix_out_bar = pick_mix_out(&a.sections, bars);
}

pub struct Waveform {
    pub fps: u32,
    pub low: Vec<u8>,
    pub mid: Vec<u8>,
    pub high: Vec<u8>,
}

impl Waveform {
    /// Serialized form: [fps u32 LE][n u32 LE][low n][mid n][high n]
    pub fn to_bytes(&self) -> Vec<u8> {
        let n = self.low.len();
        let mut v = Vec::with_capacity(8 + n * 3);
        v.extend_from_slice(&self.fps.to_le_bytes());
        v.extend_from_slice(&(n as u32).to_le_bytes());
        v.extend_from_slice(&self.low);
        v.extend_from_slice(&self.mid);
        v.extend_from_slice(&self.high);
        v
    }
}

use std::sync::atomic::{AtomicU64, Ordering};

static MIN_BPM_BITS: AtomicU64 = AtomicU64::new(0x4053800000000000); // 78.0
static MAX_BPM_BITS: AtomicU64 = AtomicU64::new(0x4067200000000000); // 185.0

/// Tempo search range for detection (Preferences > Library).
pub fn set_bpm_range(min: f64, max: f64) {
    let min = min.clamp(40.0, 200.0);
    let max = max.clamp(min * 1.6, 300.0); // must span at least ~an octave
    MIN_BPM_BITS.store(min.to_bits(), Ordering::Relaxed);
    MAX_BPM_BITS.store(max.to_bits(), Ordering::Relaxed);
}

fn bpm_range() -> (f64, f64) {
    (f64::from_bits(MIN_BPM_BITS.load(Ordering::Relaxed)), f64::from_bits(MAX_BPM_BITS.load(Ordering::Relaxed)))
}

pub fn analyze(stereo: &[f32], sr: u32) -> (Analysis, Waveform) {
    let mono: Vec<f32> = stereo.chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5).collect();

    // ---- downsample to ~11 kHz for onset + key analysis
    let d = ((sr as f64 / 11025.0).round() as usize).max(1);
    let asr = sr as f64 / d as f64;
    let ds: Vec<f32> = mono.chunks(d).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();

    let (env, low_env, fps, t0) = onset_envelopes(&ds, asr);
    let (bpm, phase_frames) = estimate_tempo(&env, fps);
    let period = fps * 60.0 / bpm;

    // ---- downbeat: which of the 4 beat phases carries the most low-end onset energy
    let mut best_p = 0;
    let mut best_s = f32::MIN;
    for p in 0..4 {
        let mut s = 0.0;
        let mut t = phase_frames + p as f64 * period;
        while t < low_env.len() as f64 - 1.0 {
            s += interp(&low_env, t);
            t += 4.0 * period;
        }
        if s > best_s {
            best_s = s;
            best_p = p;
        }
    }
    let beat_sec = 60.0 / bpm;
    let mut first_beat = t0 + (phase_frames + best_p as f64 * period) / fps;
    while first_beat >= 4.0 * beat_sec {
        first_beat -= 4.0 * beat_sec;
    }
    while first_beat < 0.0 {
        first_beat += 4.0 * beat_sec;
    }

    let (key, camelot) = detect_key(&ds, asr);
    drop((mono, ds));
    analyze_with_grid(stereo, sr, bpm, first_beat, key, camelot)
}

/// Everything after tempo + key: per-bar energy, sections, waveform and the energy score, for
/// a known beat grid (also used for stems, whose grid comes from their source track).
pub fn analyze_with_grid(stereo: &[f32], sr: u32, bpm: f64, first_beat: f64, key: String, camelot: String) -> (Analysis, Waveform) {
    let mono: Vec<f32> = stereo.chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5).collect();
    let duration = mono.len() as f64 / sr as f64;
    let d = ((sr as f64 / 11025.0).round() as usize).max(1);
    let asr = sr as f64 / d as f64;
    let ds: Vec<f32> = mono.chunks(d).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    let (env, _, _, _) = onset_envelopes(&ds, asr);
    let beat_sec = 60.0 / bpm;

    // ---- per-bar energy + bass
    let bar_sec = 4.0 * beat_sec;
    let bars = (((duration - first_beat) / bar_sec).floor().max(0.0)) as usize;
    let lp_coef = one_pole_coef(150.0, sr as f64);
    let mut lp = 0.0f32;
    let bass_sig: Vec<f32> = mono
        .iter()
        .map(|&x| {
            lp += lp_coef * (x - lp);
            lp
        })
        .collect();
    let mut bar_energy = Vec::with_capacity(bars);
    let mut bar_bass = Vec::with_capacity(bars);
    for b in 0..bars {
        let s = ((first_beat + b as f64 * bar_sec) * sr as f64) as usize;
        let e = (((first_beat + (b + 1) as f64 * bar_sec) * sr as f64) as usize).min(mono.len());
        bar_energy.push(rms(&mono[s.min(e)..e]));
        bar_bass.push(rms(&bass_sig[s.min(e)..e]));
    }
    normalize(&mut bar_energy);
    normalize(&mut bar_bass);

    let sections = detect_sections(&bar_energy, &bar_bass);
    let mix_in_bar = 0;
    let mix_out_bar = pick_mix_out(&sections, bars);

    // ---- waveform + brightness
    let wf = waveform(&mono, sr);
    let (sum_lo, sum_hi) = wf.low.iter().zip(&wf.high).fold((0f64, 0f64), |(a, b), (l, h)| (a + *l as f64, b + *h as f64));
    let brightness = (sum_hi / (sum_lo + sum_hi + 1.0)) as f32;

    let total_rms = rms(&mono);
    let loudness_db = 20.0 * total_rms.max(1e-6).log10();
    let density = env.iter().sum::<f32>() / env.len().max(1) as f32;
    let loud_n = ((loudness_db + 24.0) / 18.0).clamp(0.0, 1.0);
    let bright_n = ((brightness - 0.15) / 0.35).clamp(0.0, 1.0);
    let dens_n = (density / 0.12).clamp(0.0, 1.0);
    let energy = (1.0 + 9.0 * (0.45 * loud_n + 0.25 * bright_n + 0.30 * dens_n)).clamp(1.0, 10.0);

    (
        Analysis {
            bpm,
            first_beat,
            duration,
            key,
            camelot,
            bars,
            bar_energy,
            bar_bass,
            sections,
            mix_in_bar,
            mix_out_bar,
            energy: (energy * 10.0).round() / 10.0,
            brightness,
            loudness_db,
            grid_orig: None,
            phrase_group: Vec::new(),
        },
        wf,
    )
    .with_structure(stereo, sr)
}

trait WithStructure {
    fn with_structure(self, stereo: &[f32], sr: u32) -> Self;
}

impl WithStructure for (Analysis, Waveform) {
    fn with_structure(mut self, stereo: &[f32], sr: u32) -> Self {
        self.0.phrase_group = phrase_structure(&self.0, stereo, sr);
        self
    }
}

/// Bars per phrase for the structure.
pub const PHRASE: usize = 8;

/// Per-bar sound fingerprint: 12-bin chroma (harmony) + 4 band energies (timbre).
fn bar_features(a: &Analysis, stereo: &[f32], sr: u32) -> Vec<[f32; 16]> {
    const N: usize = 4096;
    const HOP: usize = 2048;
    let mono: Vec<f32> = stereo.chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5).collect();
    let d = ((sr as f64 / 11025.0).round() as usize).max(1);
    let asr = sr as f64 / d as f64;
    let ds: Vec<f32> = mono.chunks(d).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect();
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos()).collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
    let mut buf = vec![Complex::new(0f32, 0f32); N];
    // bin -> (pitch class for 60 Hz..2 kHz, band 0..3: <150, <600, <2400, above)
    let bins: Vec<(Option<usize>, usize)> = (0..N / 2)
        .map(|k| {
            let f = k as f64 * asr / N as f64;
            let pc = if (60.0..=2000.0).contains(&f) { Some(((69.0 + 12.0 * (f / 440.0).log2()).round() as i64).rem_euclid(12) as usize) } else { None };
            let band = if f < 150.0 { 0 } else if f < 600.0 { 1 } else if f < 2400.0 { 2 } else { 3 };
            (pc, band)
        })
        .collect();
    let bar_sec = 240.0 / a.bpm.max(1.0);
    let mut out = vec![[0f32; 16]; a.bars];
    let mut counts = vec![0u32; a.bars];
    let mut off = 0;
    while off + N <= ds.len() {
        let t = (off + N / 2) as f64 / asr;
        let bar = ((t - a.first_beat) / bar_sec).floor();
        if bar >= 0.0 && (bar as usize) < a.bars {
            let b = bar as usize;
            for j in 0..N {
                buf[j] = Complex::new(ds[off + j] * window[j], 0.0);
            }
            fft.process(&mut buf);
            let mut f = [0f32; 16];
            for (k, (pc, band)) in bins.iter().enumerate() {
                let m = buf[k].norm();
                if let Some(pc) = pc {
                    f[*pc] += m;
                }
                f[12 + band] += m;
            }
            for i in 0..16 {
                out[b][i] += f[i];
            }
            counts[b] += 1;
        }
        off += HOP;
    }
    for (f, c) in out.iter_mut().zip(counts) {
        if c > 0 {
            for x in f.iter_mut() {
                *x /= c as f32;
            }
        }
    }
    out
}

/// Which 8-bar phrases repeat each other (see `Analysis::phrase_group`).
pub fn phrase_structure(a: &Analysis, stereo: &[f32], sr: u32) -> Vec<u8> {
    if a.bars < PHRASE {
        return Vec::new();
    }
    let feats = bar_features(a, stereo, sr);
    let unit = |v: &[f32]| {
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-9);
        v.iter().map(|x| x / n).collect::<Vec<f32>>()
    };
    let chroma: Vec<Vec<f32>> = feats.iter().map(|f| unit(&f[..12])).collect();
    let timbre: Vec<Vec<f32>> = feats.iter().map(|f| unit(&f[12..])).collect();
    // loudness relative to the song: the timbre vector alone can't tell a drop from its breakdown
    let level: Vec<f32> = feats.iter().map(|f| f[12..].iter().sum::<f32>()).collect();
    let top = level.iter().cloned().fold(1e-9, f32::max);
    let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(a, b)| a * b).sum::<f32>();
    let n = a.bars / PHRASE;
    let sim = |p: usize, q: usize| {
        let mut s = 0.0;
        for k in 0..PHRASE {
            let (i, j) = (p * PHRASE + k, q * PHRASE + k);
            let lv = 1.0 - ((level[i] - level[j]).abs() / top).min(1.0);
            s += 0.5 * dot(&chroma[i], &chroma[j]) + 0.3 * dot(&timbre[i], &timbre[j]) + 0.2 * lv;
        }
        s / PHRASE as f32
    };
    // group each phrase with the most similar earlier phrase that is close enough
    let mut group = vec![0u8; n];
    let mut next = 0u8;
    for p in 0..n {
        let best = (0..p).map(|q| (q, sim(p, q))).max_by(|x, y| x.1.partial_cmp(&y.1).unwrap());
        match best {
            Some((q, s)) if s >= 0.93 => group[p] = group[q],
            _ => {
                group[p] = next;
                next = next.saturating_add(1);
            }
        }
    }
    group
}

fn rms(x: &[f32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

fn normalize(v: &mut [f32]) {
    let mut sorted: Vec<f32> = v.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let reference = sorted.get((sorted.len() as f32 * 0.98) as usize).copied().unwrap_or(0.0).max(1e-9);
    for x in v.iter_mut() {
        *x = (*x / reference).min(1.0);
    }
}

fn one_pole_coef(fc: f64, sr: f64) -> f32 {
    (1.0 - (-2.0 * std::f64::consts::PI * fc / sr).exp()) as f32
}

fn interp(v: &[f32], t: f64) -> f32 {
    if t < 0.0 {
        return 0.0;
    }
    let i = t as usize;
    if i + 1 >= v.len() {
        return *v.last().unwrap_or(&0.0);
    }
    let f = (t - i as f64) as f32;
    v[i] * (1.0 - f) + v[i + 1] * f
}

/// Spectral-flux onset envelope (full band and low band), frames-per-second and
/// time offset (seconds) of frame 0.
fn onset_envelopes(ds: &[f32], asr: f64) -> (Vec<f32>, Vec<f32>, f64, f64) {
    const N: usize = 1024;
    const HOP: usize = 128;
    let fps = asr / HOP as f64;
    // Flux peaks slightly after the window centre passes an onset (Hann rise);
    // calibrated against synthetic click tracks at 44.1k / 48k.
    let t0 = (N / 2) as f64 / asr + 0.0298;
    if ds.len() < N * 2 {
        return (vec![0.0; 4], vec![0.0; 4], fps, t0);
    }
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos()).collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
    let frames = (ds.len() - N) / HOP + 1;
    let low_bins = ((150.0 * N as f64 / asr).ceil() as usize).max(2);
    let mut prev = vec![0f32; N / 2];
    let mut cur = vec![0f32; N / 2];
    let mut buf = vec![Complex::new(0f32, 0f32); N];
    let mut env = Vec::with_capacity(frames);
    let mut low_env = Vec::with_capacity(frames);
    for f in 0..frames {
        let off = f * HOP;
        for j in 0..N {
            buf[j] = Complex::new(ds[off + j] * window[j], 0.0);
        }
        fft.process(&mut buf);
        let mut flux = 0.0;
        let mut lflux = 0.0;
        for k in 1..N / 2 {
            let m = (1.0 + 100.0 * buf[k].norm()).ln();
            cur[k] = m;
            let d = (m - prev[k]).max(0.0);
            flux += d;
            if k <= low_bins {
                lflux += d;
            }
        }
        std::mem::swap(&mut prev, &mut cur);
        env.push(flux);
        low_env.push(lflux);
    }
    let w = (fps * 0.25) as usize;
    (detrend(&env, w), detrend(&low_env, w), fps, t0)
}

fn detrend(x: &[f32], w: usize) -> Vec<f32> {
    let n = x.len();
    let mut prefix = vec![0f64; n + 1];
    for i in 0..n {
        prefix[i + 1] = prefix[i] + x[i] as f64;
    }
    let mut out: Vec<f32> = (0..n)
        .map(|i| {
            let a = i.saturating_sub(w);
            let b = (i + w + 1).min(n);
            let mean = (prefix[b] - prefix[a]) / (b - a) as f64;
            (x[i] as f64 - mean).max(0.0) as f32
        })
        .collect();
    let max = out.iter().cloned().fold(0f32, f32::max).max(1e-9);
    out.iter_mut().for_each(|v| *v /= max);
    out
}

/// Contrast between on-beat and half-beat positions of a grid.
fn grid_contrast(env: &[f32], start: f64, end: f64, period: f64, phase: f64) -> f32 {
    let mut t = start + phase;
    let mut on = 0.0;
    let mut off = 0.0;
    let mut n = 0;
    while t + period * 0.5 < end {
        on += interp(env, t);
        off += interp(env, t + period * 0.5);
        n += 1;
        t += period;
    }
    if n == 0 {
        0.0
    } else {
        (on - 0.25 * off) / n as f32
    }
}

/// Returns (bpm, phase in frames of the first beat).
fn estimate_tempo(env: &[f32], fps: f64) -> (f64, f64) {
    #[allow(non_snake_case)]
    let (MIN_BPM, MAX_BPM) = bpm_range();
    let len = env.len() as f64;
    // ---- coarse: comb over the autocorrelation (lags at 1..4 beat periods)
    let max_lag = ((fps * 60.0 / MIN_BPM) * 4.0).ceil() as usize + 2;
    let n = env.len();
    let ac: Vec<f32> = (0..=max_lag.min(n.saturating_sub(1)))
        .map(|l| {
            let mut s = 0.0f64;
            for i in 0..n - l {
                s += (env[i] * env[i + l]) as f64;
            }
            (s / (n - l).max(1) as f64) as f32
        })
        .collect();
    let comb = |bpm: f64| -> f32 {
        let l = fps * 60.0 / bpm;
        (1..=4).map(|k| interp(&ac, l * k as f64)).sum()
    };
    let mut best = (120.0, f32::MIN);
    let mut bpm = MIN_BPM;
    while bpm <= MAX_BPM {
        let s = comb(bpm);
        if s > best.1 {
            best = (bpm, s);
        }
        bpm += 0.05;
    }
    // Octave check: prefer double tempo when it is nearly as strong (87 vs 174 for DnB).
    if best.0 * 2.0 <= MAX_BPM {
        let d = comb(best.0 * 2.0);
        if d > 0.7 * best.1 {
            best = (best.0 * 2.0, d);
        }
    }

    // ---- fine: whole-track comb around the coarse estimate
    let mut fine = (best.0, 0.0f64, f32::MIN);
    let mut b = best.0 - 0.4;
    while b <= best.0 + 0.4 {
        let period = fps * 60.0 / b;
        for k in 0..48 {
            let phase = period * k as f64 / 48.0;
            let sc = grid_contrast(env, 0.0, len, period, phase);
            if sc > fine.2 {
                fine = (b, phase, sc);
            }
        }
        b += 0.01;
    }
    let mut bpm = fine.0;
    let rounded = bpm.round();
    if (bpm - rounded).abs() < 0.06 {
        bpm = rounded;
    } else {
        bpm = (bpm * 100.0).round() / 100.0;
    }
    // re-fit phase precisely for the final tempo
    let period = fps * 60.0 / bpm;
    let mut best_phase = (fine.1, f32::MIN);
    for k in 0..(period * 10.0) as usize {
        let phase = k as f64 / 10.0;
        let sc = grid_contrast(env, 0.0, len, period, phase);
        if sc > best_phase.1 {
            best_phase = (phase, sc);
        }
    }
    (bpm, best_phase.0)
}

const KEY_NAMES: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];

fn detect_key(ds: &[f32], asr: f64) -> (String, String) {
    const N: usize = 4096;
    const HOP: usize = 2048;
    if ds.len() < N * 2 {
        return ("?".into(), "?".into());
    }
    let window: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos()).collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
    let mut chroma = [0f64; 12];
    let mut buf = vec![Complex::new(0f32, 0f32); N];
    let bin_pc: Vec<Option<usize>> = (0..N / 2)
        .map(|k| {
            let f = k as f64 * asr / N as f64;
            if !(60.0..=2000.0).contains(&f) {
                return None;
            }
            let midi = 69.0 + 12.0 * (f / 440.0).log2();
            Some(((midi.round() as i64).rem_euclid(12)) as usize)
        })
        .collect();
    let mut off = 0;
    while off + N <= ds.len() {
        for j in 0..N {
            buf[j] = Complex::new(ds[off + j] * window[j], 0.0);
        }
        fft.process(&mut buf);
        let mut frame = [0f64; 12];
        let mut tot = 0.0;
        for (k, pc) in bin_pc.iter().enumerate() {
            if let Some(pc) = pc {
                let m = buf[k].norm() as f64;
                frame[*pc] += m;
                tot += m;
            }
        }
        if tot > 1e-6 {
            for i in 0..12 {
                chroma[i] += frame[i] / tot;
            }
        }
        off += HOP;
    }
    const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let mut best = (0usize, false, f64::MIN);
    for tonic in 0..12 {
        for (minor, prof) in [(false, &MAJOR), (true, &MINOR)] {
            let rotated: Vec<f64> = (0..12).map(|i| prof[(i + 12 - tonic) % 12]).collect();
            let c = pearson(&chroma, &rotated);
            if c > best.2 {
                best = (tonic, minor, c);
            }
        }
    }
    let (pc, minor, _) = best;
    let name = format!("{}{}", KEY_NAMES[pc], if minor { "m" } else { "" });
    let num = ((7 * pc) % 12 + if minor { 5 } else { 8 } - 1) % 12 + 1;
    (name, format!("{}{}", num, if minor { "A" } else { "B" }))
}

fn pearson(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64;
    let ma = a.iter().sum::<f64>() / n;
    let mb = b.iter().sum::<f64>() / n;
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for i in 0..a.len() {
        num += (a[i] - ma) * (b[i] - mb);
        da += (a[i] - ma).powi(2);
        db += (b[i] - mb).powi(2);
    }
    num / (da.sqrt() * db.sqrt() + 1e-12)
}

/// Group bars into 8-bar phrases; phrases with strong bass are "drop", others are
/// intro / breakdown / outro depending on position.
fn detect_sections(energy: &[f32], bass: &[f32]) -> Vec<Section> {
    let bars = energy.len();
    if bars == 0 {
        return vec![];
    }
    const PHRASE: usize = 8;
    let mut labels: Vec<(usize, usize, bool)> = Vec::new();
    let mut s = 0;
    while s < bars {
        let e = (s + PHRASE).min(bars);
        let b = bass[s..e].iter().sum::<f32>() / (e - s) as f32;
        let en = energy[s..e].iter().sum::<f32>() / (e - s) as f32;
        let high = b > 0.55 && en > 0.5;
        match labels.last_mut() {
            Some(last) if last.2 == high => last.1 = e,
            _ => labels.push((s, e, high)),
        }
        s = e;
    }
    let n = labels.len();
    labels
        .iter()
        .enumerate()
        .map(|(i, &(s, e, high))| {
            let kind = if high {
                "drop"
            } else if i == 0 {
                "intro"
            } else if i == n - 1 {
                "outro"
            } else {
                "breakdown"
            };
            Section { kind: kind.into(), start_bar: s, end_bar: e }
        })
        .collect()
}

fn pick_mix_out(sections: &[Section], bars: usize) -> usize {
    if bars <= 32 {
        return bars.saturating_sub(8.min(bars));
    }
    if let Some(last) = sections.last() {
        let len = last.end_bar - last.start_bar;
        if last.kind == "outro" && len >= 8 && last.start_bar >= bars / 2 {
            return last.start_bar;
        }
    }
    // otherwise: 16 bars before the end, snapped to an 8-bar phrase
    ((bars - 16) / 8) * 8
}

fn waveform(mono: &[f32], sr: u32) -> Waveform {
    const FPS: u32 = 100;
    let hop = (sr / FPS).max(1) as usize;
    let c_lo = one_pole_coef(200.0, sr as f64);
    let c_hi = one_pole_coef(2000.0, sr as f64);
    let (mut lo, mut lo2) = (0f32, 0f32);
    let n = mono.len() / hop;
    let mut low = Vec::with_capacity(n);
    let mut mid = Vec::with_capacity(n);
    let mut high = Vec::with_capacity(n);
    for c in mono.chunks(hop).take(n) {
        let (mut pl, mut pm, mut ph) = (0f32, 0f32, 0f32);
        for &x in c {
            lo += c_lo * (x - lo);
            lo2 += c_hi * (x - lo2);
            pl = pl.max(lo.abs());
            pm = pm.max((lo2 - lo).abs());
            ph = ph.max((x - lo2).abs());
        }
        low.push(pl);
        mid.push(pm);
        high.push(ph);
    }
    let max = low.iter().chain(&mid).chain(&high).cloned().fold(1e-6f32, f32::max);
    let q = |v: Vec<f32>| v.into_iter().map(|x| ((x / max).sqrt() * 255.0) as u8).collect::<Vec<u8>>();
    Waveform { fps: FPS, low: q(low), mid: q(mid), high: q(high) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthetic DnB-ish loop: kick on 1 and 3&, snare on 2 and 4, hats on 8ths.
    fn synth(bpm: f64, offset: f64, secs: f64, sr: u32, four_floor: bool) -> Vec<f32> {
        let n = (secs * sr as f64) as usize;
        let mut out = vec![0f32; n * 2];
        let beat = 60.0 / bpm;
        let mut add = |t: f64, kind: u8| {
            let start = (t * sr as f64) as usize;
            for i in 0..(sr as usize / 8) {
                let idx = start + i;
                if idx >= n {
                    break;
                }
                let tt = i as f64 / sr as f64;
                let v = match kind {
                    0 => (2.0 * std::f64::consts::PI * 55.0 * tt).sin() * (-tt * 18.0).exp(),
                    1 => (((idx * 7919) % 1000) as f64 / 500.0 - 1.0) * (-tt * 30.0).exp() * 0.6,
                    _ => (((idx * 104729) % 1000) as f64 / 500.0 - 1.0) * (-tt * 120.0).exp() * 0.2,
                } as f32;
                out[idx * 2] += v;
                out[idx * 2 + 1] += v;
            }
        };
        let mut b = 0usize;
        loop {
            let t = offset + b as f64 * beat;
            if t >= secs {
                break;
            }
            if four_floor {
                add(t, 0);
                if b % 2 == 1 {
                    add(t, 1);
                }
            } else {
                match b % 4 {
                    0 => add(t, 0),
                1 | 3 => add(t, 1),
                    2 => add(t + beat * 0.5, 0),
                    _ => {}
                }
            }
            add(t, 2);
            add(t + beat * 0.5, 2);
            b += 1;
        }
        out
    }

    #[test]
    fn detects_dnb_tempo_and_grid() {
        let sr = 44100;
        let audio = synth(174.0, 0.37, 60.0, sr, false);
        let (a, _) = analyze(&audio, sr);
        println!("bpm {} first_beat {} key {}", a.bpm, a.first_beat, a.key);
        assert!((a.bpm - 174.0).abs() < 0.1, "bpm {}", a.bpm);
        let beat = 60.0 / 174.0;
        let err = ((a.first_beat - 0.37) / (4.0 * beat)).rem_euclid(1.0);
        let err = err.min(1.0 - err) * 4.0 * beat;
        assert!(err < 0.02, "first beat {} err {}", a.first_beat, err);
    }

    #[test]
    fn detects_house_tempo() {
        let sr = 48000;
        let audio = synth(124.0, 0.1, 60.0, sr, true);
        let (a, _) = analyze(&audio, sr);
        println!("house bpm {} first_beat {}", a.bpm, a.first_beat);
        assert!((a.bpm - 124.0).abs() < 0.1, "bpm {}", a.bpm);
        let beat = 60.0 / 124.0;
        let err = ((a.first_beat - 0.1) / beat).rem_euclid(1.0);
        let err = err.min(1.0 - err) * beat;
        assert!(err < 0.02, "first beat {} err {}", a.first_beat, err);
    }

    #[test]
    #[ignore]
    fn analyze_real_file() {
        let path = std::env::var("DJP_FILE").unwrap();
        let t = std::time::Instant::now();
        let d = crate::decode::decode_file(std::path::Path::new(&path)).unwrap();
        let (a, _) = analyze(&d.samples, d.sample_rate);
        println!("{:.2?} bpm {} first {:.3} key {} {} bars {} energy {} mix_out {}", t.elapsed(), a.bpm, a.first_beat, a.key, a.camelot, a.bars, a.energy, a.mix_out_bar);
        for s in &a.sections {
            println!("  {} {}-{}", s.kind, s.start_bar, s.end_bar);
        }
    }
}

#[cfg(test)]
mod regrid_tests {
    use super::*;

    #[test]
    fn regrid_rebins_bars_and_finds_phrases_again() {
        // 128 bars at 128 BPM: quiet 32-bar intro, then a drop
        let bars = 128;
        let mut a = Analysis {
            bpm: 128.0,
            first_beat: 0.1,
            duration: 0.1 + bars as f64 * 240.0 / 128.0,
            key: String::new(),
            camelot: String::new(),
            bars,
            bar_energy: (0..bars).map(|b| if b < 32 { 0.3 } else { 1.0 }).collect(),
            bar_bass: (0..bars).map(|b| if b < 32 { 0.1 } else { 1.0 }).collect(),
            sections: vec![],
            mix_in_bar: 0,
            mix_out_bar: 0,
            energy: 5.0,
            brightness: 0.3,
            loudness_db: -8.0,
            grid_orig: None,
            phrase_group: Vec::new(),
        };
        // analysed at half tempo by mistake → double it
        regrid(&mut a, 64.0, 0.1);
        assert_eq!(a.bars, 64);
        assert_eq!(a.grid_orig, Some([128.0, 0.1]));
        assert_eq!(a.sections.iter().find(|s| s.kind == "drop").map(|s| s.start_bar), Some(16), "the drop at the same time, on the new bars");
        regrid(&mut a, 128.0, 0.1);
        assert_eq!(a.bars, 128);
        assert_eq!(a.sections.iter().find(|s| s.kind == "drop").map(|s| s.start_bar), Some(32));
    }
}


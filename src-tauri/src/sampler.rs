//! Sampler: 16 slots of one-shots / loops played over the mix, in time.
//!
//! The engine side is `Voice` (no allocation while playing). A slot's sound is a built-in
//! (synthesized here — no sample packs needed), a file, or a slice of a library song.

use std::f64::consts::PI;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::engine::TrackBuf;

pub const SLOTS: usize = 16;

/// Where a slot's sound comes from (saved in sampler.json).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Builtin { name: String },
    File { path: String },
    /// `beats` beats of a library song from `start_sec` (a loop grabbed from a deck).
    Slice { track_id: i64, start_sec: f64, beats: f64 },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Slot {
    pub name: String,
    pub source: Source,
    #[serde(default = "one")]
    pub gain: f32,
    /// Loop until stopped (pressing it again stops it) instead of playing once.
    #[serde(default)]
    pub looped: bool,
    /// Start on the next beat of the mix (and, for loops, play in its tempo).
    #[serde(default = "yes")]
    pub sync: bool,
}

fn one() -> f32 {
    1.0
}
fn yes() -> bool {
    true
}

pub const BUILTINS: [&str; 16] = [
    "Air horn", "Siren", "Riser", "Impact", "Kick", "Clap", "Snare roll", "Laser", "Downlifter", "Rewind", "Hi-hat", "Sub drop", "Vox hey", "Noise sweep", "Gunshot", "Scratch",
];

/// The bank you start with: one of each built-in.
pub fn default_bank() -> Vec<Option<Slot>> {
    BUILTINS
        .iter()
        .map(|n| {
            Some(Slot {
                name: n.to_string(),
                source: Source::Builtin { name: n.to_string() },
                gain: 0.8,
                looped: false,
                sync: !matches!(*n, "Air horn" | "Siren" | "Rewind" | "Gunshot"),
            })
        })
        .collect()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }
}

/// Synthesize a built-in sound (stereo, at `sr`). `bpm` sets the length of tempo-based ones.
pub fn synth(name: &str, sr: u32) -> Option<Arc<TrackBuf>> {
    let s = sr as f64;
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let (secs, f): (f64, Box<dyn FnMut(f64, &mut Rng) -> (f64, f64)>) = match name {
        "Air horn" => (
            1.6,
            Box::new(|t, _| {
                let env = (t / 0.02).min(1.0) * if t > 1.3 { ((1.6 - t) / 0.3).max(0.0) } else { 1.0 };
                let vib = 1.0 + 0.004 * (2.0 * PI * 6.0 * t).sin();
                let mut x = 0.0;
                for (k, f0) in [466.0, 587.0, 698.0].iter().enumerate() {
                    let ph = (f0 * vib * t + k as f64 * 0.13).fract();
                    x += (2.0 * ph - 1.0) * 0.3; // saw
                }
                let x = (x * 1.6).tanh() * 0.7 * env;
                (x, x)
            }),
        ),
        "Siren" => (
            2.4,
            Box::new(|t, _| {
                let env = (t / 0.05).min(1.0) * ((2.4 - t) / 0.2).clamp(0.0, 1.0);
                let f = 700.0 + 400.0 * (2.0 * PI * 1.25 * t).sin();
                // phase from the integral of the frequency
                let ph = 700.0 * t - 400.0 / (2.0 * PI * 1.25) * ((2.0 * PI * 1.25 * t).cos() - 1.0);
                let _ = f;
                let x = (2.0 * PI * ph).sin().signum() * 0.25 * env + (2.0 * PI * ph).sin() * 0.25 * env;
                (x, x)
            }),
        ),
        "Riser" => (
            4.0,
            Box::new(|t, r| {
                let p = t / 4.0;
                let env = p * p * ((4.0 - t) / 0.05).clamp(0.0, 1.0);
                let ph = 200.0 * t + 1200.0 * t * t / 8.0;
                let tone = (2.0 * PI * ph).sin() * 0.3;
                let n = r.next() * 0.35 * p;
                let x = (tone + n) * env * 0.8;
                (x, x)
            }),
        ),
        "Impact" => (
            2.5,
            Box::new(|t, r| {
                let boom = (2.0 * PI * (55.0 * t + 40.0 * (1.0 - (-t * 8.0).exp()))).sin() * (-t * 2.2).exp();
                let crack = r.next() * (-t * 9.0).exp() * 0.6;
                let x = (boom * 0.9 + crack) * 0.6;
                (x, x * 0.95)
            }),
        ),
        "Kick" => (
            0.5,
            Box::new(|t, _| {
                let ph = 45.0 * t + 120.0 / 30.0 * (1.0 - (-t * 30.0).exp());
                let x = (2.0 * PI * ph).sin() * (-t * 7.0).exp() * 0.95;
                (x, x)
            }),
        ),
        "Clap" => (
            0.4,
            Box::new(|t, r| {
                let bursts = [0.0, 0.011, 0.022, 0.033];
                let mut e: f64 = 0.0;
                for b in bursts {
                    if t >= b {
                        e = e.max((-(t - b) * if b == 0.033 { 18.0 } else { 120.0 }).exp());
                    }
                }
                let x = r.next() * e * 0.7;
                (x, x)
            }),
        ),
        "Snare roll" => (
            2.0,
            Box::new(|t, r| {
                // 16ths speeding up to 32nds over two seconds, getting louder
                let rate = 8.0 + 8.0 * t;
                let ph = (rate * t * 0.5 + 0.0).fract();
                let e = (-ph * 30.0).exp() * (0.3 + 0.7 * t / 2.0);
                let x = (r.next() * 0.6 + (2.0 * PI * 190.0 * t).sin() * 0.3) * e;
                (x, x)
            }),
        ),
        "Laser" => (
            0.45,
            Box::new(|t, _| {
                let ph = 3000.0 * t - 2600.0 * t * t / 0.9;
                let x = (2.0 * PI * ph).sin() * (-t * 6.0).exp() * 0.5;
                (x, -x)
            }),
        ),
        "Downlifter" => (
            3.0,
            Box::new(|t, r| {
                let p = 1.0 - t / 3.0;
                let ph = 900.0 * t - 700.0 * t * t / 6.0;
                let x = ((2.0 * PI * ph).sin() * 0.3 + r.next() * 0.25) * p * p * (t / 0.01).min(1.0);
                (x, x)
            }),
        ),
        "Rewind" => (
            1.2,
            Box::new(|t, r| {
                let ph = 800.0 * t + 600.0 * (2.0 * PI * 3.0 * t).sin() / (2.0 * PI * 3.0);
                let x = ((2.0 * PI * ph).sin() * 0.3 + r.next() * 0.15) * (1.0 - t / 1.2);
                (x, x)
            }),
        ),
        "Hi-hat" => (
            0.15,
            Box::new(|t, r| {
                let x = r.next() * (-t * 45.0).exp() * 0.5;
                (x, x)
            }),
        ),
        "Sub drop" => (
            2.5,
            Box::new(|t, _| {
                let ph = 70.0 * t - 40.0 * t * t / 5.0;
                let x = (2.0 * PI * ph).sin() * (t / 0.01).min(1.0) * (-t * 0.9).exp() * 0.95;
                (x, x)
            }),
        ),
        "Vox hey" => (
            0.45,
            Box::new(|t, _| {
                // a formant-ish "hey": buzz through two resonances, falling pitch
                let f0 = 220.0 - 60.0 * t;
                let mut x = 0.0;
                for h in 1..18 {
                    let fh = f0 * h as f64;
                    let g = (-((fh - 600.0) / 200.0f64).powi(2)).exp() + 0.7 * (-((fh - 1900.0) / 350.0f64).powi(2)).exp();
                    x += (2.0 * PI * (220.0 * t - 30.0 * t * t) * h as f64).sin() * g;
                }
                let env = (t / 0.02).min(1.0) * (-((t - 0.12).max(0.0)) * 9.0).exp();
                let x = x * env * 0.35;
                (x, x)
            }),
        ),
        "Noise sweep" => (
            2.0,
            Box::new({
                let mut lp = 0.0;
                move |t, r| {
                    let fc = 300.0 * (40.0f64).powf(t / 2.0);
                    let a = 1.0 - (-2.0 * PI * fc / s).exp();
                    lp += a * (r.next() - lp);
                    let x = lp * 0.9 * (1.0 - (t - 1.8).max(0.0) / 0.2);
                    (x, x)
                }
            }),
        ),
        "Gunshot" => (
            1.2,
            Box::new(|t, r| {
                let x = r.next() * (-t * 6.0).exp() * 0.8 + (2.0 * PI * 70.0 * t).sin() * (-t * 10.0).exp() * 0.5;
                let x = x.tanh();
                (x, x)
            }),
        ),
        "Scratch" => (
            0.6,
            Box::new(|t, r| {
                // back-and-forth: a noisy tone whose speed swings
                let sp = (2.0 * PI * 5.0 * t).sin();
                let ph = 400.0 * (1.0 - (2.0 * PI * 5.0 * t).cos()) / (2.0 * PI * 5.0);
                let x = ((2.0 * PI * ph * 3.0).sin() * 0.4 + r.next() * 0.2) * sp.abs() * (1.0 - t / 0.6);
                (x, x)
            }),
        ),
        _ => return None,
    };
    let mut f = f;
    let n = (secs * s) as usize;
    let mut samples = Vec::with_capacity(n * 2);
    for i in 0..n {
        let (l, r) = f(i as f64 / s, &mut rng);
        samples.push(l as f32);
        samples.push(r as f32);
    }
    Some(Arc::new(TrackBuf { track_id: 0, samples: Arc::new(samples), sr, bpm: 0.0, first_beat: 0.0 }))
}

/// One slot as the engine plays it.
pub struct Voice {
    pub buf: Option<Arc<TrackBuf>>,
    pub gain: f32,
    pub looped: bool,
    pub sync: bool,
    pub playing: bool,
    pub pos: f64,
    /// Waiting to start at this master beat.
    pub at_beat: Option<f64>,
    /// Fading out (stop) — gain multiplier ramps to 0.
    pub fade: f32,
    pub stopping: bool,
    /// Frames of silence before it starts (to land on the exact beat inside a chunk).
    pub delay: usize,
}

impl Default for Voice {
    fn default() -> Self {
        Voice { buf: None, gain: 1.0, looped: false, sync: true, playing: false, pos: 0.0, at_beat: None, fade: 1.0, stopping: false, delay: 0 }
    }
}

impl Voice {
    /// Add this voice into `out` (interleaved stereo, n frames). `rate` = playback speed (loops
    /// follow the mix tempo), `sr` = output rate.
    pub fn mix(&mut self, out: &mut [f32], n: usize, sr: f64, rate: f64) {
        if !self.playing {
            return;
        }
        let Some(b) = self.buf.as_ref() else {
            self.playing = false;
            return;
        };
        let len = (b.samples.len() / 2) as f64;
        let step = b.sr as f64 / sr * rate;
        let fstep = 1.0 / (0.01 * sr as f32);
        let i0 = self.delay.min(n);
        self.delay -= i0;
        for i in i0..n {
            if self.pos >= len - 1.0 {
                if self.looped && len > 2.0 {
                    self.pos -= len - 1.0;
                } else {
                    self.playing = false;
                    break;
                }
            }
            if self.stopping {
                self.fade -= fstep;
                if self.fade <= 0.0 {
                    self.playing = false;
                    self.stopping = false;
                    self.fade = 1.0;
                    break;
                }
            }
            let k = self.pos as usize;
            let t = (self.pos - k as f64) as f32;
            let g = self.gain * self.fade;
            for c in 0..2 {
                let a = b.samples[k * 2 + c];
                let bb = b.samples[(k + 1) * 2 + c];
                out[2 * i + c] += (a + (bb - a) * t) * g;
            }
            self.pos += step;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_renders_and_stays_in_range() {
        for n in BUILTINS {
            let b = synth(n, 48000).unwrap_or_else(|| panic!("{n} missing"));
            let peak = b.samples.iter().fold(0f32, |m, x| m.max(x.abs()));
            let rms = (b.samples.iter().map(|x| x * x).sum::<f32>() / b.samples.len() as f32).sqrt();
            assert!(peak <= 1.0 && peak > 0.05, "{n}: peak {peak}");
            assert!(rms > 0.005, "{n}: silent");
            assert!(b.samples.iter().all(|x| x.is_finite()));
        }
    }

    #[test]
    fn a_voice_plays_once_or_loops() {
        let b = synth("Kick", 48000).unwrap();
        let len = b.samples.len() / 2;
        let mut v = Voice { buf: Some(b), gain: 1.0, playing: true, ..Default::default() };
        let mut out = vec![0f32; 2 * 48000];
        v.mix(&mut out, 48000, 48000.0, 1.0);
        assert!(!v.playing, "one-shot ended");
        assert!(out[..len * 2].iter().any(|x| x.abs() > 0.3) && out[len * 2 + 2..].iter().all(|x| *x == 0.0));
        v.looped = true;
        v.playing = true;
        v.pos = 0.0;
        let mut out = vec![0f32; 2 * 48000];
        v.mix(&mut out, 48000, 48000.0, 1.0);
        assert!(v.playing, "loop keeps going");
        assert!(out[len * 2 + 200..len * 2 + 4000].iter().any(|x| x.abs() > 0.3), "second pass");
    }
}


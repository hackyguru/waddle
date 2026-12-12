//! Beat FX: one effect per deck, in time with the deck's beat grid (like a DJ mixer's beat FX).
//!
//! Runs on the deck's post-fader signal. Echo / delay / ping pong / spiral / reverb are sends:
//! when the effect (or the fader) goes off, their tail keeps ringing out — an echo out.
//! Flanger / phaser / trans / roll change the sound itself while they're on.
//! Everything here is allocated up front; `process` never allocates.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FxKind {
    #[default]
    Echo,
    Delay,
    PingPong,
    Spiral,
    Reverb,
    Flanger,
    Phaser,
    Trans,
    Roll,
}

impl FxKind {
    pub const ALL: [FxKind; 9] =
        [FxKind::Echo, FxKind::Delay, FxKind::PingPong, FxKind::Spiral, FxKind::Reverb, FxKind::Flanger, FxKind::Phaser, FxKind::Trans, FxKind::Roll];
    pub fn name(self) -> &'static str {
        match self {
            FxKind::Echo => "echo",
            FxKind::Delay => "delay",
            FxKind::PingPong => "ping pong",
            FxKind::Spiral => "spiral",
            FxKind::Reverb => "reverb",
            FxKind::Flanger => "flanger",
            FxKind::Phaser => "phaser",
            FxKind::Trans => "trans",
            FxKind::Roll => "roll",
        }
    }
    /// The beat length it starts with.
    pub fn default_beats(self) -> f32 {
        match self {
            FxKind::Echo | FxKind::PingPong => 0.75,
            FxKind::Delay | FxKind::Spiral => 0.5,
            FxKind::Reverb => 1.0,
            FxKind::Flanger | FxKind::Phaser => 16.0,
            FxKind::Trans => 0.25,
            FxKind::Roll => 0.5,
        }
    }
}

#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct FxStatus {
    pub kind: FxKind,
    pub beats: f32,
    /// Level / depth 0..1.
    pub level: f32,
    pub on: bool,
    /// Seconds until it switches itself off (a timed effect), if any.
    pub off_in: Option<f64>,
}

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}
impl Comb {
    #[inline]
    fn run(&mut self, x: f32, fb: f32, damp: f32) -> f32 {
        let y = self.buf[self.i];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * fb;
        self.i += 1;
        if self.i == self.buf.len() {
            self.i = 0;
        }
        y
    }
}
struct Allpass {
    buf: Vec<f32>,
    i: usize,
}
impl Allpass {
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = x + b * 0.5;
        self.i += 1;
        if self.i == self.buf.len() {
            self.i = 0;
        }
        b - x
    }
}

pub struct Fx {
    pub st: FxStatus,
    sr: f64,
    /// Smoothed "on" (0..1): no clicks switching in / out.
    gate: f32,
    level_s: f32,
    // delays: stereo, up to `dmax` frames
    dl: Vec<f32>,
    dpos: usize,
    dmax: usize,
    delay_s: f32, // smoothed delay time (frames), so changing beats glides
    // reverb
    combs: [Vec<Comb>; 2],
    aps: [Vec<Allpass>; 2],
    // flanger
    fl: Vec<f32>,
    fpos: usize,
    // phaser: 6 stages per channel
    ph_x: [[f32; 6]; 2],
    ph_y: [[f32; 6]; 2],
    ph_fb: [f32; 2],
    // trans
    tr_g: f32,
    // roll
    roll: Vec<f32>,
    roll_len: usize,
    roll_pos: usize,
    roll_state: u8, // 0 idle, 1 waiting for the beat, 2 recording, 3 repeating
    last_beat: f64,
    lp: [f32; 2],
    /// Seconds since it was switched off (its tail has died away after ~30 s).
    idle: f64,
}

impl Fx {
    pub fn new(sr: f64) -> Self {
        let scale = sr / 44100.0;
        let mk = |c: usize| -> (Vec<Comb>, Vec<Allpass>) {
            let off = c * SPREAD;
            (
                COMBS.iter().map(|&n| Comb { buf: vec![0.0; ((n + off) as f64 * scale) as usize + 1], i: 0, store: 0.0 }).collect(),
                ALLPASS.iter().map(|&n| Allpass { buf: vec![0.0; ((n + off) as f64 * scale) as usize + 1], i: 0 }).collect(),
            )
        };
        let (c0, a0) = mk(0);
        let (c1, a1) = mk(1);
        let dmax = (sr * 8.0) as usize;
        Fx {
            st: FxStatus { kind: FxKind::Echo, beats: FxKind::Echo.default_beats(), level: 0.5, on: false, off_in: None },
            sr,
            gate: 0.0,
            level_s: 0.5,
            dl: vec![0.0; dmax * 2],
            dpos: 0,
            dmax,
            delay_s: 0.0,
            combs: [c0, c1],
            aps: [a0, a1],
            fl: vec![0.0; 4096 * 2],
            fpos: 0,
            ph_x: [[0.0; 6]; 2],
            ph_y: [[0.0; 6]; 2],
            ph_fb: [0.0; 2],
            tr_g: 1.0,
            roll: vec![0.0; dmax * 2],
            roll_len: 0,
            roll_pos: 0,
            roll_state: 0,
            last_beat: 0.0,
            lp: [0.0; 2],
            idle: 1e9,
        }
    }

    /// Change the effect. Switching type clears the old one's tail.
    pub fn set(&mut self, kind: FxKind, beats: f32, level: f32, on: bool, off_in: Option<f64>) {
        if kind != self.st.kind {
            self.clear();
        }
        if on && !self.st.on && kind == FxKind::Roll {
            self.roll_state = 1; // starts on the next beat
        }
        if !on {
            self.roll_state = 0;
        }
        self.st = FxStatus { kind, beats: beats.clamp(1.0 / 32.0, 64.0), level: level.clamp(0.0, 1.0), on, off_in: if on { off_in } else { None } };
    }

    fn clear(&mut self) {
        self.dl.fill(0.0);
        for c in self.combs.iter_mut().flatten() {
            c.buf.fill(0.0);
            c.store = 0.0;
        }
        for a in self.aps.iter_mut().flatten() {
            a.buf.fill(0.0);
        }
        self.fl.fill(0.0);
        self.ph_x = [[0.0; 6]; 2];
        self.ph_y = [[0.0; 6]; 2];
        self.ph_fb = [0.0; 2];
        self.roll_state = 0;
        self.gate = 0.0;
        self.delay_s = 0.0;
        self.lp = [0.0; 2];
    }

    /// Something is (still) audible: on, or a tail ringing out.
    pub fn active(&self) -> bool {
        self.st.on || self.idle < 30.0
    }

    /// Process `n` frames in place (interleaved stereo). `beat0` = the deck's beat at the first
    /// frame, `beat_inc` = beats per frame (0 when stopped), `beat_sec` = seconds per beat.
    pub fn process(&mut self, buf: &mut [f32], n: usize, beat0: f64, beat_inc: f64, beat_sec: f64) {
        if let Some(t) = self.st.off_in.as_mut() {
            *t -= n as f64 / self.sr;
            if *t <= 0.0 {
                self.st.on = false;
                self.st.off_in = None;
                self.roll_state = 0;
            }
        }
        let sr = self.sr as f32;
        let on = if self.st.on { 1.0 } else { 0.0 };
        let gstep = 1.0 / (0.004 * sr); // 4 ms
        let level = self.st.level;
        let beats = self.st.beats as f64;
        let len_frames = (beats * beat_sec * self.sr).clamp(16.0, (self.dmax - 1) as f64) as f32;
        if self.delay_s <= 0.0 {
            self.delay_s = len_frames;
        }
        match self.st.kind {
            FxKind::Echo | FxKind::Delay | FxKind::PingPong | FxKind::Spiral => {
                let fb = match self.st.kind {
                    FxKind::Echo => 0.35 + 0.4 * level,
                    FxKind::Delay => 0.12,
                    FxKind::PingPong => 0.35 + 0.35 * level,
                    _ => 0.6 + 0.3 * level, // spiral: long, darkening repeats
                };
                let wet = 0.35 + 0.65 * level;
                let dark = if self.st.kind == FxKind::Spiral { 0.55 } else { 0.25 };
                let dmax = self.dmax;
                for i in 0..n {
                    self.gate += (on - self.gate).clamp(-gstep, gstep);
                    self.level_s += (wet - self.level_s) * 0.001;
                    self.delay_s += (len_frames - self.delay_s) * 0.0005;
                    let d = self.delay_s;
                    let di = d as usize;
                    let fr = d - di as f32;
                    let rd0 = (self.dpos + dmax - di) % dmax;
                    let rd1 = (rd0 + dmax - 1) % dmax;
                    let mut e = [0f32; 2];
                    for c in 0..2 {
                        e[c] = self.dl[rd0 * 2 + c] * (1.0 - fr) + self.dl[rd1 * 2 + c] * fr;
                        // a little darker every repeat
                        self.lp[c] += (e[c] - self.lp[c]) * (1.0 - dark);
                        e[c] = self.lp[c];
                    }
                    let (x0, x1) = (buf[2 * i], buf[2 * i + 1]);
                    let send = self.gate;
                    if self.st.kind == FxKind::PingPong {
                        // mono in on the left, then bouncing left ↔ right
                        let m = 0.5 * (x0 + x1);
                        self.dl[self.dpos * 2] = m * send + e[1] * fb;
                        self.dl[self.dpos * 2 + 1] = e[0] * fb;
                    } else {
                        self.dl[self.dpos * 2] = (x0 * send + e[0] * fb).clamp(-4.0, 4.0);
                        self.dl[self.dpos * 2 + 1] = (x1 * send + e[1] * fb).clamp(-4.0, 4.0);
                    }
                    self.dpos = (self.dpos + 1) % dmax;
                    buf[2 * i] = x0 + e[0] * self.level_s;
                    buf[2 * i + 1] = x1 + e[1] * self.level_s;
                }
            }
            FxKind::Reverb => {
                // beats = decay: ¼ beat = a small room … 16 beats = a huge hall
                let size = ((beats.max(0.25).log2() + 2.0) / 6.0).clamp(0.0, 1.0) as f32;
                let fb = 0.7 + 0.28 * size;
                let damp = 0.35 - 0.2 * size;
                let wet = 0.8 * level + 0.15;
                for i in 0..n {
                    self.gate += (on - self.gate).clamp(-gstep, gstep);
                    let inp = (buf[2 * i] + buf[2 * i + 1]) * 0.015 * self.gate;
                    for c in 0..2 {
                        let mut y = 0.0;
                        for cb in self.combs[c].iter_mut() {
                            y += cb.run(inp, fb, damp);
                        }
                        for ap in self.aps[c].iter_mut() {
                            y = ap.run(y);
                        }
                        buf[2 * i + c] += y * 3.0 * wet;
                    }
                }
            }
            FxKind::Flanger => {
                let len = 4096;
                for i in 0..n {
                    self.gate += (on - self.gate).clamp(-gstep, gstep);
                    let b = beat0 + beat_inc * i as f64;
                    let ph = (b / beats).rem_euclid(1.0) as f32;
                    let tri = 1.0 - (2.0 * ph - 1.0).abs();
                    let d = (0.0005 + 0.0045 * tri) * sr;
                    let di = d as usize;
                    let fr = d - di as f32;
                    for c in 0..2 {
                        let r0 = (self.fpos + len - di) % len;
                        let r1 = (r0 + len - 1) % len;
                        let dv = self.fl[r0 * 2 + c] * (1.0 - fr) + self.fl[r1 * 2 + c] * fr;
                        let x = buf[2 * i + c];
                        self.fl[self.fpos * 2 + c] = x + dv * 0.6 * level;
                        let g = self.gate * (0.4 + 0.6 * level);
                        buf[2 * i + c] = x * (1.0 - 0.3 * g) + dv * 0.7 * g;
                    }
                    self.fpos = (self.fpos + 1) % len;
                }
            }
            FxKind::Phaser => {
                for i in 0..n {
                    self.gate += (on - self.gate).clamp(-gstep, gstep);
                    if self.gate <= 0.0 {
                        continue;
                    }
                    let b = beat0 + beat_inc * i as f64;
                    let ph = (b / beats).rem_euclid(1.0) as f32;
                    let tri = 1.0 - (2.0 * ph - 1.0).abs();
                    let fc = 200.0 * (20.0f32).powf(tri); // 200 Hz … 4 kHz
                    let t = (std::f32::consts::PI * fc / sr).tan();
                    let a = (1.0 - t) / (1.0 + t);
                    for c in 0..2 {
                        let x = buf[2 * i + c];
                        let mut y = x + self.ph_fb[c] * (0.3 + 0.4 * level);
                        for s in 0..6 {
                            let o = a * y + self.ph_x[c][s] - a * self.ph_y[c][s];
                            self.ph_x[c][s] = y;
                            self.ph_y[c][s] = o;
                            y = o;
                        }
                        self.ph_fb[c] = y;
                        let g = self.gate * (0.5 + 0.5 * level);
                        buf[2 * i + c] = x * (1.0 - 0.5 * g) + y * 0.5 * g;
                    }
                }
            }
            FxKind::Trans => {
                let tstep = 1.0 / (0.002 * sr);
                for i in 0..n {
                    self.gate += (on - self.gate).clamp(-gstep, gstep);
                    let b = beat0 + beat_inc * i as f64;
                    let open = if (b / beats).rem_euclid(1.0) < 0.5 { 1.0 } else { 0.0 };
                    self.tr_g += (open - self.tr_g).clamp(-tstep, tstep);
                    let g = 1.0 - self.gate * level.max(0.05) * (1.0 - self.tr_g);
                    buf[2 * i] *= g;
                    buf[2 * i + 1] *= g;
                }
            }
            FxKind::Roll => {
                let fade = (0.002 * sr) as usize;
                for i in 0..n {
                    let b = beat0 + beat_inc * i as f64;
                    let x = [buf[2 * i], buf[2 * i + 1]];
                    match self.roll_state {
                        1 => {
                            // start on the beat grid (the roll's own length, at most a beat)
                            let grid = beats.min(1.0);
                            let crossed = (b / grid).floor() != (self.last_beat / grid).floor();
                            if crossed || beat_inc == 0.0 {
                                self.roll_len = (len_frames as usize).max(64).min(self.dmax - 1);
                                self.roll_pos = 0;
                                self.roll_state = 2;
                            }
                        }
                        _ => {}
                    }
                    self.last_beat = b;
                    let target = if self.roll_state >= 2 { 1.0 } else { 0.0 };
                    self.gate += (target - self.gate).clamp(-gstep, gstep);
                    if self.roll_state == 2 {
                        self.roll[self.roll_pos * 2] = x[0];
                        self.roll[self.roll_pos * 2 + 1] = x[1];
                        self.roll_pos += 1;
                        if self.roll_pos >= self.roll_len {
                            self.roll_pos = 0;
                            self.roll_state = 3;
                        }
                        continue; // the first pass is the song itself
                    }
                    if self.roll_state == 3 || self.gate > 0.0 {
                        let (k, l) = (self.roll_pos, self.roll_len.max(1));
                        // short fades at each repeat's edges: no clicks
                        let edge = k.min(l.saturating_sub(k + 1)) as f32;
                        let env = if self.roll_state == 3 { (edge / fade.max(1) as f32).min(1.0) } else { 1.0 };
                        let w = self.gate * (0.3 + 0.7 * level);
                        for c in 0..2 {
                            let r = self.roll[k * 2 + c] * env;
                            buf[2 * i + c] = x[c] * (1.0 - w) + r * w;
                        }
                        if self.roll_state == 3 {
                            self.roll_pos = (self.roll_pos + 1) % l;
                        }
                    }
                }
            }
        }
        if self.st.on {
            self.idle = 0.0;
        } else {
            self.idle += n as f64 / self.sr;
            if self.idle >= 30.0 {
                self.clear(); // fully rung out: start clean next time
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// 120 BPM, 48 kHz: one beat = 24000 frames.
    fn run(fx: &mut Fx, input: impl Fn(usize) -> f32, frames: usize, beat0: f64) -> Vec<f32> {
        let mut out = vec![];
        let mut k = 0;
        let mut beat = beat0;
        while k < frames {
            let n = 480.min(frames - k);
            let mut b: Vec<f32> = (0..n).flat_map(|i| [input(k + i), input(k + i)]).collect();
            fx.process(&mut b, n, beat, 2.0 / 48000.0, 0.5);
            out.extend(b.chunks(2).map(|c| c[0]));
            k += n;
            beat += n as f64 * 2.0 / 48000.0;
        }
        out
    }

    #[test]
    fn echo_repeats_on_the_beat_and_rings_out() {
        let mut fx = Fx::new(48000.0);
        fx.set(FxKind::Echo, 1.0, 0.5, true, None);
        // one click, then silence; effect switched off straight after (echo out)
        let out = run(&mut fx, |i| if i < 48 { 1.0 } else { 0.0 }, 960, 0.0);
        fx.set(FxKind::Echo, 1.0, 0.5, false, None);
        let rest = run(&mut fx, |_| 0.0, 48000 * 2, 0.0);
        let all: Vec<f32> = out.into_iter().chain(rest).collect();
        // the repeat lands one beat later
        let peak = (20000..30000).max_by(|&a, &b| all[a].abs().total_cmp(&all[b].abs())).unwrap();
        assert!((peak as i64 - 24000).abs() < 100, "first echo at {peak}");
        assert!(all[24000..24200].iter().any(|v| v.abs() > 0.05));
        assert!(all[48000..48200].iter().any(|v| v.abs() > 0.01), "second repeat");
    }

    #[test]
    fn trans_chops_on_the_grid() {
        let mut fx = Fx::new(48000.0);
        fx.set(FxKind::Trans, 0.5, 1.0, true, None);
        let out = run(&mut fx, |_| 0.5, 48000, 0.0);
        // ½ beat cycles: open for the first ¼ beat (6000 frames), shut for the next
        assert!(rms(&out[1000..5000]) > 0.45);
        assert!(rms(&out[7000..11000]) < 0.05);
        assert!(rms(&out[13000..17000]) > 0.45);
    }

    #[test]
    fn roll_repeats_a_slice_then_lets_go() {
        let mut fx = Fx::new(48000.0);
        fx.set(FxKind::Roll, 0.5, 1.0, true, None);
        // a ramp: a repeat shows up as the ramp going back
        let out = run(&mut fx, |i| (i % 48000) as f32 / 48000.0, 48000, 0.1);
        // starts on the next half beat (beat 0.5 = 9600 frames in), records 12000 frames, repeats
        let a = out[9600 + 12000 + 3000];
        let b = out[9600 + 3000];
        assert!((a - b).abs() < 0.01, "repeats the slice: {a} vs {b}");
        fx.set(FxKind::Roll, 0.5, 1.0, false, None);
        let after = run(&mut fx, |i| (i % 48000) as f32 / 48000.0, 4800, 0.0);
        assert!((after[4000] - 4000.0 / 48000.0).abs() < 0.01, "back to the song");
    }

    #[test]
    fn reverb_and_timed_off() {
        let mut fx = Fx::new(48000.0);
        fx.set(FxKind::Reverb, 4.0, 0.7, true, Some(0.5));
        run(&mut fx, |i| if i < 480 { 1.0 } else { 0.0 }, 4800, 0.0);
        let tail = run(&mut fx, |_| 0.0, 24000, 0.0);
        assert!(rms(&tail[..4800]) > 1e-4, "reverb tail");
        assert!(!fx.st.on, "switched itself off after 0.5 s");
        for k in FxKind::ALL {
            let mut fx = Fx::new(48000.0);
            fx.set(k, k.default_beats(), 1.0, true, None);
            let o = run(&mut fx, |i| ((i as f32) * 0.05).sin() * 0.5, 48000, 0.0);
            assert!(o.iter().all(|v| v.is_finite() && v.abs() < 4.0), "{k:?} stays sane");
        }
    }
}

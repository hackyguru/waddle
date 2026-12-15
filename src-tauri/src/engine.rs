//! Real-time audio engine: two decks → 3-band EQ → filter → echo → channel fader → crossfader.
//!
//! Transitions are compiled ahead of time (see `automix`) into beat-based automation lanes and
//! executed *inside the audio callback*, so the incoming track starts sample-accurately on the
//! outgoing track's beat grid no matter how slow the AI is.

use std::sync::Arc;

use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::{bounded, Receiver, Sender};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

const CHUNK: usize = 64;

pub struct TrackBuf {
    pub track_id: i64,
    /// Interleaved stereo (shared: a beat-grid edit makes a new TrackBuf over the same audio).
    pub samples: Arc<Vec<f32>>,
    pub sr: u32,
    pub bpm: f64,
    pub first_beat: f64,
}

impl TrackBuf {
    fn frames(&self) -> usize {
        self.samples.len() / 2
    }
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.sr as f64
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Param {
    Volume,
    EqLow,
    EqMid,
    EqHigh,
    /// -1 (low-pass closed) .. 0 (off) .. 1 (high-pass closed)
    Filter,
    /// Echo send 0..1 (beat-synced, post-fader tail keeps ringing after the deck stops)
    Echo,
    /// Playback speed multiplier 0..1 (1 = normal). Ramping to 0 = vinyl brake.
    Speed,
}

impl Param {
    pub fn default_value(self) -> f32 {
        match self {
            Param::Filter | Param::Echo => 0.0,
            _ => 1.0,
        }
    }
    pub const ALL: [Param; 7] = [Param::Volume, Param::EqLow, Param::EqMid, Param::EqHigh, Param::Filter, Param::Echo, Param::Speed];
}

#[derive(Clone, Debug)]
pub struct Lane {
    pub deck: usize,
    pub param: Param,
    /// (beat offset from transition start, value), sorted by beat.
    pub points: Vec<(f64, f32)>,
}

impl Lane {
    pub fn value_at(&self, beat: f64) -> f32 {
        let p = &self.points;
        if p.is_empty() {
            return self.param.default_value();
        }
        if beat <= p[0].0 {
            return p[0].1;
        }
        for w in p.windows(2) {
            if beat < w[1].0 {
                let span = w[1].0 - w[0].0;
                if span <= 0.0 {
                    return w[1].1;
                }
                let f = ((beat - w[0].0) / span) as f32;
                return w[0].1 + (w[1].1 - w[0].1) * f;
            }
        }
        p[p.len() - 1].1
    }
}

#[derive(Clone, Debug)]
pub struct CompiledTransition {
    pub id: u64,
    pub from_deck: usize,
    pub to_deck: usize,
    /// Beat index on the outgoing deck's grid at which the incoming deck starts.
    pub trigger_beat: f64,
    /// Incoming track position (seconds) at the trigger.
    pub to_start_sec: f64,
    pub to_rate: f64,
    pub length_beats: f64,
    pub lanes: Vec<Lane>,
    pub style: String,
    /// The incoming deck is already playing (e.g. a lyric loop over the other deck): keep it
    /// playing where it is; when the mix starts it lets go of its loop and its vocals + music
    /// both come back, so it carries on as the main song.
    pub keep_in: bool,
    /// Beat FX the transition switches on / off by itself (e.g. an echo on the outgoing
    /// track as it leaves), at beats from the transition start.
    pub fx: Vec<FxEvent>,
    /// Beat-matched: the incoming rate follows the outgoing tempo at the moment it fires
    /// (`to_rate` was worked out for `master_bpm`).
    pub synced: bool,
    pub master_bpm: f64,
    /// Vocals / music automation (deck, part 0 = vocals / 1 = music): multiplies the deck's
    /// own VOCALS / MUSIC setting while the mix runs; the setting is restored afterwards.
    pub stem_lanes: Vec<(usize, usize, Lane)>,
    /// Both decks' VOCALS / MUSIC settings when the mix started.
    pub saved_stems: [[f32; 2]; 2],
    /// KEY SHIFT for the incoming track (semitones) so the two keys fit.
    pub to_semis: f32,
    /// Hook loop: at this beat of the mix the outgoing deck loops [start, end) seconds
    /// (a 2-bar vocal phrase) until the mix ends.
    pub out_loop: Option<(f64, f64, f64)>,
    /// The hook loop has started (so it's the mix's, not a loop the DJ set).
    pub hook_on: bool,
}

#[derive(Clone, Debug)]
pub struct FxEvent {
    /// Beats from the transition start.
    pub beat: f64,
    pub deck: usize,
    pub kind: crate::fx::FxKind,
    pub beats: f32,
    pub level: f32,
    pub on: bool,
    pub done: bool,
}

/// One entry of a deck's own play queue: a whole track or a bar-aligned segment of one.
/// The engine starts it by itself when the current item ends (crossfading on the same deck),
/// beat-matched to whatever else is playing.
pub struct DeckItem {
    pub uid: u64,
    pub buf: Arc<TrackBuf>,
    /// Segment start, seconds, on a downbeat.
    pub start_sec: f64,
    /// Segment end, seconds, on a downbeat.
    pub end_sec: f64,
    /// A chosen segment stops (fades out) at its end; a whole track may play past its last full bar.
    pub segment: bool,
    /// Crossfade length in beats.
    pub fade_beats: f64,
    /// Max tempo change (fraction) allowed to beat-match it to the other deck.
    pub sync_range: f64,
    /// Its separated (vocals, music), when ready: it starts already split if the deck has
    /// vocals or music turned off.
    pub stems: Option<(Arc<TrackBuf>, Arc<TrackBuf>)>,
}

pub enum Cmd {
    Load { deck: usize, buf: Arc<TrackBuf>, pos_sec: f64 },
    /// The item to play after the current one on this deck (None clears it).
    SetNext { deck: usize, item: Option<Box<DeckItem>> },
    /// The play region of what's loaded now (whole track or segment): used by repeat and the queue.
    SetRegion { deck: usize, uid: u64, start_sec: f64, end_sec: f64, segment: bool, fade_beats: f64 },
    /// Loop the current item (segment or whole track) seamlessly.
    SetRepeat { deck: usize, on: bool },
    /// Fades on every repeat of a loop, in beats (0 = a hard cut). A deck keeps them.
    SetLoopFade { deck: usize, fade_in: f32, fade_out: f32 },
    /// Blend into the deck's next item right now (beat-aligned), over at most `fade_beats`.
    SkipNext { deck: usize, fade_beats: f64 },
    /// PLAY that comes in "at the right time": if the other deck is playing, start on its next
    /// bar, beat-matched (within sync_range); otherwise start right away.
    /// `phrase_bars`: start on the next multiple of this many bars (1 = next bar).
    PlaySynced { deck: usize, sync_range: f64, phrase_bars: f64 },
    Unload(usize),
    Play(usize),
    Pause(usize),
    Seek { deck: usize, sec: f64 },
    SetRate { deck: usize, rate: f64 },
    SetParam { deck: usize, param: Param, value: f32 },
    SetCrossfader(f32),
    SetMaster(usize),
    Arm(Box<CompiledTransition>),
    CancelTransition,
    /// Fire the armed transition at the next bar, optionally shortening it.
    TriggerSoon { length_beats: Option<f64> },
    /// Relative seek (jog scratch / search), seconds of track time.
    SeekBy { deck: usize, sec: f64 },
    /// Temporary pitch bend (jog nudge); decays on its own.
    Bend { deck: usize, amount: f64 },
    /// Match tempo and beat phase to the other playing deck.
    Sync { deck: usize },
    /// Headphone cue (PFL) per deck.
    SetCue { deck: usize, on: bool },
    /// 0 = cue only, 1 = master only in the headphones.
    SetCueMix(f32),
    SetLimiter(bool),
    /// Separated vocals + instrumental of the track on the deck (time-aligned with it).
    /// `valid`: the stretches (seconds) separated so far while it's still being separated
    /// (empty = all of it); elsewhere the original plays.
    SetStems { deck: usize, track_id: i64, vocals: Arc<TrackBuf>, music: Arc<TrackBuf>, valid: Vec<[f64; 2]> },
    /// How much of the vocals / the music (everything else) to hear, 0..1 (ramped).
    SetStemMix { deck: usize, vocals: f32, music: f32 },
    // ---- performance (rekordbox-style deck controls)
    /// Auto loop of `beats` from the current beat (quantized: from the beat at or before the
    /// playhead). Same length again = loop off.
    AutoLoop { deck: usize, beats: f64, quantize: bool },
    /// Mark the loop start here.
    LoopIn { deck: usize, quantize: bool },
    /// Close the loop here (after LOOP IN) and start looping.
    LoopOut { deck: usize, quantize: bool },
    /// Loop off (leave it, the playhead carries on) / back on (jumps to its start if outside).
    Reloop { deck: usize },
    /// Halve (0.5) or double (2) the loop.
    LoopResize { deck: usize, factor: f64 },
    /// Move the loop (and the playhead with it) by beats.
    LoopMove { deck: usize, beats: f64 },
    /// Set the manual loop exactly (seconds) and turn it on (dragged edges).
    SetManualLoop { deck: usize, start_sec: f64, end_sec: f64 },
    /// Jump forward / back by beats (a loop moves with it).
    BeatJump { deck: usize, beats: f64 },
    /// Play backwards.
    SetReverse { deck: usize, on: bool },
    /// Reverse while held; on release it carries on where it would have been (always slips).
    Censor { deck: usize, on: bool },
    /// Slip: loops, reverse and scratches play over a silent "real" playhead; when they end the
    /// deck carries on where it would have been.
    SetSlip { deck: usize, on: bool },
    /// Key lock (master tempo): tempo changes keep the song's key.
    SetKeyLock { deck: usize, on: bool },
    /// Transpose the deck by semitones (KEY SHIFT), tempo unchanged. 0 = off.
    SetKeyShift { deck: usize, semis: f32 },
    /// Beat FX: the effect, its length in beats, level 0..1, on/off; `off_after_sec` = switch
    /// itself off then (a timed effect, e.g. an echo out over the last bar).
    /// `at_beat`: wait for this beat of the deck (quantized start); None = now.
    /// The loaded track's beat grid was edited: same audio, new grid; nothing moves.
    SetGrid { deck: usize, track_id: i64, bpm: f64, first_beat: f64 },
    /// Sampler slot contents (None = empty).
    SamplerSet { slot: usize, buf: Option<Arc<TrackBuf>>, gain: f32, looped: bool, sync: bool },
    /// Press a sampler pad: starts it (on the next beat if synced); a playing loop stops.
    SamplerPlay { slot: usize },
    SamplerStop { slot: usize },
    /// A slot's settings, keeping its sound.
    SamplerParams { slot: usize, gain: f32, looped: bool, sync: bool },
    SamplerVolume(f32),
    /// Start (Some) or stop (None) recording the master output.
    Record(Option<Box<crate::recorder::RecTap>>),
    /// The master output to a live encoder (None = off air). One each for CAST_RADIO and CAST_STREAM.
    Broadcast(usize, Option<Box<crate::recorder::RecTap>>),
    SetFx { deck: usize, kind: crate::fx::FxKind, beats: f32, level: f32, on: bool, off_after_sec: Option<f64>, at_beat: Option<f64> },
    /// Stems for the deck's queued next item (`uid`), separated after it was queued.
    SetNextStems { deck: usize, uid: u64, vocals: Arc<TrackBuf>, music: Arc<TrackBuf> },
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct DeckStatus {
    pub track_id: Option<i64>,
    pub playing: bool,
    pub pos: f64,
    pub duration: f64,
    pub rate: f64,
    pub bpm: f64,
    pub beat: f64,
    pub ended: bool,
    pub volume: f32,
    pub eq_low: f32,
    pub eq_mid: f32,
    pub eq_high: f32,
    pub filter: f32,
    pub echo: f32,
    pub level: f32,
    pub cue: bool,
    /// Deck-queue item playing now (0 = a plain load).
    pub item: u64,
    /// Deck-queue item the engine holds as "next" (decoded and ready).
    pub next_item: Option<u64>,
    pub repeat: bool,
    /// Loop fades in / out, in beats.
    pub loop_fade: [f32; 2],
    /// Play region (seconds) of the current item.
    pub region: Option<[f64; 2]>,
    pub segment: bool,
    /// Crossfading between two items on this deck.
    pub xfading: bool,
    /// PLAY pressed: waiting for the other deck's next bar.
    pub starting: bool,
    /// The other deck's beat it will start on.
    pub start_beat: Option<f64>,
    /// Separated stems are loaded for this track (the vocals / music toggles work instantly).
    pub stems: bool,
    /// Vocals and music levels asked for (1 = on). A deck keeps them from song to song.
    pub stem_mix: [f32; 2],
    /// The queued next item already carries its stems.
    pub next_stems: bool,
    /// Manual loop (seconds) and whether it's looping; a LOOP IN waiting for its OUT.
    pub mloop: Option<[f64; 2]>,
    pub mloop_on: bool,
    pub loop_in: Option<f64>,
    pub reverse: bool,
    pub censor: bool,
    pub slip: bool,
    /// Where the deck will carry on when the slip ends (seconds).
    pub slip_pos: Option<f64>,
    pub keylock: bool,
    pub semis: f32,
    pub fx: crate::fx::FxStatus,
    /// An effect change is waiting for its beat.
    pub fx_pending: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct TransitionStatus {
    pub id: u64,
    pub state: String,
    pub from_deck: usize,
    pub to_deck: usize,
    pub style: String,
    pub trigger_beat: f64,
    pub length_beats: f64,
    pub progress: f64,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct EngineStatus {
    pub decks: [DeckStatus; 2],
    pub crossfader: f32,
    pub master: usize,
    pub transition: Option<TransitionStatus>,
    pub last_done_transition: u64,
    /// The last transition a human called off mid-mix.
    pub last_aborted_transition: u64,
    pub sample_rate: u32,
    pub master_level: f32,
    pub output: String,
    pub channels: usize,
    pub buffer_size: Option<u32>,
    pub master_out: [usize; 2],
    pub cue_out: Option<[usize; 2]>,
    pub cue_mix: f32,
    pub limiter: bool,
    pub audio_error: Option<String>,
    pub recording: bool,
    /// Sampler slots: 0 empty, 1 loaded, 2 playing, 3 waiting for its beat.
    pub sampler: [u8; 16],
    pub sampler_vol: f32,
    /// Frames the recorder lost (the disk couldn't keep up).
    pub rec_dropped: u64,
}

// ---------------------------------------------------------------- DSP

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
}

impl Biquad {
    fn set(&mut self, kind: u8, fc: f64, q: f64, sr: f64) {
        let w0 = 2.0 * std::f64::consts::PI * (fc / sr).min(0.49);
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        let (b0, b1, b2) = match kind {
            0 => ((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0),
            1 => ((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0),
            _ => (1.0 - alpha, -2.0 * c, 1.0 + alpha), // allpass
        };
        self.b0 = (b0 / a0) as f32;
        self.b1 = (b1 / a0) as f32;
        self.b2 = (b2 / a0) as f32;
        self.a1 = (-2.0 * c / a0) as f32;
        self.a2 = ((1.0 - alpha) / a0) as f32;
    }
    #[inline]
    fn run(&mut self, ch: usize, x: f32) -> f32 {
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        y
    }
}

/// 3-band DJ EQ as a Linkwitz-Riley (24 dB/oct) crossover: the bands sum back to a flat
/// magnitude, and a kill is a real kill (a subtractive split leaks the bass it should cut).
#[derive(Clone, Copy, Default)]
struct Eq3 {
    lo: [Biquad; 2],
    rest: [Biquad; 2],
    mid: [Biquad; 2],
    hi: [Biquad; 2],
    /// the low band through the mid/high crossover's allpass, so all bands stay in phase
    lo_ap: Biquad,
}

impl Eq3 {
    const LO_HZ: f64 = 200.0;
    const HI_HZ: f64 = 2500.0;
    fn set(&mut self, sr: f64) {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        for b in &mut self.lo {
            b.set(0, Self::LO_HZ, q, sr);
        }
        for b in &mut self.rest {
            b.set(1, Self::LO_HZ, q, sr);
        }
        for b in &mut self.mid {
            b.set(0, Self::HI_HZ, q, sr);
        }
        for b in &mut self.hi {
            b.set(1, Self::HI_HZ, q, sr);
        }
        self.lo_ap.set(2, Self::HI_HZ, q, sr);
    }
    #[inline]
    fn run(&mut self, ch: usize, x: f32) -> (f32, f32, f32) {
        let cascade = |b: &mut [Biquad; 2], x: f32| {
            let y = b[0].run(ch, x);
            b[1].run(ch, y)
        };
        let lo = cascade(&mut self.lo, x);
        let lo = self.lo_ap.run(ch, lo);
        let rest = cascade(&mut self.rest, x);
        let mid = cascade(&mut self.mid, rest);
        let hi = cascade(&mut self.hi, rest);
        (lo, mid, hi)
    }
}

#[derive(Clone, Copy)]
struct Region {
    /// Frames (track sample rate).
    start: f64,
    end: f64,
    segment: bool,
    fade_beats: f64,
}

/// The outgoing item while a deck crossfades into its next queue item.
/// Gain on a looping deck at `pos` (frames): rises over `fade[0]` beats from the loop start and
/// falls over `fade[1]` beats to its end (equal-power curves). Fades longer than the loop are
/// shortened to fit it.
fn loop_fade_gain(pos: f64, start: f64, end: f64, fade: [f32; 2], beat_frames: f64) -> f32 {
    let len = (end - start).max(1.0);
    let (mut fi, mut fo) = (fade[0] as f64 * beat_frames, fade[1] as f64 * beat_frames);
    if fi + fo > len {
        let k = len / (fi + fo);
        fi *= k;
        fo *= k;
    }
    let curve = |x: f64| (x.clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_2).sin();
    let gi = if fi > 0.0 { curve((pos - start) / fi) } else { 1.0 };
    let go = if fo > 0.0 { curve((end - pos) / fo) } else { 1.0 };
    (gi * go) as f32
}

struct Tail {
    buf: Arc<TrackBuf>,
    pos: f64,
    rate: f64,
    /// The outgoing song's (vocals, music), its separated ranges (empty = all) and the
    /// vocals / music levels it was playing at: it fades out sounding the way it played.
    stems: Option<(Arc<TrackBuf>, Arc<TrackBuf>)>,
    stem_valid: Vec<[f64; 2]>,
    stem_gain: [f32; 2],
}

impl Tail {
    /// Its audio goes to the garbage thread (no freeing on the audio thread).
    fn trash(self, g: &Sender<Arc<TrackBuf>>) {
        let _ = g.try_send(self.buf);
        if let Some((v, m)) = self.stems {
            let _ = g.try_send(v);
            let _ = g.try_send(m);
        }
    }

    fn sample(&self) -> (f32, f32) {
        if let Some((sv, sm)) = &self.stems {
            let t = self.pos / self.buf.sr as f64;
            if self.stem_gain != [1.0; 2] && (self.stem_valid.is_empty() || self.stem_valid.iter().any(|r| t >= r[0] && t < r[1])) {
                let sp = self.pos * (sv.sr as f64 / self.buf.sr as f64);
                let (vl, vr) = Deck::sample(sv, sp);
                let (ml, mr) = Deck::sample(sm, sp);
                let [gv, gm] = self.stem_gain;
                return (vl * gv + ml * gm, vr * gv + mr * gm);
            }
        }
        Deck::sample(&self.buf, self.pos)
    }
}

struct Xf {
    /// Output frames elapsed / total.
    pos: f64,
    len: f64,
    /// Fade the main voice in (false = it plays at full level).
    fade_in: bool,
}

struct Deck {
    buf: Option<Arc<TrackBuf>>,
    region: Option<Region>,
    item: u64,
    repeat: bool,
    loop_fade: [f32; 2],
    next: Option<Box<DeckItem>>,
    tail: Option<Tail>,
    xf: Option<Xf>,
    /// (other deck's beat to start on, sync range)
    pending_start: Option<(f64, f64)>,
    pos: f64,
    playing: bool,
    ended: bool,
    rate: f64,
    params: [f32; 7],
    smoothed: [f32; 7],
    eq: Eq3,
    filt: Biquad,
    filt_value: f32,
    delay: Vec<f32>,
    delay_pos: usize,
    level: f32,
    cue: bool,
    bend: f64,
    /// (vocals, music) of the loaded track, if separated.
    stems: Option<(Arc<TrackBuf>, Arc<TrackBuf>)>,
    stem_valid: Vec<[f64; 2]>,
    stem_target: [f32; 2],
    stem_gain: [f32; 2],
    // ---- performance
    /// Manual loop [start, end) in frames; looping while `mloop_on`.
    mloop: Option<[f64; 2]>,
    mloop_on: bool,
    loop_in: Option<f64>,
    reverse: bool,
    censor: bool,
    slip: bool,
    /// The silent "real" playhead while slipping (frames).
    shadow: Option<f64>,
    keylock: bool,
    /// KEY SHIFT in semitones (played through the key-lock stretcher).
    semis: f32,
    kl: Option<KeyLock>,
    /// One chunk of the deck's voice, interleaved (pre-allocated).
    vbuf: Vec<f32>,
    /// Beat FX (post-fader; echo / reverb tails ring on after it's off).
    fx: crate::fx::Fx,
    /// An effect change waiting for its beat: (beat, kind, beats, level, on, off_after_sec).
    fx_at: Option<(f64, crate::fx::FxKind, f32, f32, bool, Option<f64>)>,
}

/// Real-time time-stretch for key lock. The read head runs ahead of the playhead by the
/// stretcher's latency so what you hear lines up exactly with `pos` (stays on the beat).
struct KeyLock {
    st: signalsmith_stretch::Stretch,
    /// Next source frame to feed.
    cursor: f64,
    acc: f64,
    on: bool,
    /// Where the playhead should be at the next chunk (anything else = it was moved: re-prime).
    expect: f64,
    input: Vec<f32>,
    /// Transpose currently set on the stretcher.
    semis: f32,
}

impl KeyLock {
    fn new(sr: f64) -> Self {
        let st = signalsmith_stretch::Stretch::preset_default(2, sr as u32);
        KeyLock { st, cursor: 0.0, acc: 0.0, on: false, expect: -1.0, input: vec![0.0; 2 * 16384], semis: 0.0 }
    }
}

impl Deck {
    fn new(sr: f64) -> Self {
        let mut d = Deck {
            buf: None,
            region: None,
            item: 0,
            repeat: false,
            loop_fade: [0.0; 2],
            next: None,
            tail: None,
            xf: None,
            pending_start: None,
            stems: None,
            stem_valid: Vec::new(),
            stem_target: [1.0; 2],
            stem_gain: [1.0; 2],
            pos: 0.0,
            playing: false,
            ended: false,
            rate: 1.0,
            params: Param::ALL.map(|p| p.default_value()),
            smoothed: Param::ALL.map(|p| p.default_value()),
            eq: Eq3::default(),
            filt: Biquad::default(),
            filt_value: 0.0,
            delay: vec![0.0; (sr as usize) * 2 * 3],
            delay_pos: 0,
            level: 0.0,
            cue: false,
            bend: 0.0,
            mloop: None,
            mloop_on: false,
            loop_in: None,
            reverse: false,
            censor: false,
            slip: false,
            shadow: None,
            keylock: false,
            semis: 0.0,
            kl: Some(KeyLock::new(sr)),
            vbuf: vec![0.0; 2 * 8192],
            fx: crate::fx::Fx::new(sr),
            fx_at: None,
        };
        d.eq.set(sr);
        d
    }

    fn reset_params(&mut self) {
        self.params = Param::ALL.map(|p| p.default_value());
    }

    fn set_sample_rate(&mut self, sr: f64) {
        self.eq.set(sr);
        self.filt_value = f32::NAN; // force filter recompute
        self.delay = vec![0.0; (sr as usize) * 2 * 3];
        self.delay_pos = 0;
        self.kl = Some(KeyLock::new(sr));
        let st = self.fx.st;
        self.fx = crate::fx::Fx::new(sr);
        self.fx.set(st.kind, st.beats, st.level, false, None);
    }

    /// Frames per beat of the loaded track.
    fn beat_frames(&self) -> f64 {
        self.buf.as_ref().map(|b| b.sr as f64 * 60.0 / b.bpm.max(1.0)).unwrap_or(24000.0)
    }

    /// The beat-grid position at or before / nearest to `p` (frames).
    fn grid(&self, p: f64, nearest: bool) -> f64 {
        let Some(b) = &self.buf else { return p };
        let bf = self.beat_frames();
        let fb = b.first_beat * b.sr as f64;
        let k = (p - fb) / bf;
        fb + if nearest { k.round() } else { (k + 1e-6).floor() } * bf
    }

    /// A new song: loops, reverse and slips belong to the old one (key lock and slip stay on).
    fn clear_performance(&mut self) {
        self.mloop = None;
        self.mloop_on = false;
        self.loop_in = None;
        self.shadow = None;
        self.reverse = false;
        self.censor = false;
    }

    /// Playing backwards now (reverse or censor held).
    fn backwards(&self) -> bool {
        self.reverse || self.censor
    }

    /// A slip performance is going (loop, reverse, censor): the shadow playhead runs on.
    fn performing(&self) -> bool {
        self.mloop_on || self.backwards()
    }

    /// Start / end a slip performance.
    fn slip_update(&mut self) {
        if (self.slip || self.censor) && self.performing() {
            if self.shadow.is_none() {
                self.shadow = Some(self.pos);
            }
        } else if let Some(sh) = self.shadow.take() {
            self.pos = sh; // the performance ended: carry on where it would have been
        }
    }

    /// Where the head at `p` really is, after loops and the play region: None = past the end.
    fn wrap(&self, p: f64, fwd: bool) -> Option<f64> {
        let b = self.buf.as_ref()?;
        let mut p = p;
        if self.mloop_on {
            if let Some([s, e]) = self.mloop {
                let len = e - s;
                if len > 1.0 {
                    if fwd && p >= e {
                        p = s + (p - e) % len;
                    } else if !fwd && p < s {
                        p = e - (s - p) % len;
                    }
                }
            }
        } else if let Some(rg) = self.region {
            if fwd && p >= rg.end {
                if self.repeat && rg.end > rg.start {
                    p = rg.start + (p - rg.end) % (rg.end - rg.start);
                } else if rg.segment {
                    return None;
                }
            }
        }
        if p >= b.frames() as f64 || p < 0.0 {
            return None;
        }
        Some(p)
    }

    /// The deck's sound at `p`: the song, or its vocals / music mix, with loop fades.
    #[inline]
    fn voice_at(&self, b: &TrackBuf, p: f64, use_stems: bool, gv: f32, gm: f32) -> (f32, f32) {
        let (mut l, mut r) = match (&self.stems, use_stems) {
            (Some((sv, sm)), true) => {
                // stems may be at another sample rate than the original (Demucs: 44.1 kHz)
                let sp = p * (sv.sr as f64 / b.sr as f64);
                let (vl, vr) = Self::sample(sv, sp);
                let (ml, mr) = Self::sample(sm, sp);
                (vl * gv + ml * gm, vr * gv + mr * gm)
            }
            _ => Self::sample(b, p),
        };

        if self.loop_fade != [0.0; 2] {
            let lp = if self.mloop_on { self.mloop } else if self.repeat { self.region.map(|r| [r.start, r.end]) } else { None };
            if let Some([s, e]) = lp {
                let g = loop_fade_gain(p, s, e, self.loop_fade, b.sr as f64 * 60.0 / b.bpm.max(1.0));
                l *= g;
                r *= g;
            }
        }
        (l, r)
    }

    fn beat(&self) -> f64 {
        match &self.buf {
            Some(b) => (self.pos / b.sr as f64 - b.first_beat) * b.bpm / 60.0,
            None => 0.0,
        }
    }

    fn eff_bpm(&self) -> f64 {
        self.buf.as_ref().map(|b| b.bpm * self.rate).unwrap_or(0.0)
    }

    #[inline]
    fn sample(buf: &TrackBuf, pos: f64) -> (f32, f32) {
        // 4-point Hermite interpolation
        let i = pos.floor() as isize;
        let t = (pos - i as f64) as f32;
        let n = buf.frames() as isize;
        let get = |k: isize| -> (f32, f32) {
            if k < 0 || k >= n {
                (0.0, 0.0)
            } else {
                let k = k as usize * 2;
                (buf.samples[k], buf.samples[k + 1])
            }
        };
        let (xm1, x0, x1, x2) = (get(i - 1), get(i), get(i + 1), get(i + 2));
        let h = |a: f32, b: f32, c: f32, d: f32| {
            let c0 = b;
            let c1 = 0.5 * (c - a);
            let c2 = a - 2.5 * b + 2.0 * c - 0.5 * d;
            let c3 = 0.5 * (d - a) + 1.5 * (b - c);
            ((c3 * t + c2) * t + c1) * t + c0
        };
        (h(xm1.0, x0.0, x1.0, x2.0), h(xm1.1, x0.1, x1.1, x2.1))
    }

    /// Renders post-fader output into out_*, and the pre-fader (cue) signal into pre_*.
    fn render(&mut self, out_l: &mut [f32], out_r: &mut [f32], pre_l: &mut [f32], pre_r: &mut [f32], sr: f64) {
        let n = out_l.len();
        let start = self.smoothed;
        let target = self.params;
        // filter coefficients per chunk
        let fv = target[Param::Filter as usize];
        if !((fv - self.filt_value).abs() <= 1e-4) {
            self.filt_value = fv;
            if fv < -0.01 {
                let fc = 20000.0 * (200.0f64 / 20000.0).powf((-fv) as f64);
                self.filt.set(0, fc, 0.9, sr);
            } else if fv > 0.01 {
                let fc = 20.0 * (6000.0f64 / 20.0).powf(fv as f64);
                self.filt.set(1, fc, 0.9, sr);
            }
        }
        let filt_on = self.filt_value.abs() > 0.01;
        let beat_sec = if self.eff_bpm() > 0.0 { 60.0 / self.eff_bpm() } else { 0.5 };
        let dl_frames = ((beat_sec * 0.75 * sr) as usize).clamp(1, self.delay.len() / 2 - 1);
        let dlen = self.delay.len() / 2;
        let speed = target[Param::Speed as usize].clamp(0.0, 1.0) as f64;
        let eff_rate = self.rate * (1.0 + self.bend) * speed;
        let step = self.buf.as_ref().map(|b| b.sr as f64 / sr * eff_rate).unwrap_or(1.0);
        self.bend *= 0.8;
        if self.bend.abs() < 1e-4 {
            self.bend = 0.0;
        }
        let mut peak = 0f32;
        // vocals / music: ~60 ms ramps; the original is played untouched while both are fully on
        let sg0 = self.stem_gain;
        let max_step = n as f32 / (0.06 * sr as f32);
        for k in 0..2 {
            let d = self.stem_target[k] - self.stem_gain[k];
            self.stem_gain[k] += d.clamp(-max_step, max_step);
        }
        let sg1 = self.stem_gain;
        let mut use_stems = self.stems.is_some() && (sg0 != [1.0; 2] || sg1 != [1.0; 2]);
        if use_stems && !self.stem_valid.is_empty() {
            // still being separated: only where it's done
            if let Some(b) = &self.buf {
                let t = self.pos / b.sr as f64;
                use_stems = self.stem_valid.iter().any(|r| t >= r[0] && t < r[1]);
            }
        }
        // ---- the deck's voice for this chunk -> vbuf
        self.slip_update();
        let fx_beat0 = self.beat();
        let fx_inc = if self.playing { self.buf.as_ref().map(|b| b.bpm / 60.0 * step / b.sr as f64).unwrap_or(0.0) * if self.backwards() { -1.0 } else { 1.0 } } else { 0.0 };
        let mut vbuf = std::mem::take(&mut self.vbuf);
        vbuf[..2 * n].fill(0.0);
        let fwd = !self.backwards();
        if self.playing {
            if let Some(b) = self.buf.clone() {
                if let Some(sh) = self.shadow.as_mut() {
                    *sh += step * n as f64; // the real playhead runs on underneath
                }
                let shifted = self.semis.abs() > 0.01;
                let use_kl = (self.keylock || shifted) && fwd && speed > 0.999 && ((eff_rate - 1.0).abs() > 5e-4 || shifted) && self.kl.is_some();
                if use_kl {
                    let mut kl = self.kl.take().unwrap();
                    if (kl.semis - self.semis).abs() > 0.001 {
                        kl.st.set_transpose_factor_semitones(self.semis, None);
                        kl.semis = self.semis;
                    }
                    let step0 = b.sr as f64 / sr; // source frames per stretcher input frame
                    if !kl.on || (self.pos - kl.expect).abs() > 1.5 {
                        // (re)start: prime so the output lines up with the playhead
                        let (li, lo) = (kl.st.input_latency() as f64, kl.st.output_latency() as f64);
                        kl.cursor = self.pos + (li + lo * eff_rate) * step0;
                        let pre = ((2.0 * li) as usize).min(kl.input.len() / 2);
                        for k in 0..pre {
                            let p = kl.cursor - (pre - k) as f64 * step0;
                            let (l, r) = match self.wrap(p, true) {
                                Some(p) => self.voice_at(&b, p, use_stems, sg1[0], sg1[1]),
                                None => (0.0, 0.0),
                            };
                            kl.input[2 * k] = l;
                            kl.input[2 * k + 1] = r;
                        }
                        kl.st.seek(&kl.input[..2 * pre], eff_rate);
                        kl.acc = 0.0;
                        kl.on = true;
                    }
                    kl.acc += n as f64 * eff_rate;
                    let m = (kl.acc.floor() as usize).min(kl.input.len() / 2);
                    kl.acc -= m as f64;
                    for k in 0..m {
                        let (l, r) = match self.wrap(kl.cursor, true) {
                            Some(p) => {
                                kl.cursor = p + step0;
                                self.voice_at(&b, p, use_stems, sg1[0], sg1[1])
                            }
                            None => (0.0, 0.0),
                        };
                        kl.input[2 * k] = l;
                        kl.input[2 * k + 1] = r;
                    }
                    kl.st.process(&kl.input[..2 * m], &mut vbuf[..2 * n]);
                    // the playhead: same rules, no reading
                    for _ in 0..n {
                        match self.wrap(self.pos, true) {
                            Some(p) => self.pos = p + step,
                            None => {
                                self.playing = false;
                                self.ended = true;
                                break;
                            }
                        }
                    }
                    kl.expect = self.pos;
                    self.kl = Some(kl);
                } else {
                    if let Some(kl) = self.kl.as_mut() {
                        kl.on = false;
                    }
                    let st = if fwd { step } else { -step };
                    for i in 0..n {
                        let f = (i + 1) as f32 / n as f32;
                        match self.wrap(self.pos, fwd) {
                            Some(p) => {
                                let (l, r) = self.voice_at(&b, p, use_stems, sg0[0] + (sg1[0] - sg0[0]) * f, sg0[1] + (sg1[1] - sg0[1]) * f);
                                vbuf[2 * i] = l;
                                vbuf[2 * i + 1] = r;
                                self.pos = p + st;
                            }
                            None => {
                                if fwd {
                                    self.playing = false;
                                    self.ended = true;
                                } else {
                                    self.pos = 0.0; // reversed into the start: wait there
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }

        for i in 0..n {
            let f = (i + 1) as f32 / n as f32;
            let g = |p: Param| start[p as usize] + (target[p as usize] - start[p as usize]) * f;
            let (vol, gl, gm, gh, send) = (g(Param::Volume), g(Param::EqLow), g(Param::EqMid), g(Param::EqHigh), g(Param::Echo));

            let (mut l, mut r) = (vbuf[2 * i], vbuf[2 * i + 1]);
            if let Some(x) = &self.xf {
                let f = ((x.pos + i as f64) / x.len.max(1.0)).min(1.0) as f32 * std::f32::consts::FRAC_PI_2;
                if x.fade_in {
                    let g = f.sin();
                    l *= g;
                    r *= g;
                }
                if let Some(t) = &mut self.tail {
                    if t.pos < t.buf.frames() as f64 {
                        let (tl, tr) = t.sample();
                        let g = f.cos();
                        l += tl * g;
                        r += tr * g;
                        t.pos += t.buf.sr as f64 / sr * t.rate * speed;
                    }
                }
            }
            let mut ch = [l, r];
            for (c, x) in ch.iter_mut().enumerate() {
                let (lo, mid, hi) = self.eq.run(c, *x);
                let mut y = lo * gl + mid * gm + hi * gh;
                if filt_on {
                    y = self.filt.run(c, y);
                }
                *x = y;
            }
            // echo: pre-fader send, tail independent of the fader
            let rd = (self.delay_pos + dlen - dl_frames) % dlen;
            let (el, er) = (self.delay[rd * 2], self.delay[rd * 2 + 1]);
            let fb = 0.55;
            self.delay[self.delay_pos * 2] = ch[0] * send + el * fb;
            self.delay[self.delay_pos * 2 + 1] = ch[1] * send + er * fb;
            self.delay_pos = (self.delay_pos + 1) % dlen;

            pre_l[i] = ch[0] + el;
            pre_r[i] = ch[1] + er;
            let ol = ch[0] * vol + el;
            let or = ch[1] * vol + er;
            peak = peak.max(ol.abs()).max(or.abs());
            out_l[i] = ol;
            out_r[i] = or;
        }
        // beat FX on what the deck sends to the mix
        if let Some((at, kind, beats, level, on, off)) = self.fx_at {
            let b1 = self.beat();
            // (applied for the chunk that reaches the beat; moved far away from it = now)
            if b1 >= at || !self.playing || at - b1 > 8.0 {
                self.fx_at = None;
                self.fx.set(kind, beats, level, on, off);
            }
        }
        if self.fx.active() {
            for i in 0..n {
                vbuf[2 * i] = out_l[i];
                vbuf[2 * i + 1] = out_r[i];
            }
            self.fx.process(&mut vbuf[..2 * n], n, fx_beat0, fx_inc, beat_sec);
            for i in 0..n {
                out_l[i] = vbuf[2 * i];
                out_r[i] = vbuf[2 * i + 1];
                peak = peak.max(out_l[i].abs()).max(out_r[i].abs());
            }
        }
        self.vbuf = vbuf;
        self.smoothed = target;
        self.level = self.level.max(peak);
        if let Some(x) = &mut self.xf {
            x.pos += n as f64;
        }
    }
}

// ---------------------------------------------------------------- engine

enum TState {
    Armed,
    Running { elapsed_sec: f64 },
}

struct Engine {
    decks: [Deck; 2],
    xfader: f32,
    master: usize,
    trans: Option<(Box<CompiledTransition>, TState)>,
    last_done: u64,
    /// The last transition a human called off (stopped the incoming deck mid-mix).
    last_aborted: u64,
    sr: f64,
    rx: Receiver<Cmd>,
    garbage: Sender<Arc<TrackBuf>>,
    status: Arc<Mutex<EngineStatus>>,
    master_level: f32,
    status_counter: usize,
    overrides: [[bool; 7]; 2],
    cue_mix: f32,
    limiter: bool,
    master_out: [usize; 2],
    cue_out: Option<[usize; 2]>,
    rec: Option<Box<crate::recorder::RecTap>>,
    cast: [Option<Box<crate::recorder::RecTap>>; 2],
    sampler: Vec<crate::sampler::Voice>,
    sampler_vol: f32,
    sbuf: Vec<f32>,
}

impl Engine {
    fn new(sr: f64, rx: Receiver<Cmd>, garbage: Sender<Arc<TrackBuf>>, status: Arc<Mutex<EngineStatus>>) -> Self {
        Engine {
            decks: [Deck::new(sr), Deck::new(sr)],
            xfader: 0.0,
            master: 0,
            trans: None,
            last_done: 0,
            last_aborted: 0,
            sr,
            rx,
            garbage,
            status,
            master_level: 0.0,
            status_counter: 0,
            overrides: [[false; 7]; 2],
            cue_mix: 0.5,
            limiter: true,
            master_out: [0, 1],
            cue_out: None,
            rec: None,
            cast: [None, None],
            sampler: (0..crate::sampler::SLOTS).map(|_| crate::sampler::Voice::default()).collect(),
            sampler_vol: 0.8,
            sbuf: vec![0.0; 2 * CHUNK],
        }
    }

    fn set_sample_rate(&mut self, sr: f64) {
        if (sr - self.sr).abs() > 0.5 {
            self.sr = sr;
            for d in &mut self.decks {
                d.set_sample_rate(sr);
            }
        }
    }

    fn running(&self) -> bool {
        matches!(self.trans, Some((_, TState::Running { .. })))
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Load { deck, buf, pos_sec } => {
                self.drop_stems(deck);
                let d = &mut self.decks[deck];
                d.pos = pos_sec.max(0.0) * buf.sr as f64;
                d.playing = false;
                d.ended = false;
                d.rate = 1.0;
                d.semis = 0.0;
                d.reset_params();
                d.region = None;
                d.item = 0;
                d.xf = None;
                d.pending_start = None;
                if let Some(t) = d.tail.take() {
                    t.trash(&self.garbage);
                }
                if let Some(old) = d.buf.replace(buf) {
                    let _ = self.garbage.try_send(old);
                }
            }
            Cmd::Unload(deck) => {
                self.drop_stems(deck);
                let d = &mut self.decks[deck];
                d.playing = false;
                d.region = None;
                d.item = 0;
                d.xf = None;
                d.pending_start = None;
                let next = d.next.take();
                if let Some(t) = d.tail.take() {
                    t.trash(&self.garbage);
                }
                if let Some(old) = d.buf.take() {
                    let _ = self.garbage.try_send(old);
                }
                if let Some(n) = next {
                    self.trash_item(n);
                }
            }
            Cmd::SetNext { deck, item } => {
                if let Some(old) = std::mem::replace(&mut self.decks[deck].next, item) {
                    self.trash_item(old);
                }
            }
            Cmd::SetNextStems { deck, uid, vocals, music } => {
                match self.decks[deck].next.as_mut() {
                    Some(n) if n.uid == uid => {
                        if let Some((v, m)) = n.stems.replace((vocals, music)) {
                            let _ = self.garbage.try_send(v);
                            let _ = self.garbage.try_send(m);
                        }
                    }
                    _ => {
                        let _ = self.garbage.try_send(vocals);
                        let _ = self.garbage.try_send(music);
                    }
                }
            }
            Cmd::SetRegion { deck, uid, start_sec, end_sec, segment, fade_beats } => {
                let d = &mut self.decks[deck];
                if let Some(b) = &d.buf {
                    let sr = b.sr as f64;
                    let end = (end_sec * sr).min(b.frames() as f64);
                    let start = (start_sec * sr).clamp(0.0, end);
                    d.region = Some(Region { start, end, segment, fade_beats });
                    d.item = uid;
                }
            }
            Cmd::SetRepeat { deck, on } => self.decks[deck].repeat = on,
            Cmd::SetLoopFade { deck, fade_in, fade_out } => self.decks[deck].loop_fade = [fade_in.clamp(0.0, 16.0), fade_out.clamp(0.0, 16.0)],
            Cmd::SetStems { deck, track_id, vocals, music, valid } => {
                let d = &mut self.decks[deck];
                let fits = d.buf.as_ref().is_some_and(|b| b.track_id == track_id) && vocals.sr == music.sr;
                if fits {
                    if d.stems.is_none() {
                        // first stems for this song: ramp from the full song to the deck's setting
                        d.stem_gain = [1.0; 2];
                    }
                    // swap the buffers but keep the mix (more of the song may have just arrived)
                    if let Some((v, m)) = d.stems.replace((vocals, music)) {
                        let _ = self.garbage.try_send(v);
                        let _ = self.garbage.try_send(m);
                    }
                    self.decks[deck].stem_valid = valid;
                } else {
                    let _ = self.garbage.try_send(vocals);
                    let _ = self.garbage.try_send(music);
                }
            }
            Cmd::SetStemMix { deck, vocals, music } => {
                self.decks[deck].stem_target = [vocals.clamp(0.0, 1.0), music.clamp(0.0, 1.0)];
            }
            Cmd::AutoLoop { deck, beats, quantize } => {
                let d = &mut self.decks[deck];
                if d.buf.is_none() {
                    return;
                }
                let bf = d.beat_frames();
                let len = (beats.max(1.0 / 32.0)) * bf;
                if d.mloop_on && d.mloop.is_some_and(|[a, b]| ((b - a) - len).abs() < 1.0) {
                    d.mloop_on = false; // same size again: off
                } else {
                    let s = if quantize { d.grid(d.pos, false) } else { d.pos };
                    d.mloop = Some([s, s + len]);
                    d.mloop_on = true;
                    if d.pos >= s + len || d.pos < s {
                        d.pos = s;
                    }
                }
                d.loop_in = None;
            }
            Cmd::LoopIn { deck, quantize } => {
                let d = &mut self.decks[deck];
                if d.buf.is_some() {
                    d.loop_in = Some(if quantize { d.grid(d.pos, true) } else { d.pos });
                    d.mloop_on = false;
                }
            }
            Cmd::LoopOut { deck, quantize } => {
                let d = &mut self.decks[deck];
                if d.buf.is_none() {
                    return;
                }
                let start = d.loop_in.or(d.mloop.map(|l| l[0]));
                if let Some(s) = start {
                    let mut e = if quantize { d.grid(d.pos, true) } else { d.pos };
                    if e <= s + 1.0 {
                        e = s + d.beat_frames(); // at least a beat
                    }
                    d.mloop = Some([s, e]);
                    d.mloop_on = true;
                    d.loop_in = None;
                    if d.pos >= e {
                        d.pos = s;
                    }
                }
            }
            Cmd::Reloop { deck } => {
                let d = &mut self.decks[deck];
                if d.mloop_on {
                    d.mloop_on = false;
                } else if let Some([s, e]) = d.mloop {
                    d.mloop_on = true;
                    if d.pos < s || d.pos >= e {
                        d.pos = s;
                    }
                }
            }
            Cmd::LoopResize { deck, factor } => {
                let d = &mut self.decks[deck];
                let bf = d.beat_frames();
                if let Some([s, e]) = d.mloop {
                    let len = ((e - s) * factor).clamp(bf / 32.0, bf * 512.0);
                    d.mloop = Some([s, s + len]);
                    if d.mloop_on && d.pos >= s + len {
                        d.pos = s + (d.pos - s) % len;
                    }
                }
            }
            Cmd::LoopMove { deck, beats } => {
                let d = &mut self.decks[deck];
                let bf = d.beat_frames();
                if let (Some([s, e]), Some(b)) = (d.mloop, &d.buf) {
                    let by = if beats == 0.0 { e - s } else { beats * bf };
                    let max = b.frames() as f64;
                    if s + by >= 0.0 && e + by <= max {
                        d.mloop = Some([s + by, e + by]);
                        if d.mloop_on {
                            d.pos = (d.pos + by).clamp(0.0, max - 1.0);
                        }
                    }
                }
            }
            Cmd::SetManualLoop { deck, start_sec, end_sec } => {
                let d = &mut self.decks[deck];
                if let Some(b) = &d.buf {
                    let sr = b.sr as f64;
                    let (s, e) = (start_sec.max(0.0) * sr, (end_sec * sr).min(b.frames() as f64));
                    if e > s + 1.0 {
                        // a new loop starts on; moving the edges of an exited one keeps it off
                        if d.mloop.is_none() {
                            d.mloop_on = true;
                        }
                        d.mloop = Some([s, e]);
                        if d.mloop_on && d.pos >= e {
                            d.pos = s + (d.pos - s) % (e - s);
                        }
                    }
                }
            }
            Cmd::BeatJump { deck, beats } => {
                let d = &mut self.decks[deck];
                if let Some(b) = d.buf.clone() {
                    let by = beats * d.beat_frames();
                    let max = b.frames() as f64 - 1.0;
                    if d.mloop_on {
                        if let Some([s, e]) = d.mloop {
                            if s + by >= 0.0 && e + by <= max {
                                d.mloop = Some([s + by, e + by]);
                            }
                        }
                    }
                    d.pos = (d.pos + by).clamp(0.0, max);
                    if let Some(sh) = d.shadow.as_mut() {
                        *sh = (*sh + by).clamp(0.0, max);
                    }
                    d.ended = false;
                }
            }
            Cmd::SetReverse { deck, on } => self.decks[deck].reverse = on,
            Cmd::Censor { deck, on } => self.decks[deck].censor = on,
            Cmd::SetSlip { deck, on } => {
                let d = &mut self.decks[deck];
                d.slip = on;
                if !on {
                    d.shadow = None; // slip off mid-performance: stay where you are
                }
            }
            Cmd::SetKeyLock { deck, on } => self.decks[deck].keylock = on,
            Cmd::SetKeyShift { deck, semis } => self.decks[deck.min(1)].semis = semis.clamp(-12.0, 12.0),
            Cmd::SetGrid { deck, track_id, bpm, first_beat } => {
                let d = &mut self.decks[deck];
                if let Some(b) = d.buf.as_ref().filter(|b| b.track_id == track_id) {
                    // (a small header over the same audio — a rare, hand-made edit)
                    let nb = Arc::new(TrackBuf { track_id, samples: b.samples.clone(), sr: b.sr, bpm, first_beat });
                    if let Some(old) = d.buf.replace(nb) {
                        let _ = self.garbage.try_send(old);
                    }
                }
            }
            Cmd::SamplerSet { slot, buf, gain, looped, sync } => {
                if let Some(v) = self.sampler.get_mut(slot) {
                    let same = match (&v.buf, &buf) {
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                        _ => false,
                    };
                    if !same {
                        v.playing = false;
                        v.at_beat = None;
                        if let Some(old) = std::mem::replace(&mut v.buf, buf) {
                            let _ = self.garbage.try_send(old);
                        }
                    } else if let Some(b) = buf {
                        let _ = self.garbage.try_send(b);
                    }
                    v.gain = gain;
                    v.looped = looped;
                    v.sync = sync;
                    if !looped && v.playing && v.looped {
                        v.stopping = true;
                    }
                }
            }
            Cmd::SamplerPlay { slot } => {
                let m = self.master;
                let md = &self.decks[m];
                let beat = (md.playing && md.buf.is_some()).then(|| md.beat());
                if let Some(v) = self.sampler.get_mut(slot) {
                    if v.buf.is_none() {
                        return;
                    }
                    if v.looped && (v.playing || v.at_beat.is_some()) {
                        v.at_beat = None;
                        v.stopping = v.playing;
                    } else {
                        // loops start on the bar, one-shots on the next beat
                        let at = beat.filter(|_| v.sync).map(|b| if v.looped { ((b + 0.05) / 4.0).ceil() * 4.0 } else { (b + 0.05).ceil() });
                        v.stopping = false;
                        v.fade = 1.0;
                        match at {
                            Some(a) => v.at_beat = Some(a),
                            None => {
                                v.pos = 0.0;
                                v.playing = true;
                            }
                        }
                    }
                }
            }
            Cmd::SamplerParams { slot, gain, looped, sync } => {
                if let Some(v) = self.sampler.get_mut(slot) {
                    if v.looped && !looped && v.playing {
                        v.stopping = true;
                    }
                    v.gain = gain;
                    v.looped = looped;
                    v.sync = sync;
                }
            }
            Cmd::SamplerStop { slot } => {
                if let Some(v) = self.sampler.get_mut(slot) {
                    v.at_beat = None;
                    v.stopping = v.playing;
                }
            }
            Cmd::SamplerVolume(x) => self.sampler_vol = x.clamp(0.0, 1.5),
            Cmd::Record(tap) => {
                if let Some(mut old) = self.rec.take() {
                    old.flush();
                    // dropping the tap ends the writer; its buffers are freed on that thread
                }
                self.rec = tap;
            }
            Cmd::Broadcast(slot, tap) => self.cast[slot] = tap,
            Cmd::SetFx { deck, kind, beats, level, on, off_after_sec, at_beat } => {
                let d = &mut self.decks[deck];
                match at_beat.filter(|_| d.playing) {
                    Some(b) => d.fx_at = Some((b, kind, beats, level, on, off_after_sec)),
                    None => {
                        d.fx_at = None;
                        d.fx.set(kind, beats, level, on, off_after_sec);
                    }
                }
            }
            Cmd::SkipNext { deck, fade_beats } => {
                if let Some(n) = self.decks[deck].next.as_mut() {
                    n.fade_beats = n.fade_beats.min(fade_beats).max(1.0);
                }
                if self.decks[deck].playing && self.decks[deck].next.is_some() {
                    self.fire_next(deck, true);
                }
            }
            Cmd::Play(deck) => {
                let d = &mut self.decks[deck];
                if d.buf.is_some() {
                    d.playing = true;
                    d.ended = false;
                }
            }
            Cmd::Pause(deck) => {
                self.decks[deck].playing = false;
                self.decks[deck].pending_start = None;
            }
            Cmd::PlaySynced { deck, sync_range, phrase_bars } => {
                let o = &self.decks[1 - deck];
                let other = o.playing && o.buf.is_some();
                let ob = o.beat();
                let d = &mut self.decks[deck];
                if d.buf.is_none() || d.playing {
                } else if other {
                    let p = phrase_bars.max(1.0) * 4.0;
                    d.pending_start = Some(((ob / p).floor() * p + p, sync_range));
                } else {
                    d.playing = true;
                    d.ended = false;
                }
            }
            Cmd::Seek { deck, sec } => {
                let d = &mut self.decks[deck];
                if let Some(b) = &d.buf {
                    d.pos = sec.clamp(0.0, b.duration()) * b.sr as f64;
                    d.ended = false;
                }
            }
            Cmd::SetRate { deck, rate } => self.decks[deck].rate = rate.clamp(0.5, 2.0),
            Cmd::SetParam { deck, param, value } => {
                // Any SetParam comes from a human (UI or controller): it takes over
                // that control from the AI for the rest of the running transition.
                if self.running() {
                    self.overrides[deck][param as usize] = true;
                }
                self.decks[deck].params[param as usize] = value;
            }
            Cmd::SeekBy { deck, sec } => {
                let d = &mut self.decks[deck];
                if let Some(b) = &d.buf {
                    d.pos = (d.pos + sec * b.sr as f64).clamp(0.0, b.frames() as f64 - 1.0);
                    d.ended = false;
                }
            }
            Cmd::Bend { deck, amount } => self.decks[deck].bend = amount.clamp(-0.5, 0.5),
            Cmd::Sync { deck } => self.sync_deck(deck),
            Cmd::SetCue { deck, on } => self.decks[deck].cue = on,
            Cmd::SetCueMix(v) => self.cue_mix = v.clamp(0.0, 1.0),
            Cmd::SetLimiter(on) => self.limiter = on,
            Cmd::SetCrossfader(v) => self.xfader = v.clamp(-1.0, 1.0),
            Cmd::SetMaster(m) => self.master = m.min(1),
            Cmd::Arm(t) => self.trans = Some((t, TState::Armed)),
            Cmd::CancelTransition => {
                if let Some((_, TState::Armed)) = &self.trans {
                    self.trans = None;
                }
            }
            Cmd::TriggerSoon { length_beats } => {
                if let Some((t, TState::Armed)) = &mut self.trans {
                    let now = self.decks[t.from_deck].beat();
                    t.trigger_beat = (now / 4.0).floor() * 4.0 + 4.0;
                    if let Some(len) = length_beats {
                        if len < t.length_beats && t.length_beats > 0.0 {
                            let k = len / t.length_beats;
                            for lane in &mut t.lanes {
                                for p in &mut lane.points {
                                    p.0 *= k;
                                }
                            }
                            t.length_beats = len;
                        }
                    }
                }
            }
        }
    }

    fn apply_lanes(&mut self, t: &CompiledTransition, beat: f64) {
        for lane in &t.lanes {
            if !self.overrides[lane.deck][lane.param as usize] {
                self.decks[lane.deck].params[lane.param as usize] = lane.value_at(beat);
            }
        }
        for (deck, part, lane) in &t.stem_lanes {
            let (d, k) = ((*deck).min(1), (*part).min(1));
            self.decks[d].stem_target[k] = t.saved_stems[d][k] * lane.value_at(beat).clamp(0.0, 1.0);
        }
    }

    /// Beat-match `deck` to the other deck: tempo (half/double folded) and beat phase.
    fn sync_deck(&mut self, deck: usize) {
        let other = 1 - deck;
        let (ob, obeat, oplaying) = {
            let o = &self.decks[other];
            (o.eff_bpm(), o.beat(), o.playing && o.buf.is_some())
        };
        let d = &mut self.decks[deck];
        let Some(b) = d.buf.clone() else { return };
        if !oplaying || ob <= 0.0 {
            return;
        }
        let mut tb = b.bpm;
        while ob / tb > 1.5 {
            tb *= 2.0;
        }
        while ob / tb < 0.75 {
            tb /= 2.0;
        }
        d.rate = (ob / tb).clamp(0.5, 2.0);
        // phase: shift by the smallest amount so fractional beats line up
        let mut diff = obeat.rem_euclid(1.0) - d.beat().rem_euclid(1.0);
        if diff > 0.5 {
            diff -= 1.0;
        } else if diff < -0.5 {
            diff += 1.0;
        }
        d.pos = (d.pos + diff * 60.0 / b.bpm * b.sr as f64).max(0.0);
    }

    /// Advance transition state at the start of a chunk.
    fn step_transition(&mut self) {
        let Some((t, state)) = self.trans.take() else { return };
        let (from, to) = (t.from_deck, t.to_deck);
        match state {
            TState::Armed => {
                let fd = &self.decks[from];
                // a human already started the incoming deck (their own mix): never fire into
                // it — the director sees it and stands down
                let human_started = !t.keep_in && (self.decks[to].playing || self.decks[to].pending_start.is_some());
                if !fd.playing || fd.buf.is_none() || self.decks[to].buf.is_none() || human_started {
                    self.trans = Some((t, TState::Armed));
                    return;
                }
                let mut t = t;
                let beat = fd.beat();
                if beat > t.trigger_beat + 1.0 {
                    // too late for the planned point: slide to the next bar on the same phase
                    t.trigger_beat += ((beat - t.trigger_beat) / 4.0).ceil() * 4.0;
                }
                if beat < t.trigger_beat {
                    self.trans = Some((t, TState::Armed));
                    return;
                }
                // fire: compensate for the overshoot inside this chunk
                let from_bpm = fd.eff_bpm().max(1.0);
                let over_sec = (beat - t.trigger_beat) * 60.0 / from_bpm;
                let td = &mut self.decks[to];
                if t.keep_in {
                    td.repeat = false;
                    let frames = td.buf.as_ref().unwrap().frames() as f64;
                    if let Some(rg) = td.region.as_mut() {
                        rg.end = frames;
                        rg.segment = false;
                    }
                    td.item = 0;
                    td.stem_target = [1.0; 2];
                } else {
                    let sr = td.buf.as_ref().unwrap().sr as f64;
                    // the outgoing tempo may have moved since this was planned (a tempo glide):
                    // match where it is now
                    let k = if t.synced && t.master_bpm > 0.0 { (from_bpm / t.master_bpm).clamp(0.8, 1.25) } else { 1.0 };
                    td.rate = t.to_rate * k;
                    td.semis = t.to_semis;
                    td.pos = (t.to_start_sec + over_sec * td.rate) * sr;
                    td.playing = true;
                    td.ended = false;
                    td.reset_params();
                    td.smoothed = td.params;
                }
                self.overrides = [[false; 7]; 2];
                t.saved_stems = [self.decks[0].stem_target, self.decks[1].stem_target];
                // lanes define the starting state of both decks
                self.apply_lanes(&t, 0.0);
                self.decks[to].smoothed = self.decks[to].params;
                self.trans = Some((t, TState::Running { elapsed_sec: over_sec }));
            }
            TState::Running { elapsed_sec } => {
                let mut t = t;
                let from_bpm = self.decks[from].eff_bpm().max(self.decks[to].eff_bpm()).max(1.0);
                let eb = elapsed_sec * from_bpm / 60.0;
                if let Some((at, s, e)) = t.out_loop.filter(|l| eb >= l.0) {
                    let _ = at;
                    t.out_loop = None;
                    t.hook_on = true;
                    let fd = &mut self.decks[from];
                    if let Some(sr) = fd.buf.as_ref().map(|b| b.sr as f64) {
                        fd.mloop = Some([s * sr, e * sr]);
                        fd.mloop_on = true;
                    }
                }
                for ev in t.fx.iter_mut().filter(|e| !e.done && e.beat <= eb) {
                    ev.done = true;
                    self.decks[ev.deck.min(1)].fx.set(ev.kind, ev.beats, ev.level, ev.on, None);
                }
                if !self.decks[to].playing && !self.decks[to].ended && self.decks[from].playing {
                    // a human stopped the incoming track mid-mix: call the mix off and keep the
                    // outgoing track going (back to its own settings, except what they changed)
                    let fd = &mut self.decks[from];
                    for p in Param::ALL {
                        if !self.overrides[from][p as usize] {
                            fd.params[p as usize] = p.default_value();
                        }
                    }
                    if fd.mloop_on && t.hook_on {
                        fd.mloop_on = false;
                        fd.mloop = None;
                    }
                    if !t.stem_lanes.is_empty() {
                        for d in 0..2 {
                            self.decks[d].stem_target = t.saved_stems[d];
                        }
                    }
                    self.overrides = [[false; 7]; 2];
                    self.last_aborted = t.id;
                    return;
                }
                if eb >= t.length_beats || !self.decks[to].playing {
                    let fd = &mut self.decks[from];
                    fd.playing = false;
                    fd.reset_params();
                    if t.out_loop.is_none() && fd.mloop_on {
                        // the hook loop ends with the mix
                        fd.mloop_on = false;
                        fd.mloop = None;
                    }
                    // the incoming deck returns to neutral, except controls a human took over
                    for p in Param::ALL {
                        if !self.overrides[to][p as usize] {
                            self.decks[to].params[p as usize] = p.default_value();
                        }
                    }
                    self.overrides = [[false; 7]; 2];
                    if !t.stem_lanes.is_empty() {
                        // the decks' own VOCALS / MUSIC settings come back
                        for d in 0..2 {
                            self.decks[d].stem_target = t.saved_stems[d];
                        }
                    }
                    self.master = to;
                    self.last_done = t.id;
                } else {
                    self.apply_lanes(&t, eb);
                    self.trans = Some((t, TState::Running { elapsed_sec }));
                }
            }
        }
    }

    /// Deck queues: finish crossfades, and start the next item when the current one
    /// reaches its end (crossfade) or has stopped.
    fn step_queue(&mut self, i: usize) {
        if let Some((target, range)) = self.decks[i].pending_start {
            self.step_pending_start(i, target, range);
        }
        {
            let d = &mut self.decks[i];
            if d.xf.as_ref().map(|x| x.pos >= x.len).unwrap_or(false) {
                d.xf = None;
                if let Some(t) = d.tail.take() {
                    t.trash(&self.garbage);
                }
            }
            if d.xf.is_some() {
                return;
            }
        }
        let d = &self.decks[i];
        let has_next = d.next.is_some();
        if d.playing {
            let (Some(rg), Some(b)) = (d.region, d.buf.as_ref()) else { return };
            if d.repeat || (!has_next && !rg.segment) {
                return;
            }
            let rem_beats = (rg.end - d.pos) / b.sr as f64 * b.bpm / 60.0;
            let fade = d.next.as_ref().map(|n| n.fade_beats).unwrap_or(rg.fade_beats).max(1.0);
            if rem_beats > fade {
                return;
            }
            if has_next {
                self.fire_next(i, true);
            } else {
                // a chosen segment with nothing after it: fade it out, ending on its last beat
                let d = &mut self.decks[i];
                let secs = rem_beats.max(1.0) * 60.0 / d.eff_bpm().max(1.0);
                let b = d.buf.clone().unwrap();
                let tail = Tail { buf: b, pos: d.pos, rate: d.rate, stems: d.stems.clone(), stem_valid: d.stem_valid.clone(), stem_gain: d.stem_gain };
                if let Some(old) = d.tail.replace(tail) {
                    old.trash(&self.garbage);
                }
                d.xf = Some(Xf { pos: 0.0, len: secs * self.sr, fade_in: false });
                d.playing = false;
                d.ended = true;
                d.pos = rg.end;
            }
        } else if has_next && d.ended {
            self.fire_next(i, false);
        }
    }

    /// Synced PLAY: start on the other deck's bar `target`, tempo-matched, its cue on the downbeat.
    fn step_pending_start(&mut self, i: usize, target: f64, range: f64) {
        let o = &self.decks[1 - i];
        if !(o.playing && o.buf.is_some()) {
            let d = &mut self.decks[i];
            d.pending_start = None;
            d.playing = true;
            d.ended = false;
            return;
        }
        let (ob, obpm) = (o.beat(), o.eff_bpm());
        if ob < target {
            return;
        }
        let d = &mut self.decks[i];
        d.pending_start = None;
        let Some(b) = d.buf.clone() else { return };
        let (mut rate, mut k) = (1.0, 1.0);
        let mut tb = b.bpm;
        while obpm / tb > 1.5 {
            tb *= 2.0;
        }
        while obpm / tb < 0.75 {
            tb /= 2.0;
        }
        if (obpm / tb - 1.0).abs() <= range {
            rate = obpm / tb;
            k = tb / b.bpm;
        }
        // start from the cue, snapped to its bar (or beat), plus the overshoot inside this chunk
        let beat = d.beat();
        let bar = (beat / 4.0).round() * 4.0;
        let start = if (beat - bar).abs() < 1.0 { bar } else { beat.round() };
        let pos_beat = start + (ob - target) / k;
        d.pos = ((b.first_beat + pos_beat * 60.0 / b.bpm) * b.sr as f64).max(0.0);
        d.rate = rate;
        d.playing = true;
        d.ended = false;
    }

    /// Start deck `i`'s next item, beat-matched and bar-aligned to the other deck if it's
    /// playing (else to this deck's outgoing item), crossfading from the current one.
    /// Forget a deck's stems (a new track is going on). The vocals / music setting stays: it
    /// belongs to the deck, so the next song plays the same way once its stems are there.
    fn drop_stems(&mut self, i: usize) {
        let d = &mut self.decks[i];
        d.clear_performance();
        d.stem_gain = [1.0; 2];
        d.stem_valid = Vec::new();
        if let Some((v, m)) = d.stems.take() {
            let _ = self.garbage.try_send(v);
            let _ = self.garbage.try_send(m);
        }
    }

    /// Hand a dropped queue item's audio to the garbage thread (no freeing on the audio thread).
    fn trash_item(&self, mut it: Box<DeckItem>) {
        let _ = self.garbage.try_send(it.buf.clone());
        if let Some((v, m)) = it.stems.take() {
            let _ = self.garbage.try_send(v);
            let _ = self.garbage.try_send(m);
        }
    }

    fn fire_next(&mut self, i: usize, crossfade: bool) {
        let Some(mut item) = self.decks[i].next.take() else { return };
        let out_stems = {
            let d = &mut self.decks[i];
            (d.stems.take(), std::mem::take(&mut d.stem_valid), d.stem_gain)
        };
        self.drop_stems(i);
        if let Some(st) = item.stems.take() {
            // already separated: it starts with the deck's vocals / music setting, no ramp
            let d = &mut self.decks[i];
            d.stems = Some(st);
            d.stem_gain = d.stem_target;
        }
        let o = &self.decks[1 - i];
        let (ref_bpm, ref_beat) = if o.playing && o.buf.is_some() {
            (o.eff_bpm(), o.beat())
        } else if crossfade {
            (self.decks[i].eff_bpm(), self.decks[i].beat())
        } else {
            (0.0, 0.0)
        };
        let b = item.buf.clone();
        let mut rate = 1.0;
        let mut k = 1.0; // reference beats per native beat (half/double-time folding)
        let mut synced = false;
        if ref_bpm > 0.0 {
            let mut tb = b.bpm;
            while ref_bpm / tb > 1.5 {
                tb *= 2.0;
            }
            while ref_bpm / tb < 0.75 {
                tb /= 2.0;
            }
            if (ref_bpm / tb - 1.0).abs() <= item.sync_range {
                rate = ref_bpm / tb;
                k = tb / b.bpm;
                synced = true;
            }
        }
        let start_beat = (item.start_sec - b.first_beat) * b.bpm / 60.0;
        let mut pos_sec = item.start_sec;
        if synced {
            // land the segment's first downbeat on the reference's downbeat: start up to a bar
            // early (under the fade) or a hair late
            let m = ref_beat.rem_euclid(4.0);
            let mut off = m / k;
            if m > 0.5 {
                off -= 4.0 / k;
            }
            pos_sec = b.first_beat + (start_beat + off) * 60.0 / b.bpm;
            while pos_sec < 0.0 {
                pos_sec += 240.0 / b.bpm;
            }
        }
        let play_bpm = if synced { ref_bpm } else { b.bpm };
        let sr = self.sr;
        let d = &mut self.decks[i];
        let fade_len = if crossfade {
            item.fade_beats.max(1.0) * 60.0 / play_bpm.max(1.0) * sr
        } else if synced && (pos_sec - item.start_sec).abs() > 0.01 {
            4.0 * 60.0 / play_bpm.max(1.0) * sr // started mid-bar: a 1-bar fade in hides it
        } else {
            0.0
        };
        let old = d.buf.take();
        if let Some(t) = d.tail.take() {
            t.trash(&self.garbage);
        }
        if crossfade {
            if let Some(ob) = old {
                let (stems, stem_valid, stem_gain) = out_stems;
                d.tail = Some(Tail { buf: ob, pos: d.pos, rate: d.rate, stems, stem_valid, stem_gain });
            } else if let Some((v, m)) = out_stems.0 {
                let _ = self.garbage.try_send(v);
                let _ = self.garbage.try_send(m);
            }
        } else {
            if let Some(ob) = old {
                let _ = self.garbage.try_send(ob);
            }
            if let Some((v, m)) = out_stems.0 {
                let _ = self.garbage.try_send(v);
                let _ = self.garbage.try_send(m);
            }
        }
        let bsr = b.sr as f64;
        let end = (item.end_sec * bsr).min(b.frames() as f64);
        d.region = Some(Region { start: (item.start_sec * bsr).clamp(0.0, end), end, segment: item.segment, fade_beats: item.fade_beats });
        d.pos = pos_sec * bsr;
        d.rate = rate;
        d.item = item.uid;
        d.playing = true;
        d.ended = false;
        d.buf = Some(b);
        d.xf = if fade_len > 0.0 { Some(Xf { pos: 0.0, len: fade_len, fade_in: true }) } else { None };
        // the Box itself holds no audio; its Arc moved into the deck
    }

    fn advance_transition_clock(&mut self, secs: f64) {
        if let Some((_, TState::Running { elapsed_sec })) = &mut self.trans {
            *elapsed_sec += secs;
        }
    }

    fn process(&mut self, data: &mut [f32], channels: usize) {
        while let Ok(cmd) = self.rx.try_recv() {
            self.handle(cmd);
        }
        data.fill(0.0);
        let frames = data.len() / channels;
        let mut a = [[0f32; CHUNK]; 4]; // out L, out R, pre L, pre R
        let mut b = [[0f32; CHUNK]; 4];
        let xa = (1.0 - self.xfader).clamp(0.0, 1.0);
        let xb = (1.0 + self.xfader).clamp(0.0, 1.0);
        let [ml, mr] = self.master_out;
        let cue = self.cue_out.filter(|c| c[0] < channels && c[1] < channels);
        let mut f0 = 0;
        while f0 < frames {
            let n = CHUNK.min(frames - f0);
            self.step_transition();
            self.step_queue(0);
            self.step_queue(1);
            {
                let [o0, o1, p0, p1] = &mut a;
                self.decks[0].render(&mut o0[..n], &mut o1[..n], &mut p0[..n], &mut p1[..n], self.sr);
            }
            {
                let [o0, o1, p0, p1] = &mut b;
                self.decks[1].render(&mut o0[..n], &mut o1[..n], &mut p0[..n], &mut p1[..n], self.sr);
            }
            let (ca, cb) = (self.decks[0].cue, self.decks[1].cue);
            // sampler: pads waiting for their beat start with the chunk that reaches it
            let sampler_on = self.sampler.iter().any(|v| v.playing || v.at_beat.is_some());
            if sampler_on {
                let md = &self.decks[self.master];
                let (beat, mbpm) = if md.playing && md.buf.is_some() { (Some(md.beat()), md.eff_bpm()) } else { (None, 0.0) };
                self.sbuf[..2 * n].fill(0.0);
                let inc = mbpm / 60.0 / self.sr; // beats per output frame
                // the decks have already rendered this chunk: their beat is the chunk's end
                let beat = beat.map(|b| b - inc * n as f64);
                for v in self.sampler.iter_mut() {
                    if let Some(at) = v.at_beat {
                        let start = match beat {
                            None => Some(0),
                            Some(b) if at - b > 8.0 => Some(0),
                            // the beat falls inside this chunk: start on that very frame
                            Some(b) if b + inc * n as f64 >= at => Some((((at - b) / inc.max(1e-9)).max(0.0) as usize).min(n)),
                            _ => None,
                        };
                        if let Some(dl) = start {
                            v.at_beat = None;
                            v.pos = 0.0;
                            v.delay = dl;
                            v.playing = true;
                        }
                    }
                    // synced loops follow the mix's tempo
                    let rate = match (&v.buf, v.looped && v.sync) {
                        (Some(b), true) if b.bpm > 0.0 && mbpm > 0.0 => mbpm / b.bpm,
                        _ => 1.0,
                    };
                    v.mix(&mut self.sbuf[..2 * n], n, self.sr, rate);
                }
            }
            let sv = if sampler_on { self.sampler_vol } else { 0.0 };
            for i in 0..n {
                let mut l = (a[0][i] * xa + b[0][i] * xb) * 0.85 + self.sbuf[2 * i] * sv;
                let mut r = (a[1][i] * xa + b[1][i] * xb) * 0.85 + self.sbuf[2 * i + 1] * sv;
                if self.limiter {
                    l = soft_clip(l);
                    r = soft_clip(r);
                }
                self.master_level = self.master_level.max(l.abs()).max(r.abs());
                if let Some(t) = self.rec.as_mut() {
                    t.push(l, r);
                }
                for t in self.cast.iter_mut().flatten() {
                    t.push(l, r);
                }
                let o = (f0 + i) * channels;
                if ml < channels {
                    data[o + ml] = l;
                }
                if mr < channels {
                    data[o + mr] = r;
                }
                if let Some([hl, hr]) = cue {
                    let mut cl = 0.0;
                    let mut cr = 0.0;
                    if ca {
                        cl += a[2][i];
                        cr += a[3][i];
                    }
                    if cb {
                        cl += b[2][i];
                        cr += b[3][i];
                    }
                    let m = self.cue_mix;
                    data[o + hl] = soft_clip((cl * 0.85) * (1.0 - m) + l * m);
                    data[o + hr] = soft_clip((cr * 0.85) * (1.0 - m) + r * m);
                }
            }
            self.advance_transition_clock(n as f64 / self.sr);
            f0 += n;
        }
        self.status_counter += frames;
        if self.status_counter as f64 >= self.sr / 60.0 {
            self.status_counter = 0;
            self.publish();
        }
    }

    fn publish(&mut self) {
        let Some(mut st) = self.status.try_lock() else { return };
        for (i, d) in self.decks.iter_mut().enumerate() {
            let s = &mut st.decks[i];
            s.track_id = d.buf.as_ref().map(|b| b.track_id);
            s.playing = d.playing;
            s.ended = d.ended;
            s.rate = d.rate;
            s.bpm = d.eff_bpm();
            s.beat = d.beat();
            s.pos = d.buf.as_ref().map(|b| d.pos / b.sr as f64).unwrap_or(0.0);
            s.duration = d.buf.as_ref().map(|b| b.duration()).unwrap_or(0.0);
            s.volume = d.params[Param::Volume as usize];
            s.eq_low = d.params[Param::EqLow as usize];
            s.eq_mid = d.params[Param::EqMid as usize];
            s.eq_high = d.params[Param::EqHigh as usize];
            s.filter = d.params[Param::Filter as usize];
            s.echo = d.params[Param::Echo as usize];
            s.level = d.level;
            s.cue = d.cue;
            s.item = d.item;
            s.next_item = d.next.as_ref().map(|n| n.uid);
            s.repeat = d.repeat;
            s.loop_fade = d.loop_fade;
            s.region = match (&d.region, &d.buf) {
                (Some(r), Some(b)) => Some([r.start / b.sr as f64, r.end / b.sr as f64]),
                _ => None,
            };
            s.segment = d.region.map(|r| r.segment).unwrap_or(false);
            s.xfading = d.xf.is_some();
            s.starting = d.pending_start.is_some();
            s.start_beat = d.pending_start.map(|p| p.0);
            s.stems = d.stems.is_some();
            s.stem_mix = d.stem_target;
            s.next_stems = d.next.as_ref().is_some_and(|n| n.stems.is_some());
            let sec = |f: f64| d.buf.as_ref().map(|b| f / b.sr as f64).unwrap_or(0.0);
            s.mloop = d.mloop.map(|[a, b]| [sec(a), sec(b)]);
            s.mloop_on = d.mloop_on;
            s.loop_in = d.loop_in.map(sec);
            s.reverse = d.reverse;
            s.censor = d.censor;
            s.slip = d.slip;
            s.slip_pos = d.shadow.map(sec);
            s.keylock = d.keylock;
            s.semis = d.semis;
            s.fx = d.fx.st;
            s.fx_pending = d.fx_at.is_some();
            d.level = 0.0;
        }
        st.crossfader = self.xfader;
        st.master = self.master;
        st.last_done_transition = self.last_done;
        st.last_aborted_transition = self.last_aborted;
        st.master_level = self.master_level;
        st.cue_mix = self.cue_mix;
        st.limiter = self.limiter;
        st.recording = self.rec.is_some();
        for (k, v) in self.sampler.iter().enumerate() {
            st.sampler[k] = if v.buf.is_none() { 0 } else if v.at_beat.is_some() { 3 } else if v.playing { 2 } else { 1 };
        }
        st.sampler_vol = self.sampler_vol;
        st.rec_dropped = self.rec.as_ref().map(|t| t.dropped).unwrap_or(0);
        st.master_out = self.master_out;
        st.cue_out = self.cue_out;
        self.master_level = 0.0;
        st.transition = self.trans.as_ref().map(|(t, s)| {
            let (state, progress) = match s {
                TState::Armed => ("armed", 0.0),
                TState::Running { elapsed_sec } => {
                    let bpm = self.decks[t.from_deck].eff_bpm().max(1.0);
                    ("running", (elapsed_sec * bpm / 60.0 / t.length_beats.max(0.01)).min(1.0))
                }
            };
            TransitionStatus {
                id: t.id,
                state: state.into(),
                from_deck: t.from_deck,
                to_deck: t.to_deck,
                style: t.style.clone(),
                trigger_beat: t.trigger_beat,
                length_beats: t.length_beats,
                progress,
            }
        });
    }
}

#[inline]
fn soft_clip(x: f32) -> f32 {
    if x.abs() < 0.8 {
        x
    } else {
        x.signum() * (0.8 + 0.2 * ((x.abs() - 0.8) / 0.2).tanh())
    }
}

// ---------------------------------------------------------------- devices + handle

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct AudioConfig {
    /// Output device name; None = system default.
    pub device: Option<String>,
    pub sample_rate: Option<u32>,
    /// Frames per buffer; None = device default.
    pub buffer_size: Option<u32>,
    /// 0-based output channels for the master (L, R).
    pub master_out: Option<[usize; 2]>,
    /// 0-based output channels for headphones (L, R); None = no cue output.
    pub cue_out: Option<[usize; 2]>,
}

#[derive(Serialize, Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub max_channels: u16,
    pub sample_rates: Vec<u32>,
    pub buffer_min: Option<u32>,
    pub buffer_max: Option<u32>,
}

pub fn list_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.name().ok());
    let mut out = Vec::new();
    let Ok(devs) = host.output_devices() else { return out };
    for d in devs {
        let Ok(name) = d.name() else { continue };
        let Ok(cfgs) = d.supported_output_configs() else { continue };
        let cfgs: Vec<_> = cfgs.filter(|c| c.sample_format() == cpal::SampleFormat::F32).collect();
        if cfgs.is_empty() {
            continue;
        }
        let max_channels = cfgs.iter().map(|c| c.channels()).max().unwrap_or(2);
        let mut rates: Vec<u32> = [44100u32, 48000, 88200, 96000]
            .into_iter()
            .filter(|r| cfgs.iter().any(|c| c.min_sample_rate().0 <= *r && *r <= c.max_sample_rate().0))
            .collect();
        rates.dedup();
        let (mut bmin, mut bmax) = (None, None);
        for c in &cfgs {
            if let cpal::SupportedBufferSize::Range { min, max } = c.buffer_size() {
                bmin = Some(bmin.map_or(*min, |m: u32| m.min(*min)));
                bmax = Some(bmax.map_or(*max, |m: u32| m.max(*max)));
            }
        }
        out.push(DeviceInfo { is_default: default.as_deref() == Some(name.as_str()), name, max_channels, sample_rates: rates, buffer_min: bmin, buffer_max: bmax });
    }
    out
}

#[derive(Serialize, Clone, Debug)]
pub struct AudioInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: usize,
    pub buffer_size: Option<u32>,
    pub latency_ms: Option<f64>,
}

type Reconfig = (AudioConfig, Sender<Result<AudioInfo, String>>);

/// Who is listening to the master output live (Cmd::Broadcast).
pub const CAST_RADIO: usize = 0;
pub const CAST_STREAM: usize = 1;

#[derive(Clone)]
pub struct EngineHandle {
    tx: Sender<Cmd>,
    reconfig: Sender<Reconfig>,
    pub status: Arc<Mutex<EngineStatus>>,
}

impl EngineHandle {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
    pub fn status(&self) -> EngineStatus {
        self.status.lock().clone()
    }
    /// Re-open the output with a new device / rate / buffer / routing. Playback state is kept.
    pub fn reconfigure(&self, cfg: AudioConfig) -> Result<AudioInfo, String> {
        let (rtx, rrx) = bounded(1);
        self.reconfig.send((cfg, rtx)).map_err(|e| e.to_string())?;
        rrx.recv_timeout(std::time::Duration::from_secs(10)).map_err(|e| e.to_string())?
    }
}

fn open_stream(
    engine: &Arc<Mutex<Engine>>,
    status: &Arc<Mutex<EngineStatus>>,
    cfg: &AudioConfig,
    dead: &Sender<()>,
) -> Result<(cpal::Stream, AudioInfo)> {
    let host = cpal::default_host();
    let device = match &cfg.device {
        Some(name) => host
            .output_devices()?
            .find(|d| d.name().map(|n| &n == name).unwrap_or(false))
            .ok_or_else(|| anyhow!("output device '{name}' not found"))?,
        None => host.default_output_device().ok_or_else(|| anyhow!("no output device"))?,
    };
    let name = device.name().unwrap_or_else(|_| "Output".into());
    let default = device.default_output_config()?;
    let sr = cfg.sample_rate.unwrap_or(default.sample_rate().0);
    // open with as many channels as the device offers at this rate (needed for cue outputs)
    let channels = device
        .supported_output_configs()?
        .filter(|c| c.sample_format() == cpal::SampleFormat::F32 && c.min_sample_rate().0 <= sr && sr <= c.max_sample_rate().0)
        .map(|c| c.channels())
        .max()
        .ok_or_else(|| anyhow!("{name} doesn't support {sr} Hz"))?;
    let config = cpal::StreamConfig {
        channels,
        sample_rate: cpal::SampleRate(sr),
        buffer_size: match cfg.buffer_size {
            Some(n) => cpal::BufferSize::Fixed(n),
            None => cpal::BufferSize::Default,
        },
    };
    let ch = channels as usize;
    let master_out = cfg.master_out.filter(|m| m[0] < ch && m[1] < ch).unwrap_or([0, 1.min(ch - 1)]);
    let cue_out = cfg.cue_out.filter(|c| c[0] < ch && c[1] < ch && *c != master_out);
    {
        let mut e = engine.lock();
        e.set_sample_rate(sr as f64);
        e.master_out = master_out;
        e.cue_out = cue_out;
    }
    let eng = engine.clone();
    let stream = device.build_output_stream(
        &config,
        move |data: &mut [f32], _| eng.lock().process(data, ch),
        {
            let dead = dead.clone();
            move |e| {
                eprintln!("audio stream error: {e}");
                // device unplugged / invalidated: let the audio thread reopen
                let _ = dead.try_send(());
            }
        },
        None,
    )?;
    stream.play()?;
    let info = AudioInfo {
        device: name.clone(),
        sample_rate: sr,
        channels: ch,
        buffer_size: cfg.buffer_size,
        latency_ms: cfg.buffer_size.map(|b| b as f64 / sr as f64 * 1000.0),
    };
    let mut st = status.lock();
    st.sample_rate = sr;
    st.output = name;
    st.channels = ch;
    st.buffer_size = cfg.buffer_size;
    st.master_out = master_out;
    st.cue_out = cue_out;
    st.audio_error = None;
    Ok((stream, info))
}

/// Starts the engine. The output stream lives on a dedicated thread (cpal streams are
/// !Send on macOS); that thread also handles reconfiguration requests.
pub fn start(initial: AudioConfig) -> Result<EngineHandle> {
    let (tx, rx) = bounded::<Cmd>(1024);
    let (gtx, grx) = bounded::<Arc<TrackBuf>>(64);
    let (rtx, rrx) = bounded::<Reconfig>(4);
    let status = Arc::new(Mutex::new(EngineStatus { limiter: true, cue_mix: 0.5, master_out: [0, 1], ..Default::default() }));

    std::thread::Builder::new().name("engine-gc".into()).spawn(move || for b in grx { drop(b) })?;

    let st = status.clone();
    std::thread::Builder::new().name("audio-out".into()).spawn(move || {
        let engine = Arc::new(Mutex::new(Engine::new(48000.0, rx, gtx, st.clone())));
        let (dead_tx, dead_rx) = bounded::<()>(8);
        let mut cfg_now = initial.clone();
        let mut current = match open_stream(&engine, &st, &initial, &dead_tx) {
            Ok((s, _)) => Some(s),
            Err(e) => {
                // configured device missing (e.g. controller unplugged): fall back to default
                st.lock().audio_error = Some(e.to_string());
                open_stream(&engine, &st, &AudioConfig::default(), &dead_tx).map(|(s, _)| s).ok()
            }
        };
        loop {
            crossbeam_channel::select! {
                recv(rrx) -> msg => {
                    let Ok((cfg, reply)) = msg else { break };
                    drop(current.take()); // close the old device first
                    match open_stream(&engine, &st, &cfg, &dead_tx) {
                        Ok((s, info)) => {
                            current = Some(s);
                            cfg_now = cfg;
                            let _ = reply.send(Ok(info));
                        }
                        Err(e) => {
                            st.lock().audio_error = Some(e.to_string());
                            current = open_stream(&engine, &st, &AudioConfig::default(), &dead_tx).map(|(s, _)| s).ok();
                            let _ = reply.send(Err(e.to_string()));
                        }
                    }
                }
                recv(dead_rx) -> _ => {
                    // the device went away under us: retry it, else system default
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    while dead_rx.try_recv().is_ok() {}
                    drop(current.take());
                    current = match open_stream(&engine, &st, &cfg_now, &dead_tx) {
                        Ok((s, _)) => Some(s),
                        Err(e) => {
                            st.lock().audio_error = Some(format!("output lost ({e}); using system default"));
                            open_stream(&engine, &st, &AudioConfig::default(), &dead_tx).map(|(s, _)| s).ok()
                        }
                    };
                }
            }
        }
    })?;
    Ok(EngineHandle { tx, reconfig: rtx, status })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;
    use crate::automix::{self, Style, TransitionPlan};

    fn fake_analysis(bpm: f64, first_beat: f64, bars: usize) -> Analysis {
        Analysis {
            bpm,
            first_beat,
            duration: first_beat + bars as f64 * 240.0 / bpm,
            key: "Am".into(),
            camelot: "8A".into(),
            bars,
            bar_energy: vec![1.0; bars],
            bar_bass: vec![1.0; bars],
            sections: vec![],
            mix_in_bar: 0,
            mix_out_bar: bars.saturating_sub(24),
            energy: 5.0,
            brightness: 0.3,
            loudness_db: -10.0,
            grid_orig: None,
            phrase_group: Vec::new(),
        }
    }

    fn buf(id: i64, a: &Analysis, sr: u32) -> Arc<TrackBuf> {
        let frames = (a.duration * sr as f64) as usize;
        Arc::new(TrackBuf { track_id: id, samples: Arc::new(vec![0.1; frames * 2]), sr, bpm: a.bpm, first_beat: a.first_beat })
    }

    #[test]
    fn eq3_sums_flat_and_kills_deep() {
        let sr = 48000.0;
        let tone = |hz: f64, g: (f32, f32, f32)| -> f32 {
            let mut eq = Eq3::default();
            eq.set(sr);
            let (mut ei, mut eo) = (0.0f64, 0.0f64);
            for n in 0..(sr as usize) {
                let x = (2.0 * std::f64::consts::PI * hz * n as f64 / sr).sin() as f32;
                let (l, m, h) = eq.run(0, x);
                if n > sr as usize / 2 {
                    ei += (x * x) as f64;
                    eo += ((l * g.0 + m * g.1 + h * g.2) as f64).powi(2);
                }
            }
            (10.0 * (eo / ei).log10()) as f32
        };
        for hz in [40.0, 100.0, 200.0, 800.0, 2500.0, 8000.0] {
            assert!(tone(hz, (1.0, 1.0, 1.0)).abs() < 0.1, "flat at {hz} Hz");
        }
        assert!(tone(60.0, (0.0, 1.0, 1.0)) < -35.0, "low kill at 60 Hz");
        assert!(tone(100.0, (0.0, 1.0, 1.0)) < -22.0, "low kill at 100 Hz");
        assert!(tone(10000.0, (1.0, 1.0, 0.0)) < -30.0, "high kill at 10 kHz");
    }

    #[test]
    fn the_outgoing_vocal_rides_over_the_new_drop() {
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(48000.0, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        let fa = fake_analysis(128.0, 0.2, 40);
        let ta = fake_analysis(128.0, 0.4, 64);
        let (b1, b2) = (buf(1, &fa, 44100), buf(2, &ta, 44100));
        tx.send(Cmd::Load { deck: 0, buf: b1.clone(), pos_sec: fa.first_beat + 10.0 * 240.0 / 128.0 }).unwrap();
        tx.send(Cmd::Load { deck: 1, buf: b2.clone(), pos_sec: 0.0 }).unwrap();
        tx.send(Cmd::SetStems { deck: 0, track_id: 1, vocals: b1.clone(), music: b1, valid: vec![] }).unwrap();
        tx.send(Cmd::SetStems { deck: 1, track_id: 2, vocals: b2.clone(), music: b2, valid: vec![] }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let plan = TransitionPlan {
            from_track_id: 1, to_track_id: 2, style: Style::BassSwap, length_bars: Some(8.0), mix_out_bar: Some(12.0), mix_in_bar: Some(0.0),
            bass_swap_bar: Some(6.0), automation: vec![], notes: String::new(), source: "ai".into(), fx: Some(vec![]), vocal_carry: None, key_shift: None, vocal_out: false,
        };
        let mut r = automix::resolve(&plan, &fa, &ta, 128.0);
        r.vocal_carry = true;
        tx.send(Cmd::Arm(Box::new(automix::compile(9, &plan, &r, &ta, 0, 1)))).unwrap();
        let mut data = vec![0f32; 512 * 2];
        let (mut before, mut carried) = (false, false);
        for _ in 0..4000 {
            e.process(&mut data, 2);
            if let Some((t, TState::Running { elapsed_sec })) = &e.trans {
                let eb = elapsed_sec * 128.0 / 60.0;
                let (o, i) = (e.decks[0].stem_target, e.decks[1].stem_target);
                if eb > 4.0 && eb < 20.0 {
                    assert_eq!((o, i[0]), ([1.0, 1.0], 0.0), "build: outgoing whole, incoming without vocals");
                    before = true;
                }
                if eb > 26.0 && eb < 27.5 {
                    assert!(o[0] == 1.0 && i[0] == 0.0, "after the swap: the outgoing vocal over the new drop");
                    assert!(o[1] > 0.0 && o[1] < 0.5, "the outgoing music fading out under it, {}", o[1]);
                    assert!(e.decks[0].params[Param::Volume as usize] > 0.99);
                    carried = true;
                }
                let _ = t;
            }
            if e.last_done == 9 {
                break;
            }
        }
        assert!(before && carried, "stages seen: build {before}, carry {carried}");
        assert_eq!(e.last_done, 9);
        assert_eq!((e.decks[0].stem_target, e.decks[1].stem_target), ([1.0, 1.0], [1.0, 1.0]), "VOCALS / MUSIC settings restored");
    }

    fn armed_engine() -> (Engine, crossbeam_channel::Sender<Cmd>) {
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let e = Engine::new(48000.0, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        let fa = fake_analysis(174.0, 0.21, 40);
        let ta = fake_analysis(172.0, 0.5, 64);
        tx.send(Cmd::Load { deck: 0, buf: buf(1, &fa, 44100), pos_sec: fa.first_beat + 10.0 * 240.0 / 174.0 }).unwrap();
        tx.send(Cmd::Load { deck: 1, buf: buf(2, &ta, 44100), pos_sec: 0.0 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let plan = TransitionPlan {
            from_track_id: 1,
            to_track_id: 2,
            style: Style::BassSwap,
            length_bars: Some(8.0),
            mix_out_bar: Some(12.0),
            mix_in_bar: Some(0.0),
            bass_swap_bar: None,
            automation: vec![],
            notes: String::new(),
            source: "ai".into(), fx: None, vocal_carry: None, key_shift: None, vocal_out: false,
        };
        let r = automix::resolve(&plan, &fa, &ta, 174.0);
        tx.send(Cmd::Arm(Box::new(automix::compile(7, &plan, &r, &ta, 0, 1)))).unwrap();
        (e, tx)
    }

    #[test]
    fn an_armed_mix_never_fires_into_a_deck_the_dj_started() {
        let (mut e, tx) = armed_engine();
        let mut data = vec![0f32; 512 * 2];
        for _ in 0..20 {
            e.process(&mut data, 2);
        }
        // the DJ starts deck 2 themselves, well before the planned mix point
        tx.send(Cmd::Play(1)).unwrap();
        e.process(&mut data, 2);
        let pos = e.decks[1].pos;
        for _ in 0..1500 {
            e.process(&mut data, 2);
        }
        assert!(e.decks[0].beat() > 52.0, "played past the planned mix point (beat {})", e.decks[0].beat());
        assert!(matches!(e.trans, Some((_, TState::Armed))), "the mix fired into the DJ's deck");
        assert!(e.decks[1].pos > pos, "the DJ's deck kept playing from where they started it");
        assert_eq!(e.master, 0);
    }

    #[test]
    fn stopping_the_incoming_track_calls_the_mix_off_and_keeps_the_music_going() {
        let (mut e, tx) = armed_engine();
        let mut data = vec![0f32; 512 * 2];
        let mut i = 0;
        while !e.running() && i < 4000 {
            e.process(&mut data, 2);
            i += 1;
        }
        assert!(e.running(), "the mix never started");
        for _ in 0..200 {
            e.process(&mut data, 2);
        }
        // a few bars in, the DJ stops the incoming deck and grabs the outgoing EQ
        tx.send(Cmd::SetParam { deck: 0, param: Param::EqHigh, value: 0.3 }).unwrap();
        tx.send(Cmd::Pause(1)).unwrap();
        for _ in 0..50 {
            e.process(&mut data, 2);
        }
        assert!(e.trans.is_none(), "the mix should be off");
        assert_eq!(e.last_aborted, 7);
        assert_eq!(e.last_done, 0, "a called-off mix isn't a finished one");
        assert!(e.decks[0].playing, "the outgoing track must keep playing");
        assert_eq!(e.master, 0);
        assert!((e.decks[0].params[Param::Volume as usize] - 1.0).abs() < 1e-6, "outgoing volume back to full");
        assert!((e.decks[0].params[Param::EqLow as usize] - Param::EqLow.default_value()).abs() < 1e-6, "outgoing bass back");
        assert!((e.decks[0].params[Param::EqHigh as usize] - 0.3).abs() < 1e-6, "the DJ's own EQ move is kept");
    }

    #[test]
    fn transition_fires_on_beat_and_hands_over() {
        let out_sr = 48000.0;
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(out_sr, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        let fa = fake_analysis(174.0, 0.21, 40);
        let ta = fake_analysis(172.0, 0.5, 64);
        tx.send(Cmd::Load { deck: 0, buf: buf(1, &fa, 44100), pos_sec: fa.first_beat + 10.0 * 240.0 / 174.0 }).unwrap();
        tx.send(Cmd::Load { deck: 1, buf: buf(2, &ta, 44100), pos_sec: 0.0 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let plan = TransitionPlan {
            from_track_id: 1,
            to_track_id: 2,
            style: Style::BassSwap,
            length_bars: Some(8.0),
            mix_out_bar: Some(12.0),
            mix_in_bar: Some(0.0),
            bass_swap_bar: None,
            automation: vec![],
            notes: String::new(),
            source: "ai".into(), fx: None, vocal_carry: None, key_shift: None, vocal_out: false,
        };
        let r = automix::resolve(&plan, &fa, &ta, 174.0);
        assert!(r.tempo_synced);
        let c = automix::compile(7, &plan, &r, &ta, 0, 1);
        tx.send(Cmd::Arm(Box::new(c))).unwrap();

        let mut data = vec![0f32; 512 * 2];
        let mut started_at: Option<(f64, f64)> = None;
        let mut swapped = false;
        let mut echoed = false;
        for _ in 0..4000 {
            e.process(&mut data, 2);
            if started_at.is_none() && e.decks[1].playing {
                started_at = Some((e.decks[0].beat(), e.decks[1].beat()));
            }
            if started_at.is_some() && !swapped && e.decks[1].params[Param::EqLow as usize] > 0.9 && e.decks[0].playing {
                swapped = true;
                // both decks phase-locked: fractional beat positions match
                let fa_ = e.decks[0].beat().rem_euclid(1.0);
                let fb_ = e.decks[1].beat().rem_euclid(1.0);
                let d = (fa_ - fb_).abs().min(1.0 - (fa_ - fb_).abs());
                assert!(d < 0.02, "phase drift {d}");
            }
            echoed |= e.decks[0].fx.st.on && e.decks[0].fx.st.kind == crate::fx::FxKind::Echo;
            if e.last_done == 7 {
                break;
            }
        }
        let (from_beat, to_beat) = started_at.expect("incoming never started");
        println!("started at outgoing beat {from_beat:.4}, incoming beat {to_beat:.4}");
        assert!((from_beat - 48.0).abs() < 0.05, "fired at {from_beat}");
        assert!(to_beat.abs() < 0.05, "incoming started at beat {to_beat}");
        assert!(swapped, "bass never swapped");
        assert!(echoed, "the outgoing track never echoed out");
        assert!(!e.decks[0].fx.st.on, "echo switched off at the end (its tail rings on)");
        assert_eq!(e.last_done, 7, "transition never completed");
        assert_eq!(e.master, 1);
        assert!(!e.decks[0].playing);
        assert!((e.decks[1].rate - 174.0 / 172.0).abs() < 1e-6);
        assert!((e.decks[1].params[Param::Volume as usize] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn vocals_and_music_toggles_isolate_the_parts() {
        // original = vocals (1 kHz) + music (100 Hz); stems at 44.1 kHz under a 48 kHz original
        let sr = 48000.0;
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(sr, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        e.master_out = [0, 1];
        e.cue_out = None;
        let tone = |f: f64, rate: u32| -> Vec<f32> {
            (0..rate as usize * 3).flat_map(|i| {
                let x = (0.25 * (2.0 * std::f64::consts::PI * f * i as f64 / rate as f64).sin()) as f32;
                [x, x]
            }).collect()
        };
        let orig: Vec<f32> = tone(1000.0, 48000).iter().zip(tone(100.0, 48000)).map(|(a, b)| a + b).collect();
        let tb = |samples: Vec<f32>, rate: u32| Arc::new(TrackBuf { track_id: 1, samples: Arc::new(samples), sr: rate, bpm: 120.0, first_beat: 0.0 });
        tx.send(Cmd::Load { deck: 0, buf: tb(orig, 48000), pos_sec: 0.0 }).unwrap();
        tx.send(Cmd::SetStems { deck: 0, track_id: 1, vocals: tb(tone(1000.0, 44100), 44100), music: tb(tone(100.0, 44100), 44100), valid: vec![] }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let band = |d: &[f32], f: f64| -> f64 {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, x) in d.chunks(2).enumerate() {
                let w = 2.0 * std::f64::consts::PI * f * n as f64 / sr;
                re += x[0] as f64 * w.cos();
                im -= x[0] as f64 * w.sin();
            }
            (re * re + im * im).sqrt()
        };
        let mut data = vec![0f32; 4800 * 2];
        let mut run = |e: &mut Engine| {
            for _ in 0..3 {
                e.process(&mut data, 2);
            }
            (band(&data, 1000.0), band(&data, 100.0))
        };
        let full = run(&mut e);
        assert!(full.0 > 1.0 && full.1 > 1.0, "{full:?}");
        tx.send(Cmd::SetStemMix { deck: 0, vocals: 0.0, music: 1.0 }).unwrap();
        let inst = run(&mut e);
        assert!(inst.0 < full.0 * 0.03 && inst.1 > full.1 * 0.8, "vocals off: {inst:?} vs {full:?}");
        tx.send(Cmd::SetStemMix { deck: 0, vocals: 1.0, music: 0.0 }).unwrap();
        let acap = run(&mut e);
        assert!(acap.1 < full.1 * 0.03 && acap.0 > full.0 * 0.8, "music off: {acap:?} vs {full:?}");
        // still separating: only the first half second is done, and we're past it → the original plays
        tx.send(Cmd::SetStems { deck: 0, track_id: 1, vocals: tb(tone(1000.0, 44100), 44100), music: tb(tone(100.0, 44100), 44100), valid: vec![[0.0, 0.5]] }).unwrap();
        tx.send(Cmd::SetStemMix { deck: 0, vocals: 0.0, music: 1.0 }).unwrap();
        let partial = run(&mut e);
        assert!(partial.0 > full.0 * 0.8 && partial.1 > full.1 * 0.8, "outside the separated part: {partial:?}");
        // the rest arrives → vocals go
        tx.send(Cmd::SetStems { deck: 0, track_id: 1, vocals: tb(tone(1000.0, 44100), 44100), music: tb(tone(100.0, 44100), 44100), valid: vec![] }).unwrap();
        let later = run(&mut e);
        assert!(later.0 < full.0 * 0.03, "once separated: {later:?}");
        // the queue blends into the next song: the outgoing song fades out still without vocals
        let silent = Arc::new(TrackBuf { track_id: 2, samples: Arc::new(vec![0.0; 48000 * 2 * 8]), sr: 48000, bpm: 120.0, first_beat: 0.0 });
        tx.send(Cmd::SetNext { deck: 0, item: Some(Box::new(DeckItem { uid: 7, buf: silent, start_sec: 0.0, end_sec: 8.0, segment: false, fade_beats: 8.0, sync_range: 0.08, stems: None })) }).unwrap();
        e.process(&mut vec![0f32; 128], 2);
        e.fire_next(0, true);
        assert!(e.decks[0].tail.as_ref().is_some_and(|t| t.stems.is_some()), "the tail keeps its stems");
        let fading = run(&mut e);
        assert!(fading.0 < full.0 * 0.03 && fading.1 > full.1 * 0.3, "fade-out brought the vocals back: {fading:?} vs {full:?}");
        // the setting belongs to the deck: a new song keeps it (and gets its own stems)
        tx.send(Cmd::Load { deck: 0, buf: tb(tone(100.0, 48000), 48000), pos_sec: 0.0 }).unwrap();
        e.process(&mut vec![0f32; 128], 2);
        assert_eq!(e.decks[0].stem_target, [0.0, 1.0]);
        assert!(e.decks[0].stems.is_none());
    }

    #[test]
    fn mixing_into_a_playing_lyric_loop_hands_over() {
        let sr = 48000.0;
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(sr, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        e.master_out = [0, 1];
        e.cue_out = None;
        let fa = fake_analysis(128.0, 0.0, 64);
        let ta = fake_analysis(128.0, 0.0, 64);
        let bar = 240.0 / 128.0;
        tx.send(Cmd::Load { deck: 0, buf: buf(1, &fa, 48000), pos_sec: 4.0 * bar }).unwrap();
        tx.send(Cmd::Load { deck: 1, buf: buf(2, &ta, 48000), pos_sec: 27.0 * bar }).unwrap();
        // deck 2: a 2-bar vocals-only lyric loop
        tx.send(Cmd::SetRegion { deck: 1, uid: 9, start_sec: 27.0 * bar, end_sec: 29.0 * bar, segment: true, fade_beats: 4.0 }).unwrap();
        tx.send(Cmd::SetRepeat { deck: 1, on: true }).unwrap();
        tx.send(Cmd::SetStemMix { deck: 1, vocals: 1.0, music: 0.0 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        tx.send(Cmd::Play(1)).unwrap();
        let mut data = vec![0f32; 480 * 2];
        for _ in 0..100 {
            e.process(&mut data, 2); // 1 s
        }
        let plan = TransitionPlan {
            from_track_id: 1,
            to_track_id: 2,
            style: Style::BassSwap,
            length_bars: Some(4.0),
            mix_out_bar: None,
            mix_in_bar: None,
            bass_swap_bar: None,
            automation: vec![],
            notes: String::new(),
            source: "user".into(), fx: None, vocal_carry: None, key_shift: None, vocal_out: false,
        };
        let r = automix::resolve(&plan, &fa, &ta, 128.0);
        let mut c = automix::compile(3, &plan, &r, &ta, 0, 1);
        c.trigger_beat = ((e.decks[0].beat() + 0.25) / 4.0).ceil() * 4.0;
        c.keep_in = true;
        c.lanes.retain(|l| !(l.deck == 1 && l.param == Param::Volume));
        c.stem_lanes.retain(|l| l.0 != 1);
        tx.send(Cmd::Arm(Box::new(c))).unwrap();
        let (mut fired, mut prev) = (false, e.decks[1].pos);
        for _ in 0..1200 {
            e.process(&mut data, 2);
            let d = &e.decks[1];
            assert!(d.playing, "the loop deck keeps playing");
            assert!(d.pos >= prev, "no jump: it keeps its place ({} → {})", prev, d.pos);
            prev = d.pos;
            if !fired && !d.repeat {
                fired = true;
                assert_eq!(d.stem_target, [1.0, 1.0], "music back");
                assert!(d.region.is_some_and(|rg| !rg.segment), "let go of the loop");
            }
        }
        assert!(fired, "the mix started");
        assert!(!e.decks[0].playing, "the other deck mixed out");
        assert_eq!(e.master, 1);
        assert!(e.decks[1].pos / 48000.0 > 29.0 * bar + 1.0, "played on past the old loop end");
    }

    fn perf_engine() -> (Engine, crossbeam_channel::Sender<Cmd>) {
        let (tx, rx) = bounded(256);
        let (gtx, grx) = bounded(4096);
        std::mem::forget(grx);
        let mut e = Engine::new(48000.0, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        e.master_out = [0, 1];
        e.cue_out = None;
        (e, tx)
    }

    /// 120 BPM at 48 kHz: a beat = 24000 frames; first beat at 0.
    fn tone_buf(id: i64, f: f64, secs: f64, clicks: bool) -> Arc<TrackBuf> {
        let sr = 48000.0;
        let n = (secs * sr) as usize;
        let samples = (0..n)
            .flat_map(|i| {
                let t = i as f64 / sr;
                let mut x = 0.2 * (2.0 * std::f64::consts::PI * f * t).sin();
                if clicks && i % 24000 < 48 {
                    x += 0.9;
                }
                let x = x as f32;
                [x, x]
            })
            .collect();
        Arc::new(TrackBuf { track_id: id, samples: Arc::new(samples), sr: 48000, bpm: 120.0, first_beat: 0.0 })
    }

    fn run_secs(e: &mut Engine, secs: f64) -> Vec<f32> {
        let mut out = vec![];
        let mut data = vec![0f32; 480 * 2];
        for _ in 0..(secs * 100.0) as usize {
            e.process(&mut data, 2);
            out.extend(data.chunks(2).map(|c| c[0]));
        }
        out
    }

    fn freq(x: &[f32], sr: f64) -> f64 {
        // zero crossings of a (mostly) pure tone
        let z = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        z as f64 / (x.len() as f64 / sr)
    }

    #[test]
    fn key_shift_transposes_and_keeps_the_tempo() {
        let (mut e, tx) = perf_engine();
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(1, 440.0, 30.0, false), pos_sec: 1.0 }).unwrap();
        tx.send(Cmd::SetKeyShift { deck: 0, semis: 2.0 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let out = run_secs(&mut e, 2.0);
        let f = freq(&out[24000..], 48000.0);
        let want = 440.0 * 2f64.powf(2.0 / 12.0);
        assert!((f - want).abs() < 5.0, "+2 semitones: {f} Hz, want {want:.1}");
        let before = e.decks[0].pos;
        run_secs(&mut e, 1.0);
        assert!(((e.decks[0].pos - before) / 48000.0 - 1.0).abs() < 0.01, "tempo unchanged");
        // a new track on the deck starts unshifted
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(2, 440.0, 30.0, false), pos_sec: 1.0 }).unwrap();
        run_secs(&mut e, 0.1);
        assert_eq!(e.decks[0].semis, 0.0);
    }

    #[test]
    fn the_hook_loops_over_the_new_drop() {
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(48000.0, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        let fa = fake_analysis(128.0, 0.2, 40);
        let ta = fake_analysis(128.0, 0.4, 64);
        let (b1, b2) = (buf(1, &fa, 44100), buf(2, &ta, 44100));
        tx.send(Cmd::Load { deck: 0, buf: b1.clone(), pos_sec: fa.first_beat + 10.0 * 240.0 / 128.0 }).unwrap();
        tx.send(Cmd::Load { deck: 1, buf: b2.clone(), pos_sec: 0.0 }).unwrap();
        tx.send(Cmd::SetStems { deck: 0, track_id: 1, vocals: b1.clone(), music: b1, valid: vec![] }).unwrap();
        tx.send(Cmd::SetStems { deck: 1, track_id: 2, vocals: b2.clone(), music: b2, valid: vec![] }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let plan = TransitionPlan {
            from_track_id: 1, to_track_id: 2, style: Style::BassSwap, length_bars: Some(8.0), mix_out_bar: Some(12.0), mix_in_bar: Some(0.0),
            bass_swap_bar: Some(6.0), automation: vec![], notes: String::new(), source: "ai".into(), fx: Some(vec![]), vocal_carry: None, key_shift: None, vocal_out: false,
        };
        let mut r = automix::resolve(&plan, &fa, &ta, 128.0);
        let bar = 240.0 / 128.0;
        // hook = bars 14-16 of the outgoing track; the swap is at its bar 18; the mix runs 8 bars past it
        r.vocal_carry = true;
        r.key_shift = 1;
        r.hook_loop_sec = Some([fa.first_beat + 14.0 * bar, fa.first_beat + 16.0 * bar]);
        r.length_bars = 14.0;
        tx.send(Cmd::Arm(Box::new(automix::compile(4, &plan, &r, &ta, 0, 1)))).unwrap();
        let mut data = vec![0f32; 512 * 2];
        let mut max_after = 0.0f64;
        let mut looped = false;
        for _ in 0..6000 {
            e.process(&mut data, 2);
            if let Some((_, TState::Running { elapsed_sec })) = &e.trans {
                let eb = elapsed_sec * 128.0 / 60.0;
                assert_eq!(e.decks[1].semis, 1.0, "incoming shifted for the whole mix");
                if eb > 6.0 * 4.0 + 1.0 {
                    let b = e.decks[0].beat() / 4.0;
                    max_after = max_after.max(b);
                    looped |= b < 15.0;
                }
            }
            if e.last_done == 4 {
                break;
            }
        }
        assert_eq!(e.last_done, 4);
        assert!(looped, "the outgoing went back to its hook");
        assert!(max_after < 16.05, "and stayed in it: reached bar {max_after}");
        assert!(!e.decks[0].mloop_on, "loop cleared when the mix ended");
        assert_eq!(e.decks[1].semis, 1.0, "the shift stays on the new track");
    }

    #[test]
    fn key_lock_keeps_the_pitch_and_the_beat() {
        let (mut e, tx) = perf_engine();
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(1, 440.0, 30.0, false), pos_sec: 1.0 }).unwrap();
        tx.send(Cmd::SetRate { deck: 0, rate: 1.1 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let plain = run_secs(&mut e, 2.0);
        let f_plain = freq(&plain[24000..], 48000.0);
        assert!((f_plain - 484.0).abs() < 4.0, "without key lock the pitch rises: {f_plain}");
        tx.send(Cmd::SetKeyLock { deck: 0, on: true }).unwrap();
        let locked = run_secs(&mut e, 2.0);
        let f_locked = freq(&locked[24000..], 48000.0);
        assert!((f_locked - 440.0).abs() < 4.0, "key lock keeps 440 Hz: {f_locked}");
        // still at +10% tempo: 2 s of output = 2.2 s of song
        let before = e.decks[0].pos;
        run_secs(&mut e, 1.0);
        let moved = (e.decks[0].pos - before) / 48000.0;
        assert!((moved - 1.1).abs() < 0.01, "tempo kept: {moved}");

        // beats land where the playhead says: clicks every beat, heard on the beat
        let (mut e, tx) = perf_engine();
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(2, 0.0, 30.0, true), pos_sec: 2.0 }).unwrap();
        tx.send(Cmd::SetRate { deck: 0, rate: 1.1 }).unwrap();
        tx.send(Cmd::SetKeyLock { deck: 0, on: true }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let mut data = vec![0f32; 480 * 2];
        let mut worst = 0.0f64;
        let mut seen = 0;
        for _ in 0..600 {
            let beat0 = e.decks[0].beat();
            e.process(&mut data, 2);
            for (i, c) in data.chunks(2).enumerate() {
                if c[0] > 0.3 {
                    // the beat position the playhead reports for this output sample
                    let b = beat0 + i as f64 / 48000.0 * 2.0 * 1.1;
                    let off = (b - b.round()).abs() * 0.5 / 1.1; // seconds
                    worst = worst.max(off);
                    seen += 1;
                    break;
                }
            }
        }
        assert!(seen > 5, "clicks heard: {seen}");
        assert!(worst < 0.006, "key-locked beats are on the playhead's beat (worst {:.1} ms)", worst * 1000.0);
    }

    #[test]
    fn loops_jumps_reverse_and_slip() {
        let (mut e, tx) = perf_engine();
        let bf = 24000.0;
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(1, 220.0, 60.0, false), pos_sec: 10.3 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        run_secs(&mut e, 0.1);
        // auto loop 4 beats, quantized: from the beat at or before the playhead
        tx.send(Cmd::AutoLoop { deck: 0, beats: 4.0, quantize: true }).unwrap();
        run_secs(&mut e, 5.0);
        let [s, en] = e.decks[0].mloop.unwrap();
        assert_eq!((s, en - s), (20.0 * bf, 4.0 * bf), "starts on beat 20 (10.0 s), 4 beats");
        assert!(e.decks[0].pos >= s && e.decks[0].pos < en, "still inside the loop after 5 s");
        // halve, then move it a loop-length forward (the playhead goes with it)
        tx.send(Cmd::LoopResize { deck: 0, factor: 0.5 }).unwrap();
        run_secs(&mut e, 0.01);
        assert_eq!(e.decks[0].mloop.unwrap()[1] - s, 2.0 * bf);
        tx.send(Cmd::LoopMove { deck: 0, beats: 0.0 }).unwrap();
        run_secs(&mut e, 2.0);
        let [s2, e2] = e.decks[0].mloop.unwrap();
        assert_eq!(s2, s + 2.0 * bf);
        assert!(e.decks[0].pos >= s2 && e.decks[0].pos < e2);
        // exit: plays on past the loop
        tx.send(Cmd::Reloop { deck: 0 }).unwrap();
        run_secs(&mut e, 2.0);
        assert!(e.decks[0].pos > e2, "left the loop");
        // same size twice = off
        tx.send(Cmd::AutoLoop { deck: 0, beats: 1.0, quantize: true }).unwrap();
        tx.send(Cmd::AutoLoop { deck: 0, beats: 1.0, quantize: true }).unwrap();
        run_secs(&mut e, 0.01);
        assert!(!e.decks[0].mloop_on);
        // LOOP IN / OUT
        tx.send(Cmd::LoopIn { deck: 0, quantize: true }).unwrap();
        run_secs(&mut e, 1.6);
        tx.send(Cmd::LoopOut { deck: 0, quantize: true }).unwrap();
        run_secs(&mut e, 3.0);
        let [a, b] = e.decks[0].mloop.unwrap();
        assert!(e.decks[0].mloop_on && (b - a - 3.0 * bf).abs() < 1.0, "in/out made a {}-beat loop", (b - a) / bf);
        tx.send(Cmd::Reloop { deck: 0 }).unwrap();

        // beat jump
        let p = e.decks[0].pos;
        tx.send(Cmd::BeatJump { deck: 0, beats: 16.0 }).unwrap();
        run_secs(&mut e, 0.01);
        assert!((e.decks[0].pos - p - 16.0 * bf - 480.0).abs() < 2.0, "jumped 16 beats");

        // reverse
        tx.send(Cmd::SetReverse { deck: 0, on: true }).unwrap();
        let p = e.decks[0].pos;
        run_secs(&mut e, 1.0);
        assert!((p - e.decks[0].pos - 48000.0).abs() < 2.0, "played a second backwards");
        tx.send(Cmd::SetReverse { deck: 0, on: false }).unwrap();

        // censor: backwards while held, then on where it would have been
        run_secs(&mut e, 0.01);
        let p = e.decks[0].pos;
        tx.send(Cmd::Censor { deck: 0, on: true }).unwrap();
        run_secs(&mut e, 1.0);
        assert!(e.decks[0].pos < p);
        tx.send(Cmd::Censor { deck: 0, on: false }).unwrap();
        run_secs(&mut e, 0.5);
        assert!((e.decks[0].pos - p - 1.5 * 48000.0).abs() < 600.0, "censor slips back to where it'd be");

        // slip + loop: loop 1 beat for 3 s, exit → 3 s further on
        tx.send(Cmd::SetSlip { deck: 0, on: true }).unwrap();
        run_secs(&mut e, 0.01);
        let p = e.decks[0].pos;
        tx.send(Cmd::AutoLoop { deck: 0, beats: 1.0, quantize: false }).unwrap();
        run_secs(&mut e, 3.0);
        assert!(e.decks[0].shadow.is_some());
        tx.send(Cmd::Reloop { deck: 0 }).unwrap();
        run_secs(&mut e, 0.01);
        assert!((e.decks[0].pos - p - 3.01 * 48000.0).abs() < 600.0, "slip: carried on as if it never looped ({} s off)", (e.decks[0].pos - p) / 48000.0 - 3.01);
        // a new song clears loops but keeps slip / key lock
        tx.send(Cmd::SetKeyLock { deck: 0, on: true }).unwrap();
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(3, 220.0, 20.0, false), pos_sec: 0.0 }).unwrap();
        run_secs(&mut e, 0.01);
        assert!(e.decks[0].mloop.is_none() && e.decks[0].slip && e.decks[0].keylock);
    }

    #[test]
    fn a_grid_edit_keeps_the_deck_playing_where_it_is() {
        let (mut e, tx) = perf_engine();
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(7, 220.0, 30.0, false), pos_sec: 5.0 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        run_secs(&mut e, 0.5);
        let (p, b) = (e.decks[0].pos, e.decks[0].beat());
        assert!((b - 11.0).abs() < 0.01);
        // the grid was 20 ms late: same audio, same playhead, beats move
        tx.send(Cmd::SetGrid { deck: 0, track_id: 7, bpm: 120.0, first_beat: 0.02 }).unwrap();
        tx.send(Cmd::SetGrid { deck: 0, track_id: 99, bpm: 60.0, first_beat: 0.0 }).unwrap(); // another song: ignored
        e.process(&mut vec![0f32; 2], 2);
        assert!((e.decks[0].pos - p).abs() < 2.0, "didn't move");
        assert!((e.decks[0].beat() - (b - 0.04)).abs() < 0.001, "beat now reads 0.04 earlier");
        assert_eq!(e.decks[0].buf.as_ref().unwrap().bpm, 120.0);
        assert!(e.decks[0].playing);
    }

    #[test]
    fn sampler_pads_land_on_the_beat() {
        let (mut e, tx) = perf_engine();
        // a silent deck playing at 120 BPM (a beat = 0.5 s) as the master
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(1, 0.0, 30.0, false), pos_sec: 1.1 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let click = Arc::new(TrackBuf { track_id: 0, samples: Arc::new([vec![0.9f32; 2 * 48], vec![0.0; 2 * 4800]].concat()), sr: 48000, bpm: 0.0, first_beat: 0.0 });
        tx.send(Cmd::SamplerSet { slot: 3, buf: Some(click), gain: 1.0, looped: false, sync: true }).unwrap();
        run_secs(&mut e, 0.05);
        let beat_before = e.decks[0].beat();
        tx.send(Cmd::SamplerPlay { slot: 3 }).unwrap();
        let out = run_secs(&mut e, 1.0);
        let first = out.iter().position(|x| x.abs() > 0.3).expect("the pad played");
        // where the next whole beat was, from the press
        let want = ((beat_before.ceil() - beat_before) * 0.5 * 48000.0) as usize;
        assert!((first as i64 - want as i64).abs() <= 2, "on the beat: {first} vs {want}");
    }

    #[test]
    fn echo_out_rings_after_the_fader_closes() {
        let (mut e, tx) = perf_engine();
        tx.send(Cmd::Load { deck: 0, buf: tone_buf(1, 220.0, 30.0, false), pos_sec: 1.0 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        tx.send(Cmd::SetFx { deck: 0, kind: crate::fx::FxKind::Echo, beats: 1.0, level: 0.7, on: true, off_after_sec: Some(0.5), at_beat: None }).unwrap();
        run_secs(&mut e, 1.0);
        assert!(!e.decks[0].fx.st.on, "timed off");
        tx.send(Cmd::SetParam { deck: 0, param: Param::Volume, value: 0.0 }).unwrap();
        tx.send(Cmd::Pause(0)).unwrap();
        run_secs(&mut e, 0.1);
        let tail = run_secs(&mut e, 1.0);
        let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
        assert!(rms > 0.005, "echo still ringing with the deck stopped and faded out: {rms}");
        let late = run_secs(&mut e, 31.0);
        assert!(late[late.len() - 4800..].iter().all(|v| v.abs() < 1e-3), "and it dies away");
        assert!(!e.decks[0].fx.active());
    }

    #[test]
    fn loop_fades() {
        let bf = 24000.0; // a beat = 24000 frames
        let g = |p: f64, f: [f32; 2]| loop_fade_gain(p, 0.0, 96000.0, f, bf);
        assert_eq!(g(10.0, [0.0, 0.0]), 1.0, "no fades");
        assert!(g(0.0, [1.0, 0.0]) < 0.01 && g(24000.0, [1.0, 0.0]) > 0.999, "fades in over a beat");
        assert!((g(12000.0, [1.0, 0.0]) - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01, "equal-power halfway");
        assert!(g(95999.0, [0.0, 1.0]) < 0.01 && g(72000.0, [0.0, 1.0]) > 0.999, "fades out over the last beat");
        assert!(g(48000.0, [8.0, 8.0]) > 0.99, "too-long fades are fitted into the loop: full in the middle");
        assert!(g(1000.0, [8.0, 8.0]) < 0.1);
    }

    #[test]
    fn resizing_a_loop_keeps_it_playing() {
        let sr = 48000.0;
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(sr, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        e.master_out = [0, 1];
        e.cue_out = None;
        let a = fake_analysis(128.0, 0.0, 64);
        let bar = 240.0 / 128.0;
        tx.send(Cmd::Load { deck: 1, buf: buf(8, &a, 48000), pos_sec: 27.0 * bar }).unwrap();
        tx.send(Cmd::SetRegion { deck: 1, uid: 5, start_sec: 27.0 * bar, end_sec: 29.0 * bar, segment: true, fade_beats: 4.0 }).unwrap();
        tx.send(Cmd::SetRepeat { deck: 1, on: true }).unwrap();
        tx.send(Cmd::Play(1)).unwrap();
        let mut data = vec![0f32; 4800 * 2];
        let mut run = |e: &mut Engine, secs: f64| {
            for _ in 0..(secs * 10.0) as usize {
                e.process(&mut data, 2);
            }
        };
        run(&mut e, 5.0);
        assert!(e.decks[1].playing, "2-bar loop");
        // longer, then shorter with the playhead past the new end, then a start moved by beats
        for (s, en) in [(27.0, 31.0), (27.0, 27.5), (27.5, 28.5)] {
            tx.send(Cmd::SetRegion { deck: 1, uid: 5, start_sec: s * bar, end_sec: en * bar, segment: true, fade_beats: 4.0 }).unwrap();
            run(&mut e, 6.0);
            let d = &e.decks[1];
            let p = d.pos / 48000.0;
            assert!(d.playing, "stopped after resizing to {s}–{en}");
            assert!(p >= s * bar - 0.01 && p <= en * bar + 0.01, "playhead {p} outside {s}–{en}");
        }
    }

    #[test]
    fn cue_routing_and_manual_takeover() {
        let sr = 48000.0;
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(sr, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        e.master_out = [0, 1];
        e.cue_out = Some([2, 3]);
        let fa = fake_analysis(174.0, 0.0, 40);
        let ta = fake_analysis(174.0, 0.0, 40);
        tx.send(Cmd::Load { deck: 0, buf: buf(1, &fa, 48000), pos_sec: 0.0 }).unwrap();
        tx.send(Cmd::Load { deck: 1, buf: buf(2, &ta, 48000), pos_sec: 0.0 }).unwrap();
        // deck 2 previewed in headphones only: fader down, PFL on, cue mix = cue only
        tx.send(Cmd::Play(1)).unwrap();
        tx.send(Cmd::SetParam { deck: 1, param: Param::Volume, value: 0.0 }).unwrap();
        tx.send(Cmd::SetCue { deck: 1, on: true }).unwrap();
        tx.send(Cmd::SetCueMix(0.0)).unwrap();
        let mut data = vec![0f32; 256 * 4];
        for _ in 0..20 {
            e.process(&mut data, 4);
        }
        let last = &data[data.len() - 4..];
        assert!(last[0].abs() < 1e-4 && last[1].abs() < 1e-4, "master should be silent: {last:?}");
        assert!(last[2].abs() > 0.05 && last[3].abs() > 0.05, "headphones should carry deck 2: {last:?}");

        // manual takeover: user grabs deck 2 low EQ during a running transition
        tx.send(Cmd::Pause(1)).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let plan = TransitionPlan {
            from_track_id: 1, to_track_id: 2, style: Style::BassSwap, length_bars: Some(8.0),
            mix_out_bar: Some(1.0), mix_in_bar: Some(0.0), bass_swap_bar: None, automation: vec![], notes: String::new(), source: "ai".into(), fx: None, vocal_carry: None, key_shift: None, vocal_out: false,
        };
        let r = automix::resolve(&plan, &fa, &ta, 174.0);
        tx.send(Cmd::Arm(Box::new(automix::compile(9, &plan, &r, &ta, 0, 1)))).unwrap();
        let mut took_over = false;
        for _ in 0..3000 {
            e.process(&mut data, 4);
            if !took_over && e.running() {
                tx.send(Cmd::SetParam { deck: 1, param: Param::EqLow, value: 0.6 }).unwrap();
                took_over = true;
            }
            if took_over && e.running() {
                // the AI's bass-swap lane must not overwrite the human's value
                assert!((e.decks[1].params[Param::EqLow as usize] - 0.6).abs() < 1e-6 || !e.overrides[1][Param::EqLow as usize]);
            }
            if e.last_done == 9 {
                break;
            }
        }
        assert_eq!(e.last_done, 9);
        assert!((e.decks[1].params[Param::EqLow as usize] - 0.6).abs() < 1e-6, "human value kept after the mix");
        assert!((e.decks[1].params[Param::Volume as usize] - 1.0).abs() < 1e-6, "untouched controls return to neutral");
    }

    #[test]
    fn brake_jump_lands_incoming_on_its_downbeat() {
        let sr = 48000.0;
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(sr, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        let dnb = fake_analysis(174.0, 0.3, 64);
        let house = fake_analysis(128.0, 0.1, 64);
        tx.send(Cmd::Load { deck: 0, buf: buf(1, &dnb, 44100), pos_sec: dnb.first_beat + 10.0 * 240.0 / 174.0 }).unwrap();
        tx.send(Cmd::Load { deck: 1, buf: buf(2, &house, 44100), pos_sec: 0.0 }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        let plan = TransitionPlan {
            from_track_id: 1, to_track_id: 2, style: Style::Brake, length_bars: None,
            mix_out_bar: Some(12.0), mix_in_bar: Some(4.0), bass_swap_bar: None, automation: vec![], notes: String::new(), source: "ai".into(), fx: None, vocal_carry: None, key_shift: None, vocal_out: false,
        };
        let r = automix::resolve(&plan, &dnb, &house, 174.0);
        assert_eq!(r.style, Style::Brake, "brake must survive a big tempo gap");
        assert!(!r.tempo_synced);
        tx.send(Cmd::Arm(Box::new(automix::compile(3, &plan, &r, &house, 0, 1)))).unwrap();
        let mut data = vec![0f32; 256 * 2];
        let mut min_speed = 1.0f32;
        for _ in 0..4000 {
            e.process(&mut data, 2);
            if e.running() {
                min_speed = min_speed.min(e.decks[0].params[Param::Speed as usize]);
                assert!(e.decks[1].params[Param::Volume as usize] < 1e-6, "incoming must stay muted during the brake");
            }
            if e.last_done == 3 {
                break;
            }
        }
        assert_eq!(e.last_done, 3);
        assert!(min_speed < 0.1, "outgoing should slow to a stop, min speed {min_speed}");
        let b = e.decks[1].beat();
        println!("incoming at beat {b:.3} when brake ended (target 16)");
        assert!((b - 16.0).abs() < 0.1, "incoming should be on bar 4's downbeat, was beat {b}");
        assert!((e.decks[1].rate - 1.0).abs() < 1e-9, "no pitch change across a genre jump");
        assert!((e.decks[1].params[Param::Volume as usize] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn deck_queue_layers_segments_over_a_repeating_bed() {
        let sr = 48000.0;
        let (tx, rx) = bounded(64);
        let (gtx, _grx) = bounded(64);
        let mut e = Engine::new(sr, rx, gtx, Arc::new(Mutex::new(EngineStatus::default())));
        // deck 1: a 16-bar techno bed on repeat
        let bed = fake_analysis(130.0, 0.2, 16);
        let bar = |a: &Analysis, n: f64| a.first_beat + n * 240.0 / a.bpm;
        tx.send(Cmd::Load { deck: 0, buf: buf(1, &bed, 44100), pos_sec: bed.first_beat }).unwrap();
        tx.send(Cmd::SetRegion { deck: 0, uid: 0, start_sec: bar(&bed, 0.0), end_sec: bar(&bed, 16.0), segment: false, fade_beats: 16.0 }).unwrap();
        tx.send(Cmd::SetRepeat { deck: 0, on: true }).unwrap();
        tx.send(Cmd::Play(0)).unwrap();
        // run a bit so the bed is mid-bar when deck 2's first item arrives
        let mut data = vec![0f32; 256 * 2];
        for _ in 0..150 {
            e.process(&mut data, 2);
        }
        // deck 2: bars 8–16 of a vocal track at 126 BPM, then bars 32–40 of another at 128
        let v1 = fake_analysis(126.0, 0.35, 64);
        let v2 = fake_analysis(128.0, 0.05, 64);
        let item = |uid, id, a: &Analysis, s: f64, en: f64| {
            Some(Box::new(DeckItem { uid, buf: buf(id, a, 44100), start_sec: bar(a, s), end_sec: bar(a, en), segment: true, fade_beats: 8.0, sync_range: 0.08, stems: None }))
        };
        // item 1 is cued on the empty deck; PLAY comes in on the bed's next bar
        let first = item(11, 2, &v1, 8.0, 16.0).unwrap();
        tx.send(Cmd::Load { deck: 1, buf: first.buf.clone(), pos_sec: first.start_sec }).unwrap();
        tx.send(Cmd::SetRegion { deck: 1, uid: 11, start_sec: first.start_sec, end_sec: first.end_sec, segment: true, fade_beats: 8.0 }).unwrap();
        tx.send(Cmd::PlaySynced { deck: 1, sync_range: 0.08, phrase_bars: 1.0 }).unwrap();
        let rel = |e: &Engine, d: usize, a: &Analysis, seg_start_bar: f64| e.decks[d].beat() - seg_start_bar * 4.0 - 0.0 * a.bpm;
        let phase_err = |x: f64, y: f64| {
            let d = (x - y).rem_euclid(4.0);
            d.min(4.0 - d)
        };
        let mut started1 = false;
        let mut started2 = false;
        let mut max_bed_pos = 0f64;
        let mut faded_out = false;
        for _ in 0..12000 {
            e.process(&mut data, 2);
            max_bed_pos = max_bed_pos.max(e.decks[0].pos / 44100.0);
            assert!(e.decks[0].playing, "the bed must keep looping");
            if !started1 && e.decks[1].playing {
                started1 = true;
                assert!((e.decks[1].rate - 130.0 / 126.0).abs() < 1e-9, "synced to the bed");
                // bar-aligned to the bed: same position within the bar
                let err = phase_err(rel(&e, 1, &v1, 8.0), e.decks[0].beat());
                assert!(err < 0.02, "item 1 bar phase error {err}");
                tx.send(Cmd::SetNext { deck: 1, item: item(12, 3, &v2, 32.0, 40.0) }).unwrap();
            }
            if started1 && !started2 && e.decks[1].item == 12 {
                started2 = true;
                assert!(e.decks[1].tail.is_some(), "crossfade on the same deck");
                let err = phase_err(rel(&e, 1, &v2, 32.0), e.decks[0].beat());
                assert!(err < 0.02, "item 2 bar phase error {err}");
                assert!((e.decks[1].rate - 130.0 / 128.0).abs() < 1e-9);
                // the outgoing item fades during its last 8 beats: there are ≤ 8 left
                let t = e.decks[1].tail.as_ref().unwrap();
                let left = (bar(&v1, 16.0) * 44100.0 - t.pos) / 44100.0 * 126.0 / 60.0;
                assert!(left <= 8.05 && left > 7.0, "fired {left} beats before the segment end");
            }
            if started2 && e.decks[1].ended && e.decks[1].xf.is_none() {
                faded_out = true;
                break;
            }
        }
        assert!(started1 && started2, "queue never advanced ({started1}, {started2})");
        assert!(faded_out, "last segment should fade out and stop at its end");
        assert!(e.decks[1].tail.is_none());
        assert!(max_bed_pos <= bar(&bed, 16.0) + 0.01, "bed looped at its last bar ({max_bed_pos})");
        assert!(e.decks[0].playing);
    }
}

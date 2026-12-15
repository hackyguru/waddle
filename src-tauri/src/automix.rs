//! Transition plans (what the AI writes) and their compilation into engine automation.
//!
//! Plans speak in *bars* on each track's own beat grid (bar 0 = first downbeat).
//! Lane points inside a transition are in bars relative to the transition start.

use serde::{Deserialize, Serialize};

use crate::analysis::Analysis;
use crate::engine::{CompiledTransition, FxEvent, Lane, Param};
use crate::fx::FxKind;
use crate::library::Track;

static SYNC_RANGE_BITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0x3FB47AE147AE147B); // 0.08

/// Max fractional tempo change for beat-matching (from Preferences > Mixing).
pub fn set_sync_range(pct: f64) {
    SYNC_RANGE_BITS.store((pct.clamp(1.0, 50.0) / 100.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
}

fn sync_range() -> f64 {
    f64::from_bits(SYNC_RANGE_BITS.load(std::sync::atomic::Ordering::Relaxed))
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    /// Volume crossfade with a bass swap in the middle.
    Blend,
    /// Incoming plays at full volume with its lows killed; lows swap at `bass_swap_bar`. DnB staple.
    #[default]
    BassSwap,
    /// Outgoing high-passes away while incoming low-pass opens up.
    FilterSweep,
    /// Outgoing gets a beat-synced echo and is cut; incoming slams in. Works across tempos.
    EchoOut,
    /// Hard cut on the downbeat.
    Cut,
    /// Vinyl stop on the outgoing track, incoming drops in on the beat it stops. Works across any tempo gap.
    Brake,
    /// Only the explicit `automation` lanes are used.
    Custom,
}

impl Style {
    pub fn default_bars(self) -> f64 {
        match self {
            Style::Blend => 24.0,
            Style::BassSwap => 16.0,
            Style::FilterSweep => 8.0,
            Style::EchoOut => 1.0,
            Style::Cut => 0.25,
            Style::Brake => 0.5,
            Style::Custom => 16.0,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Style::Blend => "blend",
            Style::BassSwap => "bass_swap",
            Style::FilterSweep => "filter_sweep",
            Style::EchoOut => "echo_out",
            Style::Cut => "cut",
            Style::Brake => "brake",
            Style::Custom => "custom",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LaneSpec {
    /// "out.volume", "in.eq_low", ... (decks: out|in; params: volume, eq_low, eq_mid, eq_high, filter, echo)
    pub param: String,
    /// [bar_offset, value] pairs, bar offsets relative to the transition start.
    pub points: Vec<[f64; 2]>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TransitionPlan {
    pub from_track_id: i64,
    pub to_track_id: i64,
    #[serde(default)]
    pub style: Style,
    pub length_bars: Option<f64>,
    /// Bar on the outgoing track where the transition starts.
    pub mix_out_bar: Option<f64>,
    /// Bar on the incoming track that plays at the transition start.
    pub mix_in_bar: Option<f64>,
    /// Bars into the transition at which the lows swap (bass_swap / blend / filter_sweep).
    pub bass_swap_bar: Option<f64>,
    #[serde(default)]
    pub automation: Vec<LaneSpec>,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "default_source")]
    pub source: String,
    /// Beat FX the transition fires by itself. None = the default (an echo on the
    /// outgoing track as it leaves); an empty list = no effects.
    #[serde(default)]
    pub fx: Option<Vec<FxCue>>,
    /// Let the outgoing vocal ride over the incoming drop when possible (default true).
    #[serde(default)]
    pub vocal_carry: Option<bool>,
    /// KEY SHIFT the incoming track by this many semitones (default: chosen so the keys fit;
    /// 0 = never shift).
    #[serde(default)]
    pub key_shift: Option<i32>,
    /// The outgoing song stops singing where the mix starts (a mix point the DJ placed, e.g.
    /// at the end of a lyric), instead of on the bass swap.
    #[serde(default)]
    pub vocal_out: bool,
}

/// How a mix runs from a point the DJ placed: the length (the longest that fits before the
/// song ends) and, for the long blends, an early bass swap, so the old song fades away over
/// most of the mix instead of holding until the end. None = too close to the song's end.
pub fn from_point(style: Style, bar: f64, from_bars: f64) -> Option<(f64, Option<f64>)> {
    let lengths: &[f64] = match style {
        Style::Blend | Style::BassSwap => &[16.0, 8.0, 4.0, 2.0],
        Style::FilterSweep => &[8.0, 4.0, 2.0],
        Style::EchoOut | Style::Brake => &[1.0],
        _ => &[0.25],
    };
    let l = *lengths.iter().find(|l| bar + **l <= from_bars)?;
    Some((l, matches!(style, Style::Blend | Style::BassSwap).then_some(l / 4.0)))
}

/// One effect switched on during a transition.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FxCue {
    /// "out" (the outgoing track) or "in" (the incoming track).
    pub deck: String,
    /// Bars from the transition start.
    pub at_bar: f64,
    pub effect: FxKind,
    #[serde(default)]
    pub beats: Option<f32>,
    #[serde(default)]
    pub level: Option<f32>,
    /// Switch it off after this many bars (echo / reverb tails ring on).
    #[serde(default)]
    pub for_bars: Option<f64>,
}

fn default_source() -> String {
    "ai".into()
}

/// The resolved numbers the engine will actually use, reported back to the AI and the UI.
#[derive(Serialize, Clone, Debug)]
pub struct ResolvedPlan {
    pub style: Style,
    pub mix_out_bar: f64,
    pub mix_in_bar: f64,
    pub length_bars: f64,
    pub incoming_rate: f64,
    pub tempo_synced: bool,
    /// Tempo the outgoing track is playing at when the transition fires.
    pub master_bpm: f64,
    /// Bars into the transition where the lows swap, when it was lined up with the incoming
    /// track's drop (None = the style's default, or the plan's own bass_swap_bar).
    pub bass_swap_bar: Option<f64>,
    /// The incoming track's first drop lands at this bar of the transition.
    pub drop_at_bar: Option<f64>,
    /// The outgoing vocal rides over the incoming drop (its music drops out on the swap);
    /// set by the app when both decks have their vocals / music ready and the keys fit.
    #[serde(default)]
    pub vocal_carry: bool,
    /// KEY SHIFT for the incoming track, in semitones (0 = none), so the keys fit.
    #[serde(default)]
    pub key_shift: i32,
    /// With the vocal carry: the outgoing track's 2-bar vocal hook (seconds) that loops over
    /// the new drop.
    #[serde(default)]
    pub hook_loop_sec: Option<[f64; 2]>,
    pub warnings: Vec<String>,
}

/// The first drop that has some build-up before it (≥ 4 bars in), as a bar of the track.
pub fn first_drop(a: &Analysis) -> Option<f64> {
    a.sections.iter().find(|s| s.kind == "drop" && s.start_bar >= 4).map(|s| landing(a, s.start_bar as f64))
}

/// Where a drop really hits: section boundaries sit on the phrase, but many drops leave a
/// bar or two of silence first. Swapping the bass into that gap leaves a hole, so past
/// such a gap move up to 3 bars later, onto the first bar where the bass arrives.
fn landing(a: &Analysis, d: f64) -> f64 {
    let at = d as usize;
    let bass = |b: usize| a.bar_bass.get(b).copied().unwrap_or(0.0);
    let peak = (at..at + 8).map(bass).fold(0.0f32, f32::max);
    if peak <= 0.0 {
        return d;
    }
    match (at..=at + 3).find(|&b| bass(b) >= 0.6 * peak) {
        // only past a real gap: a drop that simply starts a little lighter stays put
        Some(b) if (at..b).any(|g| bass(g) < 0.35 * peak) => b as f64,
        _ => d,
    }
}

/// Where a pro hands this track over: the end of its second drop (the first drop's end if
/// that runs past ~2½ minutes) — the next track's drop lands right there.
pub fn handoff_bar(a: &Analysis) -> Option<f64> {
    let drops: Vec<_> = a.sections.iter().filter(|s| s.kind == "drop" && s.start_bar >= 4).collect();
    let first = drops.first()?.start_bar as f64;
    let secs = |bars: f64| bars * 240.0 / a.bpm.max(1.0);
    let pick = match drops.get(1) {
        Some(d2) if secs(d2.end_bar as f64 - first) <= 150.0 => d2.end_bar,
        _ => drops[0].end_bar,
    };
    Some(pick as f64)
}

/// Bars the outgoing track keeps playing after the swap (bass gone, fading, echoing out).
pub fn tail_bars(style: Style, length: f64) -> f64 {
    match style {
        Style::Blend | Style::BassSwap => (length / 4.0).floor().clamp(0.0, 8.0),
        _ => 0.0,
    }
}

/// The next drop at or after `bar` (≥ 1 beat ahead).
pub fn next_drop(a: &Analysis, bar: f64) -> Option<f64> {
    a.sections.iter().map(|s| (s.kind.as_str(), s.start_bar as f64)).find(|&(k, b)| k == "drop" && b >= bar + 0.25).map(|(_, b)| landing(a, b))
}

/// Where a quick transition starts mixing out of the playing song.
#[derive(Debug, Clone, PartialEq)]
pub struct Exit {
    /// Bar the mix starts on (a phrase start).
    pub bar: f64,
    /// How long the blend can be from there.
    pub length: f64,
    /// What a DJ would call that moment.
    pub why: &'static str,
}

/// The best moment to start mixing out of the playing song from `now_bar`, waiting at most
/// `max_wait` bars — what a DJ listens for: the end of a drop, the way into a breakdown or
/// the outro, a vocal line finishing; never into the middle of a drop or over the singing.
/// `vocal` = vocal loudness per bar, once the song's vocals are known.
/// `lengths`: the mix lengths wanted, longest first (a shorter one where a long one won't fit).
pub fn pick_exit(a: &Analysis, vocal: Option<&[f32]>, now_bar: f64, max_wait: f64, lengths: &[f64]) -> Exit {
    let bars = a.bars as f64;
    let first = ((now_bar + 1.0) / 8.0).ceil() * 8.0;
    let mut cands: Vec<f64> = (0..).map(|k| first + 8.0 * k as f64).take_while(|p| *p <= now_bar + max_wait).collect();
    for s in &a.sections {
        for b in [s.start_bar as f64, s.end_bar as f64] {
            if b >= now_bar + 1.0 && b <= now_bar + max_wait && !cands.contains(&b) {
                cands.push(b);
            }
        }
    }
    let vmed = vocal.and_then(|v| {
        let mut x: Vec<f32> = v.iter().copied().filter(|x| *x > 1e-4).collect();
        x.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (x.len() >= 8).then(|| x[x.len() / 2])
    });
    let vmean = |a0: f64, a1: f64| -> Option<f32> {
        let (v, m) = (vocal?, vmed?);
        let (i0, i1) = (a0.max(0.0) as usize, (a1.max(0.0) as usize).min(v.len()));
        (i1 > i0).then(|| v[i0..i1].iter().sum::<f32>() / (i1 - i0) as f32 / m)
    };
    let energy = |b: f64| a.bar_energy.get(b.max(0.0) as usize).copied().unwrap_or(0.0) as f64;
    for &length in lengths {
        let best = cands
            .iter()
            .copied()
            .filter(|p| p + length <= bars)
            .map(|p| {
                let mut score = -0.05 * (p - now_bar);
                let mut why = "the next phrase";
                let at = |k: &str| a.sections.iter().any(|s| s.kind == k && s.start_bar as f64 == p);
                if a.sections.iter().any(|s| s.kind == "drop" && s.end_bar as f64 == p) {
                    score += 3.0;
                    why = "the end of the drop";
                } else if at("outro") {
                    score += 3.0;
                    why = "the outro";
                } else if at("breakdown") {
                    score += 2.5;
                    why = "the breakdown";
                } else if a.sections.iter().any(|s| s.kind == "drop" && (s.start_bar as f64) <= p && p < s.end_bar as f64) {
                    score -= 2.0; // cutting a drop off halfway
                }
                if a.sections.iter().any(|s| s.start_bar as f64 == p || s.end_bar as f64 == p) {
                    score += 1.0;
                }
                if p >= 1.0 && energy(p) < 0.85 * energy(p - 1.0) {
                    score += 0.5;
                }
                if let Some(v) = vmean(p, p + length.min(16.0)) {
                    score -= 1.5 * v.min(2.0) as f64; // singing all over the blend
                    if vmean(p - 2.0, p).unwrap_or(0.0) > 0.8 && vmean(p, p + 4.0).unwrap_or(1.0) < 0.35 {
                        score += 1.0;
                        if why == "the next phrase" {
                            why = "the end of the vocal";
                        }
                    }
                }
                (p, score, why)
            })
            .max_by(|x, y| x.1.partial_cmp(&y.1).unwrap().then(y.0.partial_cmp(&x.0).unwrap()));
        if let Some((bar, _, why)) = best {
            return Exit { bar, length, why };
        }
    }
    // the song is nearly over: a short mix from the next bar
    let bar = (now_bar + 1.0).floor();
    let short = lengths.last().copied().unwrap_or(8.0);
    Exit { bar, length: (bars - bar).clamp(short.min(1.0), short.max(1.0)), why: "the end of the song" }
}

/// The style a DJ would reach for between two tracks: drum & bass and other fast music
/// bass-swaps, house / techno / pop blend long, a tempo gap too big to beat-match echoes out
/// (or brakes, for a big jump down in tempo or energy).
pub fn auto_style(from: &Track, to: &Track, fa: &Analysis, ta: &Analysis, master_bpm: f64) -> Style {
    let (_, synced) = sync_rate(master_bpm, ta.bpm);
    if !synced {
        let down = ta.bpm < master_bpm * 0.8 && to.energy.unwrap_or(5.0) + 1.0 < from.energy.unwrap_or(5.0);
        return if down { Style::Brake } else { Style::EchoOut };
    }
    let genre = |t: &Track| t.genre.to_lowercase();
    let fast = fa.bpm.max(ta.bpm) >= 150.0 || ["drum", "dnb", "jungle", "dubstep", "breaks"].iter().any(|g| genre(from).contains(g) || genre(to).contains(g));
    if fast {
        Style::BassSwap
    } else {
        Style::Blend
    }
}

pub fn auto_plan(from: &Track, to: &Track, style: Style) -> TransitionPlan {
    TransitionPlan {
        from_track_id: from.id,
        to_track_id: to.id,
        style,
        length_bars: None,
        mix_out_bar: None,
        mix_in_bar: None,
        bass_swap_bar: None,
        automation: vec![],
        notes: format!("auto: phrase-aligned {}", style.name().replace('_', " ")),
        source: "auto".into(), fx: None, vocal_carry: None, key_shift: None, vocal_out: false,
    }
}

/// Incoming playback rate to match `master_bpm`, folding half/double tempos.
pub fn sync_rate(master_bpm: f64, to_bpm: f64) -> (f64, bool) {
    if master_bpm <= 0.0 || to_bpm <= 0.0 {
        return (1.0, false);
    }
    let mut tb = to_bpm;
    while master_bpm / tb > 1.5 {
        tb *= 2.0;
    }
    while master_bpm / tb < 0.75 {
        tb /= 2.0;
    }
    let r = master_bpm / tb;
    let range = sync_range();
    if ((1.0 - range)..=(1.0 + range)).contains(&r) {
        (r, true)
    } else {
        (1.0, false)
    }
}

pub fn resolve(plan: &TransitionPlan, from: &Analysis, to: &Analysis, master_bpm: f64) -> ResolvedPlan {
    let mut warnings = Vec::new();
    let (rate, synced) = sync_rate(master_bpm, to.bpm);
    let mut style = plan.style;
    if !synced && matches!(style, Style::Blend | Style::BassSwap | Style::FilterSweep) {
        warnings.push(format!(
            "tempo gap too large to beat-match ({:.1} → {:.1} BPM, sync range ±{:.0}%); switched to echo_out",
            master_bpm,
            to.bpm,
            sync_range() * 100.0
        ));
        style = Style::EchoOut;
    }
    let mut length = plan.length_bars.unwrap_or_else(|| style.default_bars()).max(0.25);
    let from_bars = from.bars as f64;
    let to_bars = to.bars as f64;
    if length > to_bars * 0.5 {
        length = (to_bars * 0.5).max(0.25);
        warnings.push("length clamped to half the incoming track".into());
    }
    let mut mix_in = plan.mix_in_bar.unwrap_or(to.mix_in_bar as f64);
    let mut bass_swap_bar = None;
    let mut drop_at_bar = None;
    // phrasing (how pros mix EDM): the incoming track's build plays under the outgoing track's
    // drop, its own drop lands where the outgoing drop ends, the bass swapping on that downbeat,
    // and the outgoing track rings out for a few bars over it
    let blends = matches!(style, Style::Blend | Style::BassSwap | Style::FilterSweep);
    let tail = tail_bars(style, length);
    if blends && plan.mix_in_bar.is_none() {
        if let Some(d) = first_drop(to) {
            let s = plan.bass_swap_bar.unwrap_or(length - tail);
            if d >= s {
                mix_in = d - s;
            } else if d >= 8.0 && plan.length_bars.is_none() {
                length = d + tail; // a short intro: a shorter build, still landing on the drop
                mix_in = 0.0;
            }
            if d >= mix_in && d - mix_in <= length + 1e-9 {
                drop_at_bar = Some(d - mix_in);
            }
        }
    } else if blends {
        // a given start: if a drop comes in during the blend, swap the bass on it
        if let Some(d) = next_drop(to, mix_in - 0.25) {
            if d - mix_in <= length + 1e-9 && d - mix_in >= 1.0 {
                drop_at_bar = Some(d - mix_in);
            }
        }
    }
    if !blends && plan.mix_in_bar.is_none() && style != Style::Custom {
        // brake / echo out / cut: nothing to blend, so the new track slams in on its drop
        if let Some(d) = first_drop(to) {
            mix_in = d;
            drop_at_bar = Some(if style == Style::Brake { length } else { 0.0 });
        }
    }
    if blends && plan.bass_swap_bar.is_none() {
        bass_swap_bar = drop_at_bar.or(Some(length - tail_bars(style, length)));
    }
    // hand over where the outgoing track's drop ends, so the drops meet
    let swap_at = plan.bass_swap_bar.or(bass_swap_bar).unwrap_or(length);
    let mut mix_out = match plan.mix_out_bar {
        Some(b) => b,
        None => match handoff_bar(from) {
            Some(h) if h - swap_at >= 8.0 => h - swap_at,
            _ => from.mix_out_bar as f64,
        },
    };
    if mix_out + length > from_bars {
        mix_out = (from_bars - length).max(0.0).floor();
        warnings.push(format!("mix_out_bar moved to {mix_out} so the transition finishes before the outgoing track ends"));
    }
    if mix_in < 0.0 || mix_in > to_bars - length {
        mix_in = 0.0;
        warnings.push("mix_in_bar out of range; using bar 0".into());
    }
    ResolvedPlan { style, mix_out_bar: mix_out, mix_in_bar: mix_in, length_bars: length, incoming_rate: rate, tempo_synced: synced, master_bpm, bass_swap_bar, drop_at_bar, vocal_carry: false, key_shift: 0, hook_loop_sec: None, warnings }
}

fn parse_target(s: &str, from_deck: usize, to_deck: usize) -> Option<(usize, Param)> {
    let (d, p) = s.split_once('.')?;
    let deck = match d {
        "out" | "from" | "outgoing" => from_deck,
        "in" | "to" | "incoming" => to_deck,
        _ => return None,
    };
    let param = match p {
        "volume" | "fader" => Param::Volume,
        "eq_low" | "low" => Param::EqLow,
        "eq_mid" | "mid" => Param::EqMid,
        "eq_high" | "high" => Param::EqHigh,
        "filter" => Param::Filter,
        "echo" => Param::Echo,
        "speed" => Param::Speed,
        _ => return None,
    };
    Some((deck, param))
}

pub fn valid_lane_param(s: &str) -> bool {
    parse_target(s, 0, 1).is_some()
}

/// Build engine automation. All lane points are emitted in beats.
pub fn compile(
    id: u64,
    plan: &TransitionPlan,
    r: &ResolvedPlan,
    to: &Analysis,
    from_deck: usize,
    to_deck: usize,
) -> CompiledTransition {
    let l = r.length_bars;
    let swap = plan.bass_swap_bar.or(r.bass_swap_bar).unwrap_or((l / 2.0).floor().max(0.25)).clamp(0.0, l);
    let beat = 0.25; // one beat in bars
    // the lows swap in a 1/8 beat that ends exactly on the swap bar (e.g. the drop's downbeat)
    let sw0 = (swap - beat / 8.0).max(0.0);
    let mut lanes: Vec<(&str, Vec<(f64, f32)>)> = Vec::new();
    match r.style {
        Style::Blend => {
            // both tracks really play together: the incoming build comes up under the
            // outgoing drop (lows cut, mids/highs tucked), the drops meet on the swap and
            // the outgoing rings out over the new drop
            let pre = swap.max(0.25);
            // comes up to -3 dB, so the overlap doesn't pile loudness on top of the drop
            let up = (4.0f64).min(pre / 2.0);
            let mut v = fade_in(0.0, up, 0.7);
            v.push((pre, 1.0));
            lanes.push(("in.volume", v));
            lanes.push(("in.eq_low", vec![(0.0, 0.0), (sw0, 0.0), (swap, 1.0)]));
            lanes.push(("in.eq_mid", vec![(0.0, if r.vocal_carry { 0.8 } else { 0.6 }), (pre, 1.0)]));
            lanes.push(("in.eq_high", vec![(0.0, 0.5), (pre, 1.0)]));
            lanes.push(("out.eq_low", vec![(sw0, 1.0), (swap, 0.0)]));
            lanes.push(("out.eq_mid", vec![((swap - 4.0).max(0.0), 1.0), (swap, 0.75), (l.max(swap + 0.01), 0.5)]));
            lanes.push(("out.eq_high", vec![(swap, 1.0), (l.max(swap + 0.01), 0.4)]));
            lanes.push(("out.volume", out_fade(swap, l)));
        }
        Style::BassSwap => {
            let up = (2.0f64).min(l / 4.0);
            let mut v = fade_in(0.0, up, 0.8);
            v.push((swap.max(up + 0.01), 1.0));
            lanes.push(("in.volume", v));
            lanes.push(("in.eq_low", vec![(0.0, 0.0), (sw0, 0.0), (swap, 1.0)]));
            lanes.push(("in.eq_mid", vec![(0.0, 0.55), (swap, 1.0)]));
            lanes.push(("in.eq_high", vec![(0.0, 0.5), (swap, 1.0)]));
            lanes.push(("out.eq_low", vec![(sw0, 1.0), (swap, 0.0)]));
            lanes.push(("out.eq_mid", vec![(swap, 1.0), (l, 0.35)]));
            lanes.push(("out.eq_high", vec![(swap, 1.0), (l, 0.3)]));
            lanes.push(("out.volume", out_fade(swap, l)));
        }
        Style::FilterSweep => {
            lanes.push(("out.filter", vec![(0.0, 0.0), (l, 0.85)]));
            lanes.push(("out.volume", fade_out(l * 0.6, l)));
            lanes.push(("in.filter", vec![(0.0, -0.85), (l, 0.0)]));
            lanes.push(("in.volume", fade_in(0.0, l * 0.4, 1.0)));
            lanes.push(("in.eq_low", vec![(0.0, 0.0), (sw0, 0.0), (swap, 1.0)]));
            lanes.push(("out.eq_low", vec![(sw0, 1.0), (swap, 0.0)]));
        }
        Style::EchoOut => {
            lanes.push(("out.echo", vec![(0.0, 1.0), (beat, 1.0), (beat + 0.01, 0.0)]));
            lanes.push(("out.volume", vec![(0.0, 1.0), (beat, 0.0)]));
            lanes.push(("in.volume", vec![(0.0, 1.0)]));
        }
        Style::Brake => {
            // outgoing slows to a stop over the transition; incoming runs muted and
            // un-mutes exactly at mix_in_bar when the brake finishes (see to_start below)
            lanes.push(("out.speed", vec![(0.0, 1.0), (l, 0.0)]));
            lanes.push(("out.volume", vec![(0.0, 1.0), (l * 0.85, 0.9), (l, 0.0)]));
            lanes.push(("in.volume", vec![(0.0, 0.0)]));
        }
        Style::Cut => {
            lanes.push(("out.volume", vec![(0.0, 0.0)]));
            lanes.push(("in.volume", vec![(0.0, 1.0)]));
        }
        Style::Custom => {
            lanes.push(("in.volume", vec![(0.0, 1.0)]));
        }
    }

    // vocal carry: the incoming build comes in without its vocals; on the swap the outgoing
    // track's music drops out but its vocal keeps singing over the new drop, then echoes away
    let carry = r.vocal_carry && matches!(r.style, Style::Blend | Style::BassSwap) && l - swap >= 2.0 && plan.automation.is_empty();
    let mut stem_lanes: Vec<(usize, usize, Lane)> = Vec::new();
    if carry {
        lanes.retain(|(n, _)| !matches!(*n, "out.eq_mid" | "out.eq_high" | "out.volume"));
        lanes.push(("out.volume", fade_out(l - 1.0, l)));
        let sl = |deck: usize, part: usize, pts: Vec<(f64, f32)>| (deck, part, Lane { deck, param: Param::Volume, points: pts.into_iter().map(|(b, v)| (b * 4.0, v)).collect() });
        // the outgoing music steps back on the swap and fades out under the new drop,
        // instead of leaving a hole if the drop takes a moment to hit
        let mut m = vec![(sw0, 1.0), (swap, 0.5)];
        m.extend(fade_out(swap, (swap + 2.0).min(l)).into_iter().skip(1).map(|(b, v)| (b, v * 0.5)));
        stem_lanes.push(sl(from_deck, 1, m));
        // one singer at a time: the carried vocal is gone before the new one comes in
        stem_lanes.push(sl(from_deck, 0, vec![(0.0, 1.0), (l - 0.5, 1.0), (l - 0.25, 0.0)]));
        stem_lanes.push(sl(to_deck, 0, vec![(0.0, 0.0), (l - 0.25, 0.0), (l, 1.0)]));
    } else if matches!(r.style, Style::Blend | Style::BassSwap | Style::FilterSweep) && plan.automation.is_empty() {
        // one singer at a time (once the songs are split into vocals / music): the new song
        // comes in without its vocals; on the swap the old vocal steps out and the new one
        // takes over, so the two never sing over each other
        let sl = |deck: usize, part: usize, pts: Vec<(f64, f32)>| (deck, part, Lane { deck, param: Param::Volume, points: pts.into_iter().map(|(b, v)| (b * 4.0, v)).collect() });
        let s = swap.max(beat);
        stem_lanes.push(sl(from_deck, 0, if plan.vocal_out { vec![(0.0, 1.0), (beat, 0.0)] } else { vec![(0.0, 1.0), (s - beat, 1.0), (s, 0.0)] }));
        stem_lanes.push(sl(to_deck, 0, vec![(0.0, 0.0), (s - beat / 2.0, 0.0), (s, 1.0)]));
    }

    let mut out: Vec<Lane> = Vec::new();
    for (name, pts) in lanes {
        if let Some((deck, param)) = parse_target(name, from_deck, to_deck) {
            out.push(Lane { deck, param, points: pts.into_iter().map(|(b, v)| (b * 4.0, v)).collect() });
        }
    }
    // explicit automation overrides lanes of the same target
    for spec in &plan.automation {
        if let Some((deck, param)) = parse_target(&spec.param, from_deck, to_deck) {
            out.retain(|x| !(x.deck == deck && x.param == param));
            let mut pts: Vec<(f64, f32)> = spec
                .points
                .iter()
                .map(|p| (p[0].clamp(0.0, l) * 4.0, (p[1] as f32).clamp(if param == Param::Filter { -1.0 } else { 0.0 }, 1.0)))
                .collect();
            pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            out.push(Lane { deck, param, points: pts });
        }
    }

    // beat FX the transition fires by itself
    let deck_of = |d: &str| if matches!(d, "in" | "to" | "incoming") { to_deck } else { from_deck };
    let mut fx = Vec::new();
    let mut push = |deck: usize, bar: f64, kind: FxKind, beats: f32, level: f32, on: bool| {
        fx.push(FxEvent { beat: bar.clamp(0.0, l) * 4.0, deck, kind, beats, level, on, done: false });
    };
    match &plan.fx {
        Some(cues) => {
            for c in cues {
                let d = deck_of(&c.deck);
                let beats = c.beats.unwrap_or(match c.effect {
                    FxKind::Echo | FxKind::Delay | FxKind::PingPong | FxKind::Spiral => 0.75,
                    FxKind::Roll | FxKind::Trans => 0.5,
                    _ => 16.0,
                });
                let level = c.level.unwrap_or(0.6).clamp(0.0, 1.0);
                push(d, c.at_bar, c.effect, beats, level, true);
                if let Some(f) = c.for_bars {
                    push(d, c.at_bar + f, c.effect, beats, level, false);
                }
            }
        }
        None => {
            // default: the outgoing track echoes out over its last two bars
            if matches!(r.style, Style::Blend | Style::BassSwap) && l - swap >= 2.0 {
                push(from_deck, l - 2.0, FxKind::Echo, 0.75, 0.55, true);
                push(from_deck, l, FxKind::Echo, 0.75, 0.55, false);
            }
        }
    }
    fx.sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());

    CompiledTransition {
        id,
        from_deck,
        to_deck,
        trigger_beat: r.mix_out_bar * 4.0,
        to_start_sec: {
            let at = to.first_beat + r.mix_in_bar * 240.0 / to.bpm;
            if r.style == Style::Brake {
                // pre-roll so the incoming's mix_in_bar lands exactly when the brake ends
                let brake_secs = l * 240.0 / r.master_bpm.max(1.0);
                (at - brake_secs * r.incoming_rate).max(0.0)
            } else {
                at
            }
        },
        to_rate: r.incoming_rate,
        length_beats: l * 4.0,
        lanes: out,
        style: r.style.name().into(),
        keep_in: false,
        fx,
        synced: r.tempo_synced,
        master_bpm: r.master_bpm,
        stem_lanes,
        saved_stems: [[1.0; 2]; 2],
        to_semis: r.key_shift as f32,
        out_loop: if carry { r.hook_loop_sec.map(|[s, e]| (swap * 4.0, s, e)) } else { None },
        hook_on: false,
    }
}

/// The outgoing fader: full until the swap, then down over the tail (or over the last
/// bars before the swap when there is no tail).
fn out_fade(swap: f64, l: f64) -> Vec<(f64, f32)> {
    if l - swap >= 1.0 {
        fade_out(swap, l)
    } else {
        fade_out((l - 2.0).max(l * 0.75), l)
    }
}

/// Fader gain at `t` (0..1) through a fade: steady in decibels (the ear hears level in dB,
/// so a straight line in gain hangs on and then falls off a cliff at the end), down to
/// -30 dB, then the last stretch closes to silence.
fn fade_gain(t: f64) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let db = 10f64.powf(-30.0 * t / 20.0);
    (db * ((1.0 - t) / 0.15).min(1.0)) as f32
}

const FADE_STEPS: usize = 12;

/// Fader points from 1 at bar `a` to 0 at bar `b`, shaped by [`fade_gain`].
fn fade_out(a: f64, b: f64) -> Vec<(f64, f32)> {
    let b = b.max(a + 0.01);
    (0..=FADE_STEPS).map(|i| {
        let t = i as f64 / FADE_STEPS as f64;
        (a + (b - a) * t, fade_gain(t))
    }).collect()
}

/// Fader points from 0 at bar `a` up to `top` at bar `b`, the mirror of [`fade_out`].
fn fade_in(a: f64, b: f64, top: f32) -> Vec<(f64, f32)> {
    let b = b.max(a + 0.01);
    (0..=FADE_STEPS).map(|i| {
        let t = i as f64 / FADE_STEPS as f64;
        (a + (b - a) * t, top * fade_gain(1.0 - t))
    }).collect()
}

// ---------------------------------------------------------------- fallback picker

fn camelot_parts(c: &str) -> Option<(i32, char)> {
    let c = c.trim().to_uppercase();
    let letter = c.chars().last()?;
    let num: i32 = c[..c.len() - 1].parse().ok()?;
    Some((num, letter))
}

/// A Camelot key moved by `semis` semitones (one semitone = 7 steps round the wheel).
pub fn shift_camelot(c: &str, semis: i32) -> String {
    match camelot_parts(c) {
        Some((n, l)) if (1..=12).contains(&n) => format!("{}{}", (n - 1 + 7 * semis).rem_euclid(12) + 1, l),
        _ => c.to_string(),
    }
}

/// The smallest KEY SHIFT (|semis| ≤ 2) that puts `incoming` next to `outgoing` on the wheel.
pub fn fitting_shift(outgoing: &str, incoming: &str) -> Option<i32> {
    [0, 1, -1, 2, -2].into_iter().find(|&s| key_distance(outgoing, &shift_camelot(incoming, s)) <= 1)
}

/// 0 = perfect, 1 = adjacent/relative, 2+ = clash.
pub fn key_distance(a: &str, b: &str) -> i32 {
    match (camelot_parts(a), camelot_parts(b)) {
        (Some((na, la)), Some((nb, lb))) => {
            let d = ((na - nb).rem_euclid(12)).min((nb - na).rem_euclid(12));
            if la == lb {
                d
            } else if d == 0 {
                1
            } else {
                d + 2
            }
        }
        _ => 3,
    }
}

/// Pick the next track without an AI: tempo-compatible, harmonically close,
/// matching the brief's keywords, similar energy.
pub fn pick_next(current: &Track, candidates: &[Track], brief: &str, exclude: &[i64]) -> Option<i64> {
    let words: Vec<String> = brief.to_lowercase().split_whitespace().filter(|w| w.len() > 2).map(|s| s.to_string()).collect();
    let cur_bpm = current.bpm.unwrap_or(0.0);
    let cur_key = current.camelot.clone().unwrap_or_default();
    let cur_energy = current.energy.unwrap_or(5.0);
    candidates
        .iter()
        .filter(|t| t.id != current.id && !exclude.contains(&t.id) && t.status == "ok")
        .filter_map(|t| {
            let (_, synced) = sync_rate(cur_bpm, t.bpm.unwrap_or(0.0));
            let mut score = 0.0f32;
            if synced {
                score += 4.0;
            }
            score -= key_distance(&cur_key, t.camelot.as_deref().unwrap_or("")) as f32 * 1.2;
            score -= (t.energy.unwrap_or(5.0) - cur_energy).abs() * 0.5;
            let hay = format!("{} {} {} {} {}", t.title, t.artist, t.genre, t.comment, t.path).to_lowercase();
            score += words.iter().filter(|w| hay.contains(w.as_str())).count() as f32 * 2.0;
            Some((t.id, score))
        })
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
        .map(|(id, _)| id)
}

/// Tempo zone a brief asks for first ("house … then drum & bass" → house).
fn brief_zone(brief: &str) -> Option<(f64, f64)> {
    let b = brief.to_lowercase();
    let zones: [(&[&str], (f64, f64)); 5] = [
        (&["drum & bass", "drum and bass", "drum n bass", "dnb", "d&b", "jungle", "neurofunk", "liquid"], (160.0, 180.0)),
        (&["house", "edm", "festival", "big room", "bigroom", "techno", "trance", "progressive", "electro", "disco", "garage"], (115.0, 132.0)),
        (&["dubstep", "trap", "riddim"], (135.0, 152.0)),
        (&["hip hop", "hip-hop", "rap", "r&b", "rnb"], (80.0, 100.0)),
        (&["reggaeton", "dancehall", "afro"], (90.0, 110.0)),
    ];
    zones
        .iter()
        .filter_map(|(words, z)| words.iter().filter_map(|w| b.find(w)).min().map(|pos| (pos, *z)))
        .min_by_key(|(pos, _)| *pos)
        .map(|(_, z)| z)
}

/// The opener the app starts at once when a set is asked for, so music never waits for the AI:
/// in the brief's (first) tempo zone, keyword matches, a warm-up energy; never a stem.
pub fn pick_opener(candidates: &[Track], brief: &str) -> Option<i64> {
    let words: Vec<String> = brief.to_lowercase().split_whitespace().filter(|w| w.len() > 3).map(|s| s.to_string()).collect();
    let zone = brief_zone(brief);
    candidates
        .iter()
        .filter(|t| t.status == "ok" && t.bpm.is_some() && !matches!(t.genre.as_str(), "Vocals" | "Instrumental") && !t.comment.starts_with("Stem:"))
        .map(|t| {
            let bpm = t.bpm.unwrap_or(0.0);
            let mut score = 0.0f32;
            if let Some((lo, hi)) = zone {
                if (lo..=hi).contains(&bpm) {
                    score += 6.0 - ((bpm - (lo + hi) / 2.0).abs() * 0.05) as f32;
                }
            }
            let hay = format!("{} {} {} {} {}", t.title, t.artist, t.genre, t.comment, t.path).to_lowercase();
            score += words.iter().filter(|w| hay.contains(w.as_str())).count() as f32 * 2.0;
            score -= (t.energy.unwrap_or(5.0) - 5.5).abs() * 0.6;
            (t.id, score)
        })
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
        .map(|(id, _)| id)
}

/// Opening track without an AI: best keyword match for the brief, preferring a mellow start.
pub fn pick_seed(candidates: &[Track], brief: &str) -> Option<i64> {
    let words: Vec<String> = brief.to_lowercase().split_whitespace().filter(|w| w.len() > 2).map(|s| s.to_string()).collect();
    candidates
        .iter()
        .filter(|t| t.status == "ok")
        .map(|t| {
            let hay = format!("{} {} {} {} {}", t.title, t.artist, t.genre, t.comment, t.path).to_lowercase();
            let hits = words.iter().filter(|w| hay.contains(w.as_str())).count() as f32;
            (t.id, hits * 3.0 - t.energy.unwrap_or(5.0) * 0.3)
        })
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
        .map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{Analysis, Section};

    fn track(bars: usize, sections: &[(&str, usize, usize)]) -> Analysis {
        Analysis {
            bpm: 128.0,
            first_beat: 0.0,
            duration: bars as f64 * 240.0 / 128.0,
            key: "A minor".into(),
            camelot: "8A".into(),
            bars,
            bar_energy: vec![0.5; bars],
            bar_bass: vec![0.5; bars],
            sections: sections.iter().map(|&(k, s, e)| Section { kind: k.into(), start_bar: s, end_bar: e }).collect(),
            mix_in_bar: 0,
            mix_out_bar: bars - 32,
            energy: 6.0,
            brightness: 0.5,
            loudness_db: -8.0,
            grid_orig: None,
            phrase_group: Vec::new(),
        }
    }

    fn plan(style: Style) -> TransitionPlan {
        TransitionPlan { from_track_id: 1, to_track_id: 2, style, length_bars: None, mix_out_bar: None, mix_in_bar: None, bass_swap_bar: None, automation: vec![], notes: String::new(), source: "auto".into(), fx: None, vocal_carry: None, key_shift: None, vocal_out: false }
    }

    #[test]
    fn a_placed_point_starts_there_and_fades_from_early_on() {
        assert_eq!(from_point(Style::Blend, 50.0, 128.0), Some((16.0, Some(4.0))));
        assert_eq!(from_point(Style::Blend, 118.0, 128.0), Some((8.0, Some(2.0))), "shorter near the end, never moved earlier");
        assert_eq!(from_point(Style::Cut, 50.0, 128.0), Some((0.25, None)));
        assert_eq!(from_point(Style::Blend, 127.5, 128.0), None);
        let from = track(128, &[("intro", 0, 16), ("drop", 16, 48), ("breakdown", 48, 64), ("drop", 64, 96), ("outro", 96, 128)]);
        let to = track(128, &[("intro", 0, 32), ("drop", 32, 64), ("outro", 64, 128)]);
        let mut p = plan(Style::Blend);
        let (len, swap) = from_point(Style::Blend, 53.0, 128.0).unwrap();
        (p.mix_out_bar, p.length_bars, p.bass_swap_bar, p.vocal_out, p.vocal_carry) = (Some(53.0), Some(len), swap, true, Some(false));
        let r = resolve(&p, &from, &to, 128.0);
        assert_eq!((r.mix_out_bar, r.mix_in_bar, r.drop_at_bar), (53.0, 28.0, Some(4.0)), "on the DJ's bar, the new drop 4 bars in");
        let c = compile(1, &p, &r, &to, 0, 1);
        assert_eq!(c.trigger_beat, 212.0);
        let vol = c.lanes.iter().find(|l| l.deck == 0 && l.param == Param::Volume).unwrap();
        assert_eq!((vol.points[0], *vol.points.last().unwrap()), ((16.0, 1.0), (64.0, 0.0)), "fades over 12 of the 16 bars");
        let voc = c.stem_lanes.iter().find(|l| l.0 == 0 && l.1 == 0).unwrap();
        assert_eq!(voc.2.points, vec![(0.0, 1.0), (1.0, 0.0)], "the old vocal stops at the point");
    }

    #[test]
    fn a_drop_lands_where_the_bass_arrives() {
        let mut to = track(128, &[("intro", 0, 16), ("drop", 16, 48), ("outro", 48, 128)]);
        assert_eq!(first_drop(&to), Some(16.0), "flat bass: the section start stands");
        // a bar of silence before the drop really hits
        to.bar_bass[..18].fill(0.3);
        to.bar_bass[17] = 0.05;
        to.bar_bass[18..48].fill(0.65);
        assert_eq!(first_drop(&to), Some(18.0));
        // a quiet first bar is still the drop if the bass is there
        to.bar_bass[16] = 0.6;
        assert_eq!(first_drop(&to), Some(16.0));
        // a lighter start without a gap is still the drop
        to.bar_bass[16] = 0.3;
        to.bar_bass[17] = 0.3;
        assert_eq!(first_drop(&to), Some(16.0));
    }

    #[test]
    fn the_drops_meet_and_the_outgoing_rings_out() {
        let from = track(128, &[("intro", 0, 16), ("drop", 16, 48), ("breakdown", 48, 64), ("drop", 64, 96), ("outro", 96, 128)]);
        // a 32-bar intro: the incoming build plays under the outgoing's second drop, its own
        // drop lands as that drop ends (bar 96), and the outgoing rings out 4 more bars
        let to = track(128, &[("intro", 0, 32), ("drop", 32, 64), ("breakdown", 64, 80), ("drop", 80, 112), ("outro", 112, 128)]);
        let r = resolve(&plan(Style::BassSwap), &from, &to, 128.0);
        assert_eq!((r.mix_out_bar, r.mix_in_bar, r.length_bars, r.drop_at_bar, r.bass_swap_bar), (84.0, 20.0, 16.0, Some(12.0), Some(12.0)));
        let c = compile(1, &plan(Style::BassSwap), &r, &to, 0, 1);
        let low_in = c.lanes.iter().find(|l| l.deck == 1 && l.param == Param::EqLow).unwrap();
        assert_eq!(low_in.points.last().unwrap(), &(48.0, 1.0), "incoming lows in on the drop's downbeat (beat 48 of the mix)");
        let vol_out = c.lanes.iter().find(|l| l.deck == 0 && l.param == Param::Volume).unwrap();
        let (first, last) = (vol_out.points[0], *vol_out.points.last().unwrap());
        assert_eq!((first, last), ((48.0, 1.0), (64.0, 0.0)), "outgoing stays up until the drops meet, then fades over the tail");
        assert!(vol_out.points.windows(2).all(|w| w[1].0 > w[0].0 && w[1].1 <= w[0].1), "a steady fade down");
        let mid = vol_out.points[vol_out.points.len() / 2];
        assert!((mid.0 - 56.0).abs() < 1e-9 && (20.0 * mid.1.log10() + 15.0).abs() < 0.5, "even in dB: -15 dB halfway, not -6");
        assert_eq!(c.fx.iter().map(|e| (e.beat, e.deck, e.on)).collect::<Vec<_>>(), vec![(56.0, 0, true), (64.0, 0, false)], "echo out over the last 2 bars");
        // a short intro: a shorter build, still onto the drop
        let to = track(128, &[("intro", 0, 8), ("drop", 8, 64), ("outro", 64, 128)]);
        let r = resolve(&plan(Style::Blend), &from, &to, 128.0);
        assert_eq!((r.mix_in_bar, r.length_bars, r.drop_at_bar, r.mix_out_bar), (0.0, 14.0, Some(8.0), 88.0));
        // no build-up before the first drop: swap after 12 bars, 4 bars of tail
        let to = track(128, &[("drop", 0, 64), ("outro", 64, 128)]);
        let r = resolve(&plan(Style::BassSwap), &from, &to, 128.0);
        assert_eq!((r.mix_in_bar, r.length_bars, r.bass_swap_bar), (0.0, 16.0, Some(12.0)));
        // the AI chose where to come in: a drop during the blend still gets the bass swap
        let to = track(128, &[("intro", 0, 32), ("drop", 32, 64), ("outro", 64, 128)]);
        let mut p = plan(Style::BassSwap);
        p.mix_in_bar = Some(24.0);
        let r = resolve(&p, &from, &to, 128.0);
        assert_eq!((r.mix_in_bar, r.bass_swap_bar), (24.0, Some(8.0)));
        // no effects when the plan says so
        p.fx = Some(vec![]);
        assert!(compile(1, &p, &r, &to, 0, 1).fx.is_empty());
        // a long second drop: hand over at the end of the first
        let long = track(128, &[("intro", 0, 16), ("drop", 16, 48), ("breakdown", 48, 64), ("drop", 64, 120), ("outro", 120, 128)]);
        assert_eq!(handoff_bar(&long), Some(48.0));
        // a brake lands the new track on its drop, not its intro
        let dnb = track(172, &[("intro", 0, 56), ("drop", 56, 120), ("outro", 120, 128)]);
        let r = resolve(&plan(Style::Brake), &from, &dnb, 128.0);
        assert_eq!((r.mix_in_bar, r.drop_at_bar), (56.0, Some(0.5)));
    }

    #[test]
    fn key_shift_finds_the_nearest_fitting_key() {
        assert_eq!(shift_camelot("8A", 1), "3A");
        assert_eq!(shift_camelot("8A", -1), "1A");
        assert_eq!(shift_camelot("11B", 12), "11B");
        assert_eq!(fitting_shift("8A", "9A"), Some(0));
        // Hey Brother 6A -> Waiting For Love 11A: a semitone up puts it on 6A
        assert_eq!(fitting_shift("6A", "11A"), Some(1));
        assert_eq!(key_distance("6A", &shift_camelot("11A", 1)), 0);
        // too far apart to fix within ±2 semitones: no shift
        assert_eq!(fitting_shift("8B", "9A"), None);
    }

    #[test]
    fn a_set_request_opens_in_its_first_genre() {
        let t = |id: i64, bpm: f64, energy: f32, genre: &str| Track { id, bpm: Some(bpm), energy: Some(energy), genre: genre.into(), status: "ok".into(), ..Default::default() };
        let lib = vec![t(1, 117.0, 5.5, ""), t(2, 124.0, 5.8, ""), t(3, 174.0, 5.5, ""), t(4, 124.0, 5.5, "Vocals")];
        assert_eq!(pick_opener(&lib, "warm up with house then drum & bass"), Some(2));
        assert_eq!(pick_opener(&lib, "drum and bass, then house"), Some(3));
    }
    #[test]
    fn a_quick_mix_waits_for_the_end_of_the_drop_not_the_middle() {
        let a = track(160, &[("intro", 0, 16), ("drop", 16, 48), ("breakdown", 48, 64), ("drop", 64, 96), ("outro", 96, 160)]);
        // pressed in the middle of the first drop: wait for it to end (bar 48), not bar 32
        let e = pick_exit(&a, None, 30.0, 32.0, &[24.0, 16.0, 8.0]);
        assert_eq!((e.bar, e.why), (48.0, "the end of the drop"));
        // too far away: the best of what's in reach, never the middle of the drop
        let e = pick_exit(&a, None, 66.0, 16.0, &[24.0, 16.0, 8.0]);
        assert!(e.bar > 66.0 && e.bar <= 82.0);
        // right at the end: still something, short
        let e = pick_exit(&a, None, 150.0, 32.0, &[24.0, 16.0, 8.0]);
        assert!(e.bar >= 151.0 && e.bar + e.length <= 160.0);
    }

    #[test]
    fn a_quick_mix_stays_off_the_singing() {
        let a = track(128, &[]);
        let mut v = vec![0.0f32; 128];
        for b in [(0..24), (40..64)] {
            for i in b {
                v[i] = 1.0;
            }
        }
        // singing up to bar 24, a gap, then singing again from 40: leave as the line ends
        let e = pick_exit(&a, Some(&v), 10.0, 32.0, &[24.0, 16.0, 8.0]);
        assert_eq!((e.bar, e.why), (24.0, "the end of the vocal"));
    }

    #[test]
    fn a_blend_never_has_two_singers() {
        let a = track(128, &[("intro", 0, 16), ("drop", 16, 64), ("outro", 64, 128)]);
        for style in [Style::Blend, Style::BassSwap, Style::FilterSweep] {
            for carry in [false, true] {
                let p = plan(style);
                let mut r = resolve(&p, &a, &a, 128.0);
                r.vocal_carry = carry;
                let c = compile(1, &p, &r, &a, 0, 1);
                let voc = |d: usize| c.stem_lanes.iter().find(|x| x.0 == d && x.1 == 0).map(|x| x.2.clone());
                let (o, i) = (voc(0).expect("outgoing vocal lane"), voc(1).expect("incoming vocal lane"));
                let mut b = 0.0;
                while b <= c.length_beats {
                    let (ov, iv) = (o.value_at(b), i.value_at(b));
                    assert!(ov.min(iv) < 0.5, "{style:?} carry={carry}: both singing at beat {b} ({ov}, {iv})");
                    b += 0.125;
                }
            }
        }
    }

}

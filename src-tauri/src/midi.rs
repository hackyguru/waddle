//! MIDI controllers: auto-detect + connect, a built-in Pioneer DDJ-FLX4 / DDJ-400
//! preset (message map from Mixxx's open-source mapping), MIDI Learn for anything
//! else, LED feedback and the FLX4 keepalive.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender};
use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::core::Core;
use crate::engine::{Cmd, Param};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Play,
    Cue,
    CueStart,
    Sync,
    Pfl,
    JogTouch,
    JogScratch,
    JogBend,
    JogSearch,
    Tempo,
    Volume,
    EqHigh,
    EqMid,
    EqLow,
    Filter,
    Crossfader,
    HeadphoneMix,
    BrowseTurn,
    BrowsePress,
    Load,
    HotCue,
    HotCueClear,
    /// Pad modes (the controller's own HOT CUE / BEAT LOOP / BEAT JUMP / SAMPLER / PAD FX buttons
    /// switch which notes the pads send).
    BeatLoopPad,
    BeatJumpPad,
    SamplerPad,
    SamplerPadStop,
    PadFx1,
    PadFx2,
}

/// BEAT LOOP pads: loop sizes in beats.
pub const PAD_LOOPS: [f64; 8] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
/// BEAT JUMP pads: top row ◀1 ▶1 ◀4 ▶4, bottom ◀8 ▶8 ◀16 ▶16.
pub const PAD_JUMPS: [f64; 8] = [-1.0, 1.0, -4.0, 4.0, -8.0, 8.0, -16.0, 16.0];
/// PAD FX pads (held = on): (effect, beats).
pub const PAD_FX1: [(crate::fx::FxKind, f32); 8] = {
    use crate::fx::FxKind::*;
    [(Echo, 0.5), (Echo, 0.75), (PingPong, 0.5), (Spiral, 0.25), (Reverb, 4.0), (Flanger, 16.0), (Phaser, 16.0), (Trans, 0.25)]
};
pub const PAD_FX2: [(crate::fx::FxKind, f32); 8] = {
    use crate::fx::FxKind::*;
    [(Roll, 1.0), (Roll, 0.5), (Roll, 0.25), (Roll, 0.125), (Trans, 0.125), (Trans, 0.0625), (Delay, 0.75), (Reverb, 16.0)]
};

impl Action {
    pub fn is_button(self) -> bool {
        matches!(
            self,
            Action::Play
                | Action::Cue
                | Action::CueStart
                | Action::Sync
                | Action::Pfl
                | Action::JogTouch
                | Action::BrowsePress
                | Action::Load
                | Action::HotCue
                | Action::HotCueClear
                | Action::BeatLoopPad
                | Action::BeatJumpPad
                | Action::SamplerPad
                | Action::SamplerPadStop
                | Action::PadFx1
                | Action::PadFx2
        )
    }
    pub fn is_global(self) -> bool {
        matches!(self, Action::Crossfader | Action::HeadphoneMix | Action::BrowseTurn | Action::BrowsePress)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Binding {
    pub status: u8,
    pub data1: u8,
    pub action: Action,
    #[serde(default)]
    pub deck: usize,
    /// For 14-bit controls: data1 of the LSB message (same status).
    #[serde(default)]
    pub lsb: Option<u8>,
    /// Hot cue pad index (0..8).
    #[serde(default)]
    pub index: u8,
}

fn b(status: u8, data1: u8, action: Action, deck: usize) -> Binding {
    Binding { status, data1, action, deck, lsb: None, index: 0 }
}
fn b14(status: u8, data1: u8, lsb: u8, action: Action, deck: usize) -> Binding {
    Binding { status, data1, action, deck, lsb: Some(lsb), index: 0 }
}

/// Pioneer DDJ-FLX4 (and DDJ-400, same messages for these controls).
pub fn preset_flx4() -> Vec<Binding> {
    let mut v = Vec::new();
    for d in 0..2usize {
        let n = 0x90 + d as u8;
        let c = 0xB0 + d as u8;
        v.push(b(n, 0x0B, Action::Play, d));
        v.push(b(n, 0x0C, Action::Cue, d));
        v.push(b(n, 0x48, Action::CueStart, d));
        v.push(b(n, 0x58, Action::Sync, d));
        v.push(b(n, 0x54, Action::Pfl, d));
        v.push(b(n, 0x36, Action::JogTouch, d));
        v.push(b(c, 0x22, Action::JogScratch, d));
        v.push(b(c, 0x23, Action::JogBend, d));
        v.push(b(c, 0x21, Action::JogBend, d));
        v.push(b(c, 0x29, Action::JogSearch, d));
        v.push(b14(c, 0x00, 0x20, Action::Tempo, d));
        v.push(b14(c, 0x13, 0x33, Action::Volume, d));
        v.push(b14(c, 0x07, 0x27, Action::EqHigh, d));
        v.push(b14(c, 0x0B, 0x2B, Action::EqMid, d));
        v.push(b14(c, 0x0F, 0x2F, Action::EqLow, d));
        v.push(b14(0xB6, 0x17 + d as u8, 0x37 + d as u8, Action::Filter, d));
        v.push(b(0x96, 0x46 + d as u8, Action::Load, d));
        let (pad, shift) = (0x97 + 2 * d as u8, 0x98 + 2 * d as u8);
        for i in 0..8u8 {
            let p = |status: u8, base: u8, action: Action| Binding { status, data1: base + i, action, deck: d, lsb: None, index: i };
            v.push(p(pad, 0x00, Action::HotCue));
            v.push(p(shift, 0x00, Action::HotCueClear));
            v.push(p(pad, 0x60, Action::BeatLoopPad));
            v.push(p(pad, 0x20, Action::BeatJumpPad));
            v.push(p(pad, 0x30, Action::SamplerPad));
            v.push(p(shift, 0x30, Action::SamplerPadStop));
            v.push(p(pad, 0x10, Action::PadFx1));
            v.push(p(pad, 0x50, Action::PadFx2));
        }
    }
    v.push(b14(0xB6, 0x1F, 0x3F, Action::Crossfader, 0));
    v.push(b14(0xB6, 0x0C, 0x2C, Action::HeadphoneMix, 0));
    v.push(b(0xB6, 0x40, Action::BrowseTurn, 0));
    v.push(b(0x96, 0x41, Action::BrowsePress, 0));
    v
}

const FLX4_KEEPALIVE: [u8; 12] = [0xF0, 0x00, 0x40, 0x05, 0x00, 0x00, 0x04, 0x05, 0x00, 0x50, 0x02, 0xF7];

#[derive(Serialize, Clone, Debug, Default)]
pub struct LearnTarget {
    pub action: Option<Action>,
    pub deck: usize,
    pub index: u8,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct ControllerStatus {
    pub inputs: Vec<String>,
    pub connected: Option<String>,
    pub preset: String,
    pub learning: Option<LearnTarget>,
    pub monitor: VecDeque<String>,
    pub error: Option<String>,
}

pub enum CtlCmd {
    Reconnect,
    Learn(LearnTarget),
    CancelLearn,
}

#[derive(Clone)]
pub struct ControllerHandle {
    tx: Sender<CtlCmd>,
}

impl ControllerHandle {
    pub fn send(&self, c: CtlCmd) {
        let _ = self.tx.send(c);
    }
}

struct Conn {
    _input: MidiInputConnection<()>,
    output: Option<MidiOutputConnection>,
    port: String,
    is_flx4: bool,
    leds: HashMap<(u8, u8), u8>,
}

fn list_inputs() -> Vec<String> {
    let Ok(mi) = MidiInput::new("Waddle scan") else { return vec![] };
    mi.ports().iter().filter_map(|p| mi.port_name(p).ok()).collect()
}

fn connect(port_name: &str, raw_tx: Sender<Vec<u8>>) -> Result<Conn, String> {
    let mi = MidiInput::new("Waddle").map_err(|e| e.to_string())?;
    let port = mi.ports().into_iter().find(|p| mi.port_name(p).ok().as_deref() == Some(port_name)).ok_or("port vanished")?;
    let input = mi
        .connect(
            &port,
            "waddle-in",
            move |_, msg, _| {
                let _ = raw_tx.try_send(msg.to_vec());
            },
            (),
        )
        .map_err(|e| e.to_string())?;
    // output port usually has the same (or very similar) name
    let output = MidiOutput::new("Waddle").ok().and_then(|mo| {
        let ports = mo.ports();
        let p = ports
            .iter()
            .find(|p| mo.port_name(p).ok().as_deref() == Some(port_name))
            .or_else(|| {
                let key = port_name.split_whitespace().next().unwrap_or(port_name).to_lowercase();
                ports.iter().find(|p| mo.port_name(p).map(|n| n.to_lowercase().contains(&key)).unwrap_or(false))
            })?
            .clone();
        mo.connect(&p, "waddle-out").ok()
    });
    let lower = port_name.to_lowercase();
    Ok(Conn { _input: input, output, port: port_name.to_string(), is_flx4: lower.contains("flx4") || lower.contains("ddj-400") || lower.contains("ddj 400"), leds: HashMap::new() })
}

fn looks_supported(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("ddj") || n.contains("pioneer")
}

pub fn start(core: Arc<Core>) -> ControllerHandle {
    let (tx, rx) = bounded::<CtlCmd>(32);
    let handle = ControllerHandle { tx };
    std::thread::Builder::new().name("midi".into()).spawn(move || run(core, rx)).unwrap();
    handle
}

struct State {
    msb: HashMap<(u8, u8), u8>,
    jog_touch: [bool; 2],
    learn: Option<LearnTarget>,
}

fn run(core: Arc<Core>, rx: Receiver<CtlCmd>) {
    let (raw_tx, raw_rx) = bounded::<Vec<u8>>(4096);
    let mut conn: Option<Conn> = None;
    let mut last_scan = Instant::now() - Duration::from_secs(60);
    let mut last_keepalive = Instant::now();
    let mut st = State { msb: HashMap::new(), jog_touch: [false; 2], learn: None };

    loop {
        // commands from the UI
        while let Ok(c) = rx.try_recv() {
            match c {
                CtlCmd::Reconnect => {
                    if let Some(c) = conn.take() {
                        leds_off(c);
                    }
                    last_scan = Instant::now() - Duration::from_secs(60);
                }
                CtlCmd::Learn(t) => st.learn = Some(t),
                CtlCmd::CancelLearn => st.learn = None,
            }
            core.controller.lock().learning = st.learn.clone();
        }

        // (re)scan ports every 2s: hot-plug + disconnect detection
        if last_scan.elapsed() > Duration::from_secs(2) {
            last_scan = Instant::now();
            let inputs = list_inputs();
            let cfg = core.settings.lock().controller.clone();
            if let Some(c) = &conn {
                if !inputs.contains(&c.port) || !cfg.enabled {
                    let name = c.port.clone();
                    if let Some(c) = conn.take() {
                        leds_off(c);
                    }
                    core.log("system", format!("Controller disconnected: {name}"));
                    core.controller.lock().connected = None;
                    core.controller_disconnected(&name);
                }
            }
            if conn.is_none() && cfg.enabled {
                let target = match &cfg.port {
                    Some(p) => inputs.iter().find(|n| *n == p).cloned(),
                    None => inputs.iter().find(|n| looks_supported(n)).cloned(),
                };
                if let Some(name) = target {
                    match connect(&name, raw_tx.clone()) {
                        Ok(mut c) => {
                            core.log("system", format!("Controller connected: {name}{}", if c.output.is_none() { " (no LED output)" } else { "" }));
                            if c.is_flx4 {
                                if let Some(o) = c.output.as_mut() {
                                    let _ = o.send(&FLX4_KEEPALIVE);
                                }
                            }
                            {
                                let mut cs = core.controller.lock();
                                cs.error = None;
                                cs.connected = Some(name.clone());
                            }
                            conn = Some(c);
                            core.controller_connected(&name);
                        }
                        Err(e) => core.controller.lock().error = Some(format!("{name}: {e}")),
                    }
                }
            }
            let mut cs = core.controller.lock();
            cs.inputs = inputs;
            cs.connected = conn.as_ref().map(|c| c.port.clone());
            cs.preset = cfg.preset.clone();
        }

        // incoming MIDI
        let deadline = Instant::now() + Duration::from_millis(30);
        while let Ok(msg) = raw_rx.recv_deadline(deadline) {
            handle_msg(&core, &mut st, &msg);
        }

        // feedback
        if let Some(c) = conn.as_mut() {
            if c.is_flx4 && last_keepalive.elapsed() > Duration::from_millis(200) {
                last_keepalive = Instant::now();
                if let Some(o) = c.output.as_mut() {
                    let _ = o.send(&FLX4_KEEPALIVE);
                }
            }
            update_leds(&core, c);
        }
    }
}

fn fmt_msg(msg: &[u8]) -> String {
    msg.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

fn handle_msg(core: &Arc<Core>, st: &mut State, msg: &[u8]) {
    if msg.len() < 3 || msg[0] >= 0xF0 {
        return;
    }
    let (mut status, data1, value) = (msg[0], msg[1], msg[2]);
    // note-off → note-on with velocity 0
    let mut value = value;
    if status & 0xF0 == 0x80 {
        status = 0x90 | (status & 0x0F);
        value = 0;
    }
    {
        let mut cs = core.controller.lock();
        cs.monitor.push_back(fmt_msg(msg));
        while cs.monitor.len() > 12 {
            cs.monitor.pop_front();
        }
    }

    // MIDI Learn: bind the first press / move
    if let Some(t) = st.learn.clone() {
        let is_note = status & 0xF0 == 0x90;
        if let Some(action) = t.action {
            if !is_note || value > 0 {
                let binding = Binding { status, data1, action, deck: t.deck, lsb: None, index: t.index };
                {
                    let mut s = core.settings.lock();
                    s.controller.learned.retain(|x| !(x.status == status && x.data1 == data1) && !(x.action == action && x.deck == t.deck && x.index == t.index));
                    s.controller.learned.push(binding);
                    let _ = s.save(&core.data_dir);
                }
                st.learn = None;
                core.controller.lock().learning = None;
                let _ = core.app.emit("midi://learned", ());
                return;
            }
        }
    }

    let (learned, preset) = {
        let s = core.settings.lock();
        (s.controller.learned.clone(), s.controller.preset.clone())
    };
    let preset_bindings = if preset == "ddj-flx4" { preset_flx4() } else { vec![] };
    let all = learned.iter().chain(preset_bindings.iter());

    for bnd in all {
        if bnd.status == status && bnd.data1 == data1 {
            let v14 = if bnd.lsb.is_some() {
                st.msb.insert((status, data1), value);
                (value as u16) << 7
            } else {
                (value as u16) << 7 | value as u16
            };
            dispatch(core, st, bnd, value, v14);
            return;
        }
        if bnd.lsb == Some(data1) && bnd.status == status {
            let msb = *st.msb.get(&(status, bnd.data1)).unwrap_or(&0) as u16;
            dispatch(core, st, bnd, value, (msb << 7) | value as u16);
            return;
        }
    }
}

fn centered(v14: u16, deadzone: u16) -> f32 {
    let c = 8192i32;
    let d = v14 as i32 - c;
    if d.unsigned_abs() < deadzone as u32 {
        0.0
    } else {
        (d as f32 / 8191.0).clamp(-1.0, 1.0)
    }
}

fn dispatch(core: &Arc<Core>, st: &mut State, bnd: &Binding, value: u8, v14: u16) {
    let d = bnd.deck.min(1);
    let pressed = value > 0;
    let rel_center = value as f64 - 64.0; // jog wheels: centered on 0x40
    let rel_twos = if value < 64 { value as i32 } else { value as i32 - 128 }; // browse encoders
    let sens = core.settings.lock().controller.jog_sensitivity.clamp(0.1, 5.0);
    let param = |p: Param, v: f32| core.engine.send(Cmd::SetParam { deck: d, param: p, value: v });
    // the DJ's hands are on the controller: the AI works around them (see copilot.rs)
    let what = format!("{:?}", bnd.action).to_lowercase();
    match bnd.action {
        Action::BrowseTurn | Action::BrowsePress | Action::HeadphoneMix | Action::Pfl => {}
        Action::Crossfader => core.human(None, "crossfader"),
        Action::HotCue | Action::CueStart | Action::JogSearch | Action::BeatJumpPad if pressed || bnd.action == Action::JogSearch => {
            core.human_seek(d, &what)
        }
        _ if bnd.action.is_global() => core.human(None, &what),
        _ => core.human(Some(d), &what),
    }
    match bnd.action {
        Action::Play if pressed => core.deck_play_toggle(d),
        Action::Cue => core.deck_cue(d, pressed),
        Action::CueStart if pressed => core.engine.send(Cmd::Seek { deck: d, sec: 0.0 }),
        Action::Sync if pressed => core.engine.send(Cmd::Sync { deck: d }),
        Action::Pfl if pressed => core.toggle_pfl(d),
        Action::JogTouch => st.jog_touch[d] = pressed,
        Action::JogScratch => {
            if st.jog_touch[d] {
                core.engine.send(Cmd::SeekBy { deck: d, sec: rel_center * 0.0075 * sens });
            } else {
                core.engine.send(Cmd::Bend { deck: d, amount: rel_center * 0.004 * sens });
            }
        }
        Action::JogBend => core.engine.send(Cmd::Bend { deck: d, amount: rel_center * 0.004 * sens }),
        Action::JogSearch => core.engine.send(Cmd::SeekBy { deck: d, sec: rel_center * 0.15 * sens }),
        Action::Tempo => {
            let range = core.settings.lock().mixing.tempo_slider_pct / 100.0;
            // FLX4 slider is inverted (Mixxx: rate = 1 - v/0x2000); small centre detent
            let r = -(centered(v14, 120) as f64);
            core.set_manual_rate(d, 1.0 + r * range);
        }
        Action::Volume => param(Param::Volume, v14 as f32 / 16383.0),
        Action::EqHigh => param(Param::EqHigh, 1.0 + centered(v14, 200)),
        Action::EqMid => param(Param::EqMid, 1.0 + centered(v14, 200)),
        Action::EqLow => param(Param::EqLow, 1.0 + centered(v14, 200)),
        Action::Filter => param(Param::Filter, centered(v14, 300)),
        Action::Crossfader => core.engine.send(Cmd::SetCrossfader(v14 as f32 / 8191.5 - 1.0)),
        Action::HeadphoneMix => core.set_cue_mix(v14 as f32 / 16383.0),
        Action::BrowseTurn => {
            let _ = core.app.emit("midi://browse", rel_twos);
        }
        Action::BrowsePress if pressed => {
            let _ = core.app.emit("midi://browse_press", ());
        }
        Action::Load if pressed => {
            let _ = core.app.emit("midi://load", d);
        }
        Action::HotCue if pressed => core.hot_cue(d, bnd.index as usize, false),
        Action::HotCueClear if pressed => core.hot_cue(d, bnd.index as usize, true),
        Action::BeatLoopPad if pressed => {
            let _ = core.deck_perf(d, "auto_loop", Some(PAD_LOOPS[bnd.index as usize % 8]), false);
        }
        Action::BeatJumpPad if pressed => {
            let ds = core.engine.status().decks[d].clone();
            let act = if ds.mloop_on { "loop_move" } else { "beat_jump" };
            let _ = core.deck_perf(d, act, Some(PAD_JUMPS[bnd.index as usize % 8]), false);
        }
        // left deck's pads = slots 1–8, right deck's = 9–16 (as on rekordbox)
        Action::SamplerPad if pressed => core.sampler_play(d * 8 + bnd.index as usize % 8, false),
        Action::SamplerPadStop if pressed => core.sampler_play(d * 8 + bnd.index as usize % 8, true),
        Action::PadFx1 | Action::PadFx2 => {
            let (kind, beats) = if bnd.action == Action::PadFx1 { PAD_FX1 } else { PAD_FX2 }[bnd.index as usize % 8];
            // held = on; let go = off (echo / reverb tails ring out)
            let _ = core.deck_fx(d, Some(kind), Some(beats), None, Some(pressed), None, false);
        }
        _ => {}
    }
}

fn set_led(c: &mut Conn, status: u8, data1: u8, value: u8) {
    if c.leds.get(&(status, data1)) == Some(&value) {
        return;
    }
    if let Some(o) = c.output.as_mut() {
        if o.send(&[status, data1, value]).is_ok() {
            c.leds.insert((status, data1), value);
        }
    }
}

fn update_leds(core: &Arc<Core>, c: &mut Conn) {
    if c.output.is_none() || !c.is_flx4 {
        return;
    }
    let st = core.engine.status();
    for d in 0..2usize {
        let ds = &st.decks[d];
        let n = 0x90 + d as u8;
        let loaded = ds.track_id.is_some();
        let other = &st.decks[1 - d];
        let synced = ds.playing && other.playing && (ds.bpm - other.bpm).abs() < 0.05;
        set_led(c, n, 0x0B, if ds.playing { 0x7F } else { 0 });
        set_led(c, n, 0x0C, if loaded && !ds.playing { 0x7F } else { 0 });
        set_led(c, n, 0x58, if synced { 0x7F } else { 0 });
        set_led(c, n, 0x54, if ds.cue { 0x7F } else { 0 });
        set_led(c, 0x9F, d as u8, if loaded { 0x7F } else { 0 });
        let hot = core.hot_cues_set(d);
        let (pad, shift) = (0x97 + 2 * d as u8, 0x98 + 2 * d as u8);
        let lit = |b: bool| if b { 0x7F } else { 0 };
        let loop_beats = match (ds.mloop, ds.mloop_on) {
            (Some([a, b]), true) if ds.bpm > 0.0 => Some((b - a) * ds.bpm / ds.rate.max(0.01) / 60.0),
            _ => None,
        };
        for i in 0..8u8 {
            let k = i as usize;
            set_led(c, pad, i, lit(hot[k]));
            set_led(c, shift, i, lit(hot[k]));
            set_led(c, pad, 0x60 + i, lit(loop_beats.is_some_and(|l| (l - PAD_LOOPS[k]).abs() < 0.01)));
            set_led(c, pad, 0x20 + i, lit(loaded));
            let sl = st.sampler[d * 8 + k];
            set_led(c, pad, 0x30 + i, lit(sl >= 1));
            set_led(c, shift, 0x30 + i, lit(sl >= 2));
            let fx_on = |p: [(crate::fx::FxKind, f32); 8]| ds.fx.on && ds.fx.kind == p[k].0 && (ds.fx.beats - p[k].1).abs() < 1e-4;
            set_led(c, pad, 0x10 + i, lit(fx_on(PAD_FX1)));
            set_led(c, pad, 0x50 + i, lit(fx_on(PAD_FX2)));
        }
        // VU meter (sent every tick; cheap)
        if let Some(o) = c.output.as_mut() {
            let _ = o.send(&[0xB0 + d as u8, 0x02, (ds.level.min(1.0) * 127.0) as u8]);
        }
    }
}

fn leds_off(mut c: Conn) {
    let keys: Vec<(u8, u8)> = c.leds.keys().copied().collect();
    if let Some(o) = c.output.as_mut() {
        for (s, d) in keys {
            let _ = o.send(&[s, d, 0]);
        }
        let _ = o.send(&[0xB0, 0x02, 0]);
        let _ = o.send(&[0xB1, 0x02, 0]);
    }
}

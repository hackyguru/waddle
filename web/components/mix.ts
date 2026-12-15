/** The two songs and the six transitions of the demo. Everything is synthesized in the browser. */
export const BPM = 124;
export const BAR = 240 / BPM; // seconds
export const BARS = 24;
export const LOOP = 8;
/** waveform buckets per bar */
export const RES = 64;

export const STYLES = {
  blend: { name: "Blend", len: 8 },
  bass: { name: "Bass swap", len: 8 },
  filter: { name: "Filter sweep", len: 4 },
  echo: { name: "Echo out", len: 1 },
  brake: { name: "Brake", len: 1 },
  cut: { name: "Cut", len: 0 },
} as const;
export type Style = keyof typeof STYLES;

/** Bars after the flag at which the second song starts. */
export const entry = (s: Style) => (s === "brake" ? 1 : 0);

const ramp = (x: number, a: number, b: number) => Math.min(1, Math.max(0, (x - a) / (b - a)));

/** Where every control sits, `u` bars after the flag (volumes and lows 0..1, high-pass in Hz). */
export function lanes(s: Style, u: number) {
  switch (s) {
    case "blend":
      return { a: 1 - ramp(u, 2, 8), aLow: 1 - ramp(u, 1.9, 2), aHp: 20, b: ramp(u, 0, 2), bLow: ramp(u, 1.9, 2) };
    case "bass":
      return { a: 1 - ramp(u, 6, 8), aLow: 1 - ramp(u, 3.9, 4), aHp: 20, b: ramp(u, 0, 4), bLow: ramp(u, 3.9, 4) };
    case "filter":
      return { a: 1 - ramp(u, 2.5, 4), aLow: 1, aHp: 20 * Math.pow(200, ramp(u, 0, 4)), b: ramp(u, 0, 3), bLow: ramp(u, 1.9, 2) };
    case "brake":
      return { a: 1 - ramp(u, 0.6, 1), aLow: 1, aHp: 20, b: u >= 1 ? 1 : 0, bLow: 1 };
    default: // echo out, cut
      return { a: 1 - ramp(u, -0.01, 0), aLow: 1, aHp: 20, b: u >= 0 ? 1 : 0, bLow: 1 };
  }
}

const hz = (midi: number) => 440 * Math.pow(2, (midi - 69) / 12);
// both songs share these chords (two bars each), so any overlap stays in key
const CHORDS = [[57, 60, 64, 67], [53, 57, 60, 64], [48, 55, 60, 64], [55, 59, 62, 67]];
const ROOTS = [33, 29, 36, 31];

/** Render one of the two 8-bar loops. */
export async function renderSong(which: 0 | 1): Promise<AudioBuffer> {
  const sr = 44100;
  const ctx = new OfflineAudioContext(1, Math.round(LOOP * BAR * sr), sr);
  const beat = BAR / 4;
  const noise = ctx.createBuffer(1, sr, sr);
  const nd = noise.getChannelData(0);
  let seed = 7;
  for (let i = 0; i < nd.length; i++) nd[i] = ((seed = (seed * 16807) % 2147483647) / 2147483647) * 2 - 1;

  const env = (t: number, peak: number, attack: number, decay: number) => {
    const g = ctx.createGain();
    g.gain.setValueAtTime(0.0001, t);
    g.gain.linearRampToValueAtTime(peak, t + attack);
    g.gain.exponentialRampToValueAtTime(0.0001, t + attack + decay);
    g.connect(ctx.destination);
    return g;
  };
  const tone = (type: OscillatorType, f: number, t: number, peak: number, attack: number, decay: number, cutoff: number, detune = 0) => {
    const o = ctx.createOscillator();
    o.type = type;
    o.frequency.value = f;
    o.detune.value = detune;
    const lp = ctx.createBiquadFilter();
    lp.type = "lowpass";
    lp.frequency.setValueAtTime(cutoff, t);
    lp.frequency.exponentialRampToValueAtTime(Math.max(80, cutoff * 0.35), t + attack + decay);
    o.connect(lp).connect(env(t, peak, attack, decay));
    o.start(t);
    o.stop(t + attack + decay + 0.02);
  };
  const hiss = (t: number, peak: number, decay: number, type: BiquadFilterType, f: number) => {
    const s = ctx.createBufferSource();
    s.buffer = noise;
    const flt = ctx.createBiquadFilter();
    flt.type = type;
    flt.frequency.value = f;
    s.connect(flt).connect(env(t, peak, 0.001, decay));
    s.start(t, (t * 0.37) % 0.5);
    s.stop(t + decay + 0.02);
  };
  const kick = (t: number) => {
    const o = ctx.createOscillator();
    o.frequency.setValueAtTime(160, t);
    o.frequency.exponentialRampToValueAtTime(46, t + 0.09);
    o.connect(env(t, 0.9, 0.002, 0.3));
    o.start(t);
    o.stop(t + 0.34);
  };

  for (let b = 0; b < LOOP * 4; b++) {
    const t = b * beat;
    const chord = Math.floor(b / 8);
    const last = b === LOOP * 4 - 1;
    if (!(which === 1 && last)) kick(t);
    if (b % 2) hiss(t, which ? 0.22 : 0.3, which ? 0.09 : 0.16, "bandpass", which ? 2400 : 1500);
    hiss(t + beat / 2, 0.16, which ? 0.04 : 0.11, "highpass", 8000);
    if (which === 0) {
      // warm stabs on the off-beats, a long bass note
      for (const [off, len] of b % 4 === 0 ? [[0.75, 0.3]] : b % 4 === 2 ? [[0.5, 0.42]] : [])
        for (const n of CHORDS[chord]) for (const d of [-7, 7]) tone("sawtooth", hz(n), t + off * beat, 0.06, 0.006, len, 1900, d);
      tone("triangle", hz(ROOTS[chord]), t + beat / 2, 0.42, 0.008, 0.2, 700);
    } else {
      // a rolling bass and a bright plucked line
      for (const k of [0.25, 0.5, 0.75]) tone("sawtooth", hz(ROOTS[chord] + (k === 0.75 && b % 4 === 3 ? 12 : 0)), t + k * beat, 0.26, 0.004, 0.085, 520);
      for (let k = 0; k < 4; k++) {
        const i = b * 4 + k;
        if (i % 3 === 2) continue;
        const c = CHORDS[chord];
        tone("square", hz(c[(i * 3) % 4] + (i % 8 < 4 ? 12 : 24)), t + (k * beat) / 4, 0.05, 0.003, 0.09, 4200);
      }
      hiss(t + beat / 4, 0.05, 0.03, "highpass", 9500);
      hiss(t + (beat * 3) / 4, 0.06, 0.03, "highpass", 9500);
    }
  }
  const buf = await ctx.startRendering();
  const d = buf.getChannelData(0);
  let max = 0;
  for (const v of d) max = Math.max(max, Math.abs(v));
  if (max) for (let i = 0; i < d.length; i++) d[i] *= 0.8 / max;
  return buf;
}

/** Peak level per waveform bucket, 0..1. */
export function peaks(buf: AudioBuffer): Float32Array {
  const d = buf.getChannelData(0);
  const out = new Float32Array(LOOP * RES);
  const n = d.length / out.length;
  for (let i = 0; i < out.length; i++) {
    let m = 0;
    for (let j = Math.floor(i * n); j < (i + 1) * n && j < d.length; j++) m = Math.max(m, Math.abs(d[j]));
    out[i] = m / 0.8;
  }
  return out;
}

/** Play from bar `from` to bar `to`. Returns the time bar `from` sounds, and a stop function. */
export function playMix(ctx: AudioContext, songs: AudioBuffer[], style: Style, flag: number, from: number, to: number) {
  const t0 = ctx.currentTime + 0.08;
  const at = (bar: number) => t0 + (bar - from) * BAR;
  const out = ctx.createGain();
  out.gain.value = 0.75;
  const limit = ctx.createDynamicsCompressor();
  limit.threshold.value = -8;
  limit.ratio.value = 12;
  out.connect(limit).connect(ctx.destination);

  const channel = (buf: AudioBuffer) => {
    const src = ctx.createBufferSource();
    src.buffer = buf;
    src.loop = true;
    const low = ctx.createBiquadFilter();
    low.type = "lowshelf";
    low.frequency.value = 180;
    const hp = ctx.createBiquadFilter();
    hp.type = "highpass";
    hp.frequency.value = 20;
    const vol = ctx.createGain();
    src.connect(low).connect(hp).connect(vol).connect(out);
    return { src, low, hp, vol };
  };
  const a = channel(songs[0]);
  const b = channel(songs[1]);
  const params: [AudioParam, (l: ReturnType<typeof lanes>) => number][] = [
    [a.vol.gain, (l) => l.a],
    [a.low.gain, (l) => (l.aLow - 1) * 30],
    [a.hp.frequency, (l) => l.aHp],
    [b.vol.gain, (l) => l.b],
    [b.low.gain, (l) => (l.bLow - 1) * 30],
  ];
  const first = lanes(style, from - flag);
  for (const [p, f] of params) p.setValueAtTime(f(first), t0);
  for (let u = -1 / 32; u <= STYLES[style].len + 1 / 32; u += 1 / 32) {
    if (flag + u <= from) continue;
    const l = lanes(style, u);
    for (const [p, f] of params) p.linearRampToValueAtTime(f(l), at(flag + u));
  }
  if (style === "echo") {
    // the last beat feeds a dotted echo that rings out over the new song
    const send = ctx.createGain();
    send.gain.setValueAtTime(0, t0);
    send.gain.setValueAtTime(0.7, at(flag - 0.25));
    send.gain.setValueAtTime(0, at(flag));
    const delay = ctx.createDelay(2);
    delay.delayTime.value = (BAR / 4) * 0.75;
    const back = ctx.createGain();
    back.gain.value = 0.6;
    const thin = ctx.createBiquadFilter();
    thin.type = "highpass";
    thin.frequency.value = 350;
    a.low.connect(send).connect(delay).connect(thin).connect(out);
    thin.connect(back).connect(delay);
  }
  if (style === "brake") {
    a.src.playbackRate.setValueAtTime(1, at(flag));
    a.src.playbackRate.linearRampToValueAtTime(0.02, at(flag + 1));
  }
  a.src.start(t0, (from % LOOP) * BAR);
  b.src.start(at(flag + entry(style)));
  out.gain.setValueAtTime(0.75, at(to - 1));
  out.gain.linearRampToValueAtTime(0, at(to));
  a.src.stop(at(to));
  b.src.stop(at(to));
  return {
    t0,
    stop() {
      const now = ctx.currentTime;
      out.gain.cancelScheduledValues(now);
      out.gain.setTargetAtTime(0, now, 0.015);
      for (const s of [a.src, b.src]) {
        try {
          s.stop(now + 0.1);
        } catch {}
      }
      setTimeout(() => limit.disconnect(), 200);
    },
  };
}

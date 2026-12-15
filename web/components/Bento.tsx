import type { CSSProperties, ReactNode } from "react";
import { Watched } from "./Watched";

// Small moving pieces of the app's own interface. It is all CSS, and each card's resting
// styles are its finished state, which is what people who turn motion off see.

const css = (v: Record<string, string | number>) => v as CSSProperties;

/** One bar of a song per 16 strokes, drawn twice so it can scroll forever. */
function Wave({ color, seed = 0, voice }: { color: string; seed?: number; voice?: boolean }) {
  const n = 128;
  const d = Array.from({ length: n * 2 }, (_, k) => {
    const i = k % n;
    const beat = (i % 8) / 8;
    const h = voice
      ? Math.max(0.05, Math.sin((i / n) * Math.PI * 6 + seed) * 0.5 + 0.35) * (0.6 + 0.4 * Math.abs(Math.sin(i * 1.7 + seed)))
      : 0.16 + 0.8 * Math.exp(-beat * 4) + 0.14 * Math.abs(Math.sin(i * 2.3 + seed));
    const y = Math.min(0.98, h) * 20;
    return `M${k * 4 + 2} ${(20 - y).toFixed(1)}V${(20 + y).toFixed(1)}`;
  }).join("");
  return (
    <svg className="bw" viewBox={`0 0 ${n * 8} 40`} preserveAspectRatio="none">
      <path d={d} stroke={color} strokeWidth="2.4" fill="none" />
    </svg>
  );
}

const PlayPause = () => (
  <svg viewBox="0 0 24 24" width="13" height="13" fill="currentColor">
    <path className="b-tri" d="M7 4.5v15l13-7.5z" />
    <path className="b-two" d="M6 4h4v16H6zM14 4h4v16h-4z" />
  </svg>
);
const Mic = () => (
  <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
    <path d="M12 19v3M19 10v2a7 7 0 0 1-14 0v-2" />
    <rect x="9" y="2" width="6" height="13" rx="3" />
  </svg>
);
const Note = () => (
  <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
    <path d="M9 18V5l12-2v13" />
    <circle cx="6" cy="18" r="3" />
    <circle cx="18" cy="16" r="3" />
  </svg>
);

const SONGS = [
  ["Harbour Lights", "Mara Venn", "124", "8A", "#22d3ee", "#1e3a8a"],
  ["Paper Moons", "Oslo Kites", "125", "8A", "#a3e635", "#14532d"],
  ["Glasshouse", "Tenfold", "126", "9A", "#facc15", "#9a3412"],
];
const Art = ({ i }: { i: number }) => <i className="b-art" style={css({ "--a": SONGS[i][4], "--b": SONGS[i][5] })} />;

function Deck({ n }: { n: 0 | 1 }) {
  return (
    <div className={`b-deck d${n + 1}`}>
      <div className="b-song">
        <Art i={n} />
        <span>
          <b>{SONGS[n][0]}</b>
          <small>{SONGS[n][1]}</small>
        </span>
        <i className="b-play">
          <PlayPause />
        </i>
      </div>
      <div className="b-wave">
        <Wave color={n ? "#f472b6" : "#38bdf8"} seed={n * 3} />
      </div>
    </div>
  );
}

function Cursor() {
  return (
    <div className="b-stage s-cursor">
      <div className="b-decks">
        <Deck n={0} />
        <div className="b-slot">
          <em>Deck 2</em>
          <Deck n={1} />
        </div>
      </div>
      <div className="b-rows">
        {SONGS.map(([name, artist, bpm, key], i) => (
          <div key={name}>
            <Art i={i} />
            <b>{name}</b>
            <small>{artist}</small>
            <span>{bpm}</span>
            <span className="b-key">{key}</span>
          </div>
        ))}
      </div>
      <div className="b-ask">
        <span>play paper moons next</span>
      </div>
      <div className="b-cur">
        <span className="b-ghost">
          <Art i={1} />
          Paper Moons
        </span>
        <svg width="24" height="28" viewBox="0 0 24 28">
          <path
            d="M9 1.5C10.4 1.5 11.2 2.4 11.2 3.8L11.2 10.4C11.6 9.6 12.4 9.2 13.2 9.3C14.3 9.4 14.9 10.1 15 11C15.5 10.4 16.3 10.1 17.1 10.3C18.1 10.5 18.6 11.3 18.6 12.2C19.1 11.8 19.8 11.7 20.4 11.9C21.3 12.3 21.6 13.1 21.6 14L21.6 18.5C21.6 22.6 19 26 14.6 26L12.2 26C9.6 26 8 25 6.6 23.2L2.8 18.2C2.1 17.3 2.3 16.1 3.2 15.5C4.1 14.9 5.2 15.1 5.9 16L6.8 17.2L6.8 3.8C6.8 2.4 7.6 1.5 9 1.5Z"
            fill="#ffb347"
            stroke="#1a1206"
            strokeWidth="1.3"
            strokeLinejoin="round"
          />
          <path d="M11.2 10.4V15.2M15 11V15.4M18.6 12.2V15.6" stroke="#1a1206" strokeWidth="1.1" strokeLinecap="round" fill="none" opacity="0.75" />
        </svg>
      </div>
    </div>
  );
}

const LINES = ["We left the city sleeping", "Meet me where the lights go low", "Nobody knows this road", "I’ll hold the night for you", "Meet me where the lights go low"];

function Lyrics() {
  return (
    <div className="b-stage s-lyrics">
      <div className="b-search">
        <span>lights go low</span>
      </div>
      {LINES.map((l, i) => (
        <p key={i} className={i === 1 ? "hit loop" : i === 4 ? "hit" : ""}>
          <span>{l}</span>
          {i === 1 && <em>Loop 2</em>}
        </p>
      ))}
    </div>
  );
}

function Stems() {
  return (
    <div className="b-stage s-stems">
      <div className="b-layers">
        <div className="vox">
          <Wave color="#34d399" voice />
        </div>
        <div className="mus">
          <Wave color="#38bdf8" />
        </div>
      </div>
      <div className="b-toggles">
        <span className="vox">
          <Mic /> Vocals
        </span>
        <span className="mus">
          <Note /> Music
        </span>
      </div>
    </div>
  );
}

function Flip() {
  return (
    <div className="b-stage s-flip">
      <div className="b-bpm">
        <b />
        <small>BPM</small>
        <span className="b-genre">
          <i>House</i>
          <i>Drum &amp; bass</i>
        </span>
      </div>
      <div className="b-wave">
        <div className="b-squeeze">
          <Wave color="#f472b6" seed={2} />
        </div>
      </div>
    </div>
  );
}

function Drops() {
  return (
    <div className="b-stage s-drops">
      <div className="b-lane one">
        <i style={{ width: "36%" }} className="drop">
          Drop
        </i>
        <i style={{ width: "26%" }}>Outro</i>
      </div>
      <div className="b-lane two">
        <i style={{ width: "26%", marginLeft: "36%" }}>Intro</i>
        <i style={{ width: "38%" }} className="drop">
          Drop
        </i>
      </div>
      <div className="b-line" />
      <div className="b-head" />
    </div>
  );
}

const SPOKES = 56;
function OnAir() {
  return (
    <div className="b-stage s-live">
      <svg className="b-ring" viewBox="-100 -100 200 200">
        {Array.from({ length: SPOKES }, (_, i) => {
          const m = Math.min(i, SPOKES - i);
          return (
            <g key={i} transform={`rotate(${((i * 360) / SPOKES).toFixed(2)})`}>
              <rect x="-2" y="46" width="4" height="46" rx="2" fill={`hsl(${199 + m * 4.6} 90% 68%)`} style={css({ "--s": (0.25 + 0.6 * Math.abs(Math.sin(m * 1.3 + 1))).toFixed(2), animationDuration: `${(0.48 + ((m * 7) % 5) * 0.12).toFixed(2)}s`, animationDelay: `${(-(m * 3) % 7) * 0.13}s` })} />
            </g>
          );
        })}
        <circle r="38" />
      </svg>
      <div className="b-air">
        <span className="b-live">Live</span>
        <b>Harbour Lights</b>
        <small>Mara Venn</small>
      </div>
      <div className="b-places">
        {["Twitch", "YouTube", "Kick", "Mixcloud", "Logos radio"].map((p, i) => (
          <span key={p} style={{ animationDelay: `${i * 2}s` }}>
            {p}
          </span>
        ))}
      </div>
    </div>
  );
}

const PADS = ["Air horn", "Siren", "Riser", "Impact", "Kick", "Clap", "Snare roll", "Laser", "Downlifter", "Rewind", "Hi-hat", "Sub drop", "Hey", "Sweep", "Gunshot", "Scratch"];
const HUES = ["#f87171", "#fbbf24", "#a78bfa", "#38bdf8"];
// which of the 16 steps of the loop each pad lights on
const STEPS = [12, 7, 10, 14, 0, 4, 11, 6, 15, 9, 2, 8, 5, 13, 3, 1];

function Pads() {
  return (
    <div className="b-stage s-pads">
      {PADS.map((p, i) => (
        <span key={p} className={p === "Kick" ? "kick" : ""} style={css({ "--c": HUES[i % 4], animationDelay: p === "Kick" ? "0s" : `${STEPS[i] * 0.25}s` })}>
          {p}
        </span>
      ))}
    </div>
  );
}

/** A made-up two-deck controller, not a drawing of any real one. */
function Side({ x, color, flip }: { x: number; color: string; flip?: boolean }) {
  const jog = flip ? 208 : 92;
  const rest = flip ? 18 : 184;
  return (
    <g transform={`translate(${x} 0)`}>
      <circle cx={jog} cy="112" r="76" fill="#0e0e12" stroke="#34343d" strokeWidth="2" />
      <circle cx={jog} cy="112" r="64" fill="none" stroke={color} strokeWidth="2" opacity="0.55" />
      <g className="c-jog" style={{ transformOrigin: `${jog}px 112px` }}>
        <circle cx={jog} cy="112" r="56" fill="#1d1d23" />
        <path d={`M${jog} 62v24`} stroke={color} strokeWidth="5" strokeLinecap="round" />
        <circle cx={jog} cy="112" r="15" fill="#0e0e12" />
      </g>
      {Array.from({ length: 8 }, (_, i) => (
        <rect key={i} className="c-pad" x={rest + (i % 4) * 25} y={46 + Math.floor(i / 4) * 27} width="21" height="22" rx="4" fill={HUES[i % 4]} style={{ animationDelay: `${((i * 5 + (flip ? 3 : 0)) % 8) * 0.25}s` }} />
      ))}
      <circle cx={rest + 14} cy="138" r="13" fill="none" stroke="#fbbf24" strokeWidth="2.5" />
      <circle className="c-play" cx={rest + 50} cy="138" r="13" fill={color} />
      <rect x={rest} y="170" width="96" height="5" rx="2.5" fill="#0b0b0e" />
      <rect x={rest + 40} y="163" width="11" height="19" rx="3" fill="#d4d4d8" />
    </g>
  );
}

function Controller() {
  return (
    <div className="b-stage s-ctl">
      <svg viewBox="0 0 800 224">
        <rect x="2" y="8" width="796" height="208" rx="20" fill="#16161a" stroke="#2c2c34" strokeWidth="2" />
        <Side x={10} color="#38bdf8" />
        <Side x={490} color="#f472b6" flip />
        {[0, 1].map((d) => (
          <g key={d}>
            {[0, 1, 2].map((k) => (
              <g key={k} className="c-knob" style={{ transformOrigin: `${358 + d * 84}px ${38 + k * 32}px`, animationDelay: `${-(d * 2 + k * 1.3)}s` }}>
                <circle cx={358 + d * 84} cy={38 + k * 32} r="11" fill="#26262c" />
                <path d={`M${358 + d * 84} ${30 + k * 32}v7`} stroke="#ededef" strokeWidth="2.5" strokeLinecap="round" />
              </g>
            ))}
            <rect x={356 + d * 84} y="124" width="4" height="54" rx="2" fill="#0b0b0e" />
            <rect className={`c-fade f${d}`} x={348 + d * 84} y="130" width="20" height="11" rx="3" fill="#d4d4d8" />
          </g>
        ))}
        {[0, 1].map((d) =>
          Array.from({ length: 8 }, (_, i) => <rect key={`${d}${i}`} className="c-led" x={389 + d * 14} y={166 - i * 18} width="8" height="13" rx="2" fill={i > 6 ? "#f87171" : i > 5 ? "#fbbf24" : "#34d399"} style={{ animationDelay: `${i * 0.028 + d * 0.06}s`, opacity: i > 5 ? 0.15 : 1 }} />),
        )}
        <rect x="350" y="195" width="100" height="4" rx="2" fill="#0b0b0e" />
        <rect className="c-cross" x="394" y="187" width="12" height="20" rx="3" fill="#d4d4d8" />
      </svg>
    </div>
  );
}

const CARDS: [string, string, string, ReactNode][] = [
  ["w4", "Watch it work the decks", "Ask for a song. A cursor finds it, drags it onto a deck and presses play, right in front of you.", <Cursor key="c" />],
  ["w2", "Loop any line", "Search for words in a song and keep them repeating over the other deck.", <Lyrics key="l" />],
  ["w2", "Take out the vocals", "Or keep only the vocals. It happens live, on whatever is playing.", <Stems key="s" />],
  ["w2", "Flip the genre", "Ask for drum & bass. Waddle lifts the vocals, retimes them and lays them over a new beat.", <Flip key="f" />],
  ["w2", "Drops that line up", "The next song’s drop lands exactly as the blend ends, and the bass swaps with it.", <Drops key="d" />],
  ["w3", "Go live with a light show", "Stream the mix with visuals that move to it, or run your own station on Logos radio.", <OnAir key="o" />],
  ["w3", "Yes, there’s an air horn", "Sixteen pads that hit on the beat. Swap in your own sounds, or grab a loop off a deck.", <Pads key="p" />],
  ["w6", "Plug in and play", "Presets for the Pioneer DJ DDJ‑FLX4 and DDJ‑400. Map any other MIDI controller yourself.", <Controller key="t" />],
];

export function Bento() {
  return (
    <Watched className="bento">
      {CARDS.map(([size, name, text, art]) => (
        <li key={name} className={size}>
          <div aria-hidden="true">{art}</div>
          <h3>{name}</h3>
          <p>{text}</p>
        </li>
      ))}
    </Watched>
  );
}

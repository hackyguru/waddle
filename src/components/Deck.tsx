import { useEffect, useState, type CSSProperties } from "react";
import { useLayout } from "../lib/layout";
import { usePalette } from "./Palette";
import { FxUnit, PerfRow, TempoSlider } from "./DeckPerf";
import { GridPanel } from "./Grid";
import { api, revealSong, songIdOf, streamSrc, usePlaylists, fmtTime, getAnalysis, livePos, loadCues, rememberCues, toast, shiftCamelot, useArtwork, useCues, useStore } from "../lib/api";
import { OverviewWave } from "./Waveforms";
import { DeckQueue } from "./DeckQueue";
import { useDrag, useDropOver } from "../lib/drag";
import { Icon, Popover, pressable } from "./ui";
import { KeyWheel } from "./KeyWheel";
import { SongInfo } from "./SongInfo";
import { LoopFades, LyricsPanel } from "./Lyrics";

/** Bar numbers in the part badge: "28" on a bar line, "28.25" a beat past it (edges dragged by beats). */
const fmtBar = (b: number) => (Math.abs(b - Math.round(b)) < 0.01 ? String(Math.round(b)) : b.toFixed(2).replace(/0$/, ""));

const PAD_COLORS = ["#3ddc84", "#2f8cff", "#ffab3d", "#ff5a8a", "#b78cff", "#3dd6dc", "#ffe14d", "#ff6a3d"];

function HotCues({ deck, trackId }: { deck: number; trackId: number | null }) {
  const cues = useCues((s) => (trackId != null ? s.byId[trackId] : undefined)) ?? null;
  const [edit, setEdit] = useState<{ i: number; x: number; y: number } | null>(null);
  useEffect(() => {
    if (trackId == null) return;
    let live = true;
    const load = () => live && loadCues(trackId).catch(() => {});
    load();
    const i = setInterval(load, 700); // also picks up pads pressed on the controller
    return () => {
      live = false;
      clearInterval(i);
    };
  }, [trackId]);
  return (
    <div className="hotcues">
      {Array.from({ length: 8 }, (_, i) => {
        const set = cues?.hot[i] != null;
        const col = cues?.colors?.[i] ?? PAD_COLORS[i];
        const name = cues?.names?.[i];
        return (
          <button
            key={i}
            className={`pad ${set ? "set" : ""}`}
            style={set ? ({ "--pc": col } as CSSProperties) : undefined}
            disabled={trackId == null}
            title={set ? `${name ? name + " — " : ""}Jump (⇧-click deletes, right-click names / colours it)` : "Set hot cue here"}
            onClick={(e) =>
              api.hotCue(deck, i, e.shiftKey).then(() => {
                if (trackId != null) loadCues(trackId);
              })
            }
            onContextMenu={(e) => {
              e.preventDefault();
              if (!set) return;
              const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
              setEdit({ i, x: r.left + r.width / 2, y: r.bottom });
            }}
          >
            {String.fromCharCode(65 + i)}
            {name && <span className="pad-name">{name}</span>}
          </button>
        );
      })}
      {edit && trackId != null && (
        <Popover x={edit.x} y={edit.y} width={240} onClose={() => setEdit(null)}>
          <div className="sm-title">
            <b>Hot cue {String.fromCharCode(65 + edit.i)}</b>
          </div>
          <input
            className="cue-name"
            autoFocus
            placeholder="Name (e.g. Drop, Vocal in)"
            defaultValue={cues?.names?.[edit.i] ?? ""}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                api.hotCueMeta(trackId, edit.i, (e.target as HTMLInputElement).value).then((c) => rememberCues(trackId, c));
                setEdit(null);
              }
            }}
            onBlur={(e) => api.hotCueMeta(trackId, edit.i, e.target.value).then((c) => rememberCues(trackId, c))}
          />
          <div className="cue-swatches">
            {CUE_SWATCHES.map((c) => (
              <button
                key={c}
                className="swatch"
                style={{ background: c }}
                title={c}
                onClick={() => api.hotCueMeta(trackId, edit.i, undefined, c).then((x) => rememberCues(trackId, x))}
              />
            ))}
          </div>
        </Popover>
      )}
    </div>
  );
}

const CUE_SWATCHES = ["#ff3b3b", "#ff8a2a", "#ffe14d", "#3ddc84", "#3dd6dc", "#2f8cff", "#b78cff", "#ff5a8a", "#e0e0e0"];

/** Memory cues: ◀ / ▶ jump between them, + marks one here. */
function MemoryCues({ deck, trackId }: { deck: number; trackId: number | null }) {
  const n = useCues((s) => (trackId != null ? (s.byId[trackId]?.memory?.length ?? 0) : 0));
  const go = (op: "add" | "prev" | "next") =>
    api
      .memoryCue(deck, op)
      .then((c) => trackId != null && rememberCues(trackId, c))
      .catch((e) => toast(String(e)));
  return (
    <div className="perf-group mem" title="Memory cues — marks on the waveform (right-click one there to rename or delete it)">
      <button className="pbtn sm" disabled={!n} onClick={() => go("prev")} title="Previous memory cue">
        <Icon name="chevronLeft" size={13} />
      </button>
      <button className="pbtn" disabled={trackId == null} onClick={() => go("add")} data-ai={`memory:${deck}`} title="Mark a memory cue here">
        MEM{n ? ` ${n}` : ""}
      </button>
      <button className="pbtn sm" disabled={!n} onClick={() => go("next")} title="Next memory cue">
        <Icon name="chevronRight" size={13} />
      </button>
    </div>
  );
}

function useLiveTick() {
  const [, set] = useState(0);
  useEffect(() => {
    let raf = 0;
    const loop = () => {
      set((x) => (x + 1) % 1000000);
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);
}

/** The deck number, or the song's cover with the number tucked in its corner. */
function DeckArt({ deck, trackId }: { deck: number; trackId?: number }) {
  const art = useArtwork(trackId);
  const [bad, setBad] = useState<string | null>(null);
  if (!art || bad === art) return <div className="deck-num">{deck + 1}</div>;
  return (
    <div className="deck-art">
      <img src={art} alt="" draggable={false} onError={() => setBad(art)} />
      <span className="deck-num">{deck + 1}</span>
    </div>
  );
}

function TimeReadout({ deck }: { deck: number }) {
  useLiveTick();
  const elapsed = useLayout((s) => s.elapsed);
  const d = useStore.getState().ui?.engine.decks[deck];
  if (!d?.track_id) return <div className="time">--:--.-</div>;
  const pos = livePos(deck);
  const remaining = (d.duration - pos) / (d.rate || 1);
  const an = getAnalysis(d.track_id);
  let bar = 0;
  let beatIn = 0;
  if (an) {
    const beat = ((pos - an.first_beat) * an.bpm) / 60;
    bar = Math.floor(beat / 4) + 1;
    beatIn = ((Math.floor(beat) % 4) + 4) % 4;
  }
  // where we are in the 8-bar phrase: mixes land best on the first bar of one
  const inPhrase = bar > 0 ? (bar - 1) % 8 : -1;
  return (
    <div className="time-row">
      <div
        className={`time ${remaining < 30 && d.playing ? "warn" : ""}`}
        onClick={() => useLayout.setState((s) => ({ elapsed: !s.elapsed }))}
        title={elapsed ? "Time played — click for time left" : "Time left — click for time played"}
      >
        {elapsed ? fmtTime(pos / (d.rate || 1), true) : `-${fmtTime(remaining, true)}`}
      </div>
      {bar > 0 && (
        <div className="phrase" title={`Bar ${bar} · bar ${inPhrase + 1} of the 8-bar phrase`}>
          <span className="phrase-bar">{bar}</span>
          <span className="phrase-cells">
            {Array.from({ length: 8 }, (_, i) => (
              <i key={i} className={i < inPhrase ? "done" : i === inPhrase ? `cur b${beatIn}` : ""} />
            ))}
          </span>
        </div>
      )}
    </div>
  );
}

/** VOCALS / MUSIC: hear the singing, the music, or both — on the song playing, in time. */
const MIX_STYLES: [string, string, string][] = [
  ["blend", "Blend", "Smooth crossfade, bass swapped in the middle"],
  ["bass_swap", "Bass swap", "This deck comes in with its bass cut, then the basses swap — punchy"],
  ["filter_sweep", "Filter sweep", "The other deck filters away while this one opens up"],
  ["echo_out", "Echo out", "The other deck echoes out; this one drops in — works at any tempo"],
  ["cut", "Cut", "Straight switch on the next bar"],
];

/** Transition from the playing deck into this one. */
function MixMenu({ deck, x, y, onClose }: { deck: number; x: number; y: number; onClose: () => void }) {
  const [style, setStyle] = useState("blend");
  const [bars, setBars] = useState<number | undefined>(8);
  const go = () => {
    onClose();
    api
      .mixTo(deck, style, style === "cut" ? 1 : bars)
      .then((m) => toast(m, undefined, 6000))
      .catch((e) => toast(String(e)));
  };
  return (
    <Popover x={x} y={y} width={300} onClose={onClose}>
      <div className="sm-title">
        Mix <b>Deck {2 - deck}</b> <Icon name="right" size={11} /> <b>Deck {deck + 1}</b>
      </div>
      {MIX_STYLES.map(([k, l, help]) => (
        <button key={k} className={style === k ? "on" : ""} onClick={() => setStyle(k)} title={help}>
          <Icon name={style === k ? "radioOn" : "radioOff"} size={12} />
          {l}
        </button>
      ))}
      {style !== "cut" && (
        <div className="lf-row mix-len">
          <span className="lp-lbl">Length</span>
          {[4, 8, 16].map((n) => (
            <button key={n} className={`lp-chip ${bars === n ? "on" : ""}`} onClick={() => setBars(n)}>
              {n}
            </button>
          ))}
          <span className="lp-lbl">bars</span>
        </div>
      )}
      <button className="mix-go" onClick={go}>
        <Icon name="play" size={11} />
        Mix on the next bar
      </button>
    </Popover>
  );
}

function StemToggles({ deck }: { deck: number }) {
  const ui = useStore((s) => s.ui);
  const d = ui?.engine.decks[deck];
  const st = ui?.deck_stems[deck];
  if (!d || !st) return null;
  const isStem = !!d.track_id && useStore.getState().byId.get(d.track_id)?.path.startsWith("stem://");
  const na = st.state === "na";
  const [v, m] = [d.stem_mix[0] >= 0.5, d.stem_mix[1] >= 0.5];
  const preparing = st.state === "working" || st.state === "queued";
  const waiting = preparing && (!v || !m); // asked for a change that isn't audible yet
  const toggle = (part: 0 | 1) => {
    const nv = part === 0 ? !v : v;
    const nm = part === 1 ? !m : m;
    api
      .setDeckStems(deck, nv, nm)
      .then((msg) => {
        if (!d.stems && (!nv || !nm)) toast(msg, undefined, 7000);
      })
      .catch((e) => toast(String(e)));
  };
  const why = !d.track_id
    ? ""
    : isStem
      ? "This is already a stem track — load the original song to switch its vocals / music"
      : na
        ? "Available once the song is analyzed"
        : "";
  const prep =
    st.state === "queued"
      ? "Waiting to separate (another song is being separated)…"
      : st.state === "working"
        ? `Separating vocals from music… about ${Math.ceil(st.eta)} s left`
        : st.state === "error"
          ? `Couldn't separate: ${st.error}`
          : st.state === "idle"
            ? "First press separates the song (a few seconds), then it switches by itself"
            : "";
  const tip = (part: string, on: boolean, what: string) =>
    why ||
    `${part} ${on ? "ON" : "OFF"} — click to ${on ? `remove the ${what}` : `bring the ${what} back`}\nThe deck keeps this for every song that plays on it${prep ? `\n${prep}` : ""}`;
  return (
    <div className={`stem-toggles ${waiting ? "waiting" : ""}`}>
      <button
        data-ai={`vocals:${deck}`}
        className={`stog ${v ? "on" : "off"} ${st.state}`}
        disabled={!!why}
        onClick={() => toggle(0)}
        title={tip("Vocals", v, "singing")}
      >
        <Icon name="mic" size={13} />
        <span className="lbl">Vocals</span>
      </button>
      <button
        data-ai={`music:${deck}`}
        className={`stog ${m ? "on" : "off"} ${st.state}`}
        disabled={!!why}
        onClick={() => toggle(1)}
        title={tip("Music", m, "music (drums, bass, everything but the vocals)")}
      >
        <Icon name="note" size={13} />
        <span className="lbl">Music</span>
      </button>
      {preparing && (
        <div className="stem-progress" title={prep}>
          <div style={{ width: `${Math.round(st.progress * 100)}%` }} />
        </div>
      )}
    </div>
  );
}

export function Deck({ deck }: { deck: number }) {
  const ui = useStore((s) => s.ui);
  const byId = useStore((s) => s.byId);
  const d = ui?.engine.decks[deck];
  const track = d?.track_id != null ? byId.get(d.track_id) : undefined;
  const isMaster = ui?.engine.master === deck && !!d?.playing;
  const [wheel, setWheel] = useState<{ x: number; y: number } | null>(null);
  const openWheel = (el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    setWheel({ x: r.right + 4, y: r.bottom });
  };
  const tr = ui?.engine.transition;
  const incoming = tr && tr.to_deck === deck;
  const outgoing = tr && tr.from_deck === deck;
  const tempo = d && d.rate ? (d.rate - 1) * 100 : 0;
  const an = getAnalysis(d?.track_id);
  const dropOver = useDropOver(`deck:${deck}`);
  const dragging = useDrag((s) => s.p != null && s.p.kind !== "plitem");
  const now = ui?.deck_now[deck];
  const fromQueue = !!now && d?.item === now.uid;
  const state = !d?.track_id ? "" : d.starting ? "Starting" : d.playing ? "Playing" : d.ended ? "Ended" : "Ready";
  const [lyrics, setLyrics] = useState<{ x: number; y: number } | null>(null);
  const [loopMenu, setLoopMenu] = useState<{ x: number; y: number } | null>(null);
  const [mixMenu, setMixMenu] = useState<{ x: number; y: number } | null>(null);
  const [grid, setGrid] = useState<{ x: number; y: number } | null>(null);
  const [songMenu, setSongMenu] = useState<{ x: number; y: number } | null>(null);
  const [info, setInfo] = useState<{ x: number; y: number; id: number } | null>(null);
  const playlists = usePlaylists((s) => s.list);
  const other = ui?.engine.decks[1 - deck];
  const canMix = !!d?.track_id && !!other?.playing && !tr;
  // both decks loaded and running at the same tempo
  const matched = !!d?.track_id && !!other?.track_id && d.bpm > 0 && other.bpm > 0 && Math.abs(d.bpm - other.bpm) < 0.05;
  // about to run out with nothing to follow it: no mix planned, nothing queued, other deck free
  const dry =
    !!d?.playing &&
    d.duration - d.pos < 60 &&
    !tr &&
    !ui?.autopilot &&
    !ui?.deck_queues[deck].length &&
    (!other?.track_id || (!!other.ended && !other.playing));

  return (
    <div className={`deck deck-${deck} ${dropOver ? "drop-over" : ""} ${dragging ? "dragging" : ""}`} data-drop={`deck:${deck}`}>
      {dragging && (
        <div className={`drop-hint ${dropOver ? "hot" : ""}`}>
          <b>
            <Icon name="play" size={12} /> Play on Deck {deck + 1} now
          </b>
          <span>{d?.playing ? "blends in on the beat right away" : d?.track_id ? "replaces what's loaded" : "loads it, ready to play"}</span>
        </div>
      )}
      <div className="deck-head">
        <DeckArt deck={deck} trackId={track?.id} />
        <div className="deck-title">
          <div
            className={`title ${track ? "reveal" : ""}`}
            title={track ? `${track.title} — show in the library` : undefined}
            onClick={() => {
              if (!track) return;
              revealSong(track);
            }}
            onContextMenu={(e) => {
              if (!track) return;
              e.preventDefault();
              setSongMenu({ x: e.clientX + 240, y: e.clientY });
            }}
          >
            {track?.title ?? <span className="dim">No track</span>}
          </div>
          <div className="artist">
            <span className="artist-name">{track?.artist}</span>
            {streamSrc(track) && <span className="src-badge">{streamSrc(track)}</span>}
            {track?.path.startsWith("stem://") && (
              <span className="src-badge stem">{track.path.includes("/vocals") ? "Vocals" : "Instr"}</span>
            )}
            {track && (
              <span className="meta">
                {[track.genre, track.energy != null ? `Energy ${track.energy.toFixed(1)}` : "", track.key].filter(Boolean).join(" · ")}
              </span>
            )}
          </div>
        </div>
        <div className="deck-badges">
          {state && <span className={`badge state ${state.toLowerCase()}`}>{state}</span>}
          {isMaster && <span className="badge master">Master</span>}
          {incoming && <span className="badge ai">{tr!.state === "running" ? "Mixing in" : "Next"}</span>}
          {outgoing && tr!.state === "running" && <span className="badge out">Mixing out</span>}
          {d?.xfading && d.playing && <span className="badge ai">Blending</span>}
          {dry && (
            <button className="badge dry" onClick={() => usePalette.setState({ open: true, deck: 1 - deck })} title={`Pick a song for Deck ${2 - deck} (⌘K)`}>
              Nothing next
            </button>
          )}
          {fromQueue && now!.start_bar != null && (
            <span
              className="badge seg click"
              title={d?.repeat ? "Looping a part of this song — click for fades; drag its edges on the waveform to resize" : "Playing a part of this song"}
              onClick={(e) => {
                const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
                setLoopMenu(loopMenu ? null : { x: r.right, y: r.bottom });
              }}
            >
              {d?.repeat && <Icon name="loop" size={10} />}{" "}
              {now!.label ?? "PART"} {fmtBar(now!.start_bar! + 1)}–{fmtBar(now!.end_bar!)}
              <button
                className="badge-x"
                title={d?.repeat ? "Leave the loop — the song plays on from here" : "Play the whole song from here"}
                onClick={(e) => {
                  e.stopPropagation();
                  setLoopMenu(null);
                  api.exitLoop(deck).catch((er) => toast(String(er)));
                }}
              >
                <Icon name="x" size={11} />
              </button>
            </span>
          )}
        </div>
      </div>
      <div className="deck-info">
        <TimeReadout deck={deck} />
        <div className="deck-stats">
          <div
            className={`bpm click ${an?.grid_orig ? "edited" : ""}`}
            data-ai={`bpm:${deck}`}
            title="Click to edit the beat grid (tempo, downbeat, tap)"
            onClick={(e) => {
              if (!d?.track_id) return;
              const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
              setGrid(grid ? null : { x: r.left + r.width / 2, y: r.bottom });
            }}
          >
            {d?.track_id && d.bpm > 0 ? d.bpm.toFixed(1) : "---.-"}
            <span>BPM</span>
          </div>
          <div className={`tempo ${Math.abs(tempo) > 0.05 ? "on" : ""} ${d?.keylock ? "kl" : ""}`} title={d?.keylock ? "Key lock on — the key stays as the tempo changes" : undefined}>
            {tempo >= 0 ? "+" : ""}
            {tempo.toFixed(1)}%
            {d?.keylock && <Icon name="lock" size={9} className="kl-ic" />}
          </div>
          <div
            className={`key ${d?.semis ? "shifted" : ""} ${track?.camelot ?? an?.camelot ? "" : "none"}`}
            title={`${d?.semis ? `${track?.key ?? ""} — key shifted ${d.semis > 0 ? "+" : ""}${Math.round(d.semis)} semitone(s)` : track?.key ?? ""}\nClick: the key wheel`.trim()}
            {...pressable(() => openWheel(document.activeElement as HTMLElement))}
            onClick={(e) => openWheel(e.currentTarget)}
          >
            {shiftCamelot(track?.camelot ?? an?.camelot ?? "--", Math.round(d?.semis ?? 0))}
          </div>
        </div>
      </div>
      {wheel && (
        <KeyWheel
          camelot={shiftCamelot(track?.camelot ?? an?.camelot ?? "", Math.round(d?.semis ?? 0)) || null}
          x={wheel.x}
          y={wheel.y}
          onClose={() => setWheel(null)}
        />
      )}
      <OverviewWave deck={deck} />
      <div className="deck-controls">
        <div className="ctl-group transport">
          <button
            className="btn cue"
            disabled={!d?.track_id}
            onPointerDown={() => api.deckCue(deck, true)}
            onPointerUp={() => api.deckCue(deck, false)}
            onPointerLeave={(e) => e.buttons && api.deckCue(deck, false)}
            title={`CUE — while playing: jump back to the cue point · while paused: set the cue here (hold to preview) · key ${deck ? "K" : "D"}`}
          >
            Cue
          </button>
          <button
            data-ai={`play:${deck}`}
            className={`btn play ${d?.playing ? "on" : ""} ${d?.starting ? "wait" : ""}`}
            disabled={!d?.track_id}
            title={`${d?.playing ? "Pause" : "Play — if the other deck is playing, it comes in on its next bar, beat-matched"} · key ${deck ? "J" : "F"}`}
            onClick={() => (d?.playing || d?.starting ? api.pause(deck) : api.play(deck))}
          >
            <Icon name={d?.playing ? "pause" : "play"} size={15} />
          </button>
          <button
            className={`btn sync ${matched ? "matched" : ""}`}
            disabled={!d?.track_id}
            onClick={() => api.deckSync(deck)}
            title={`${matched ? `Same tempo as deck ${2 - deck}. ` : ""}SYNC — match tempo and beat to the other deck · key ${deck ? "L" : "S"}`}
          >
            Sync
          </button>
        </div>
        <div className="ctl-group tools">
          <button
            data-ai={`repeat:${deck}`}
            className={`tool ${d?.repeat ? "on" : ""}`}
            disabled={!d?.track_id}
            onClick={() => api.setRepeat(deck, !d?.repeat)}
            title={d?.repeat ? "Loop is ON — this song (or part) repeats seamlessly. Click to turn off." : "Loop — repeat this song (or the part playing) seamlessly"}
          >
            <Icon name="loop" />
            <span className="lbl">Loop</span>
          </button>
          <StemToggles deck={deck} />
          <button
            data-ai={`lyrics:${deck}`}
            className={`tool ${lyrics ? "on" : ""}`}
            onClick={(e) => {
              const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
              setLyrics(lyrics ? null : { x: r.left + r.width / 2, y: r.bottom });
            }}
            title="Lyrics — find a line (e.g. “waiting for love”), jump to it, or loop it on this deck in time with the other deck"
          >
            <Icon name="lyrics" />
            <span className="lbl">Lyrics</span>
          </button>
          <button
            data-ai={`mix:${deck}`}
            className={`tool mix ${mixMenu ? "on" : ""} ${incoming ? "busy" : ""}`}
            disabled={!canMix && !mixMenu}
            onClick={(e) => {
              const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
              setMixMenu(mixMenu ? null : { x: r.right, y: r.bottom });
            }}
            title={
              canMix
                ? `Mix into this deck — a transition from Deck ${2 - deck} into Deck ${deck + 1}, starting on the next bar`
                : !d?.track_id
                  ? "Load a song here to mix into it"
                  : tr
                    ? "A mix is already going"
                    : `Mix into this deck — Deck ${2 - deck} needs to be playing`
            }
          >
            <Icon name="next" />
            <span className="lbl">Mix</span>
          </button>
          <button
            data-ai={`eject:${deck}`}
            className="tool"
            disabled={!d?.track_id}
            onClick={() => api.eject(deck)}
            title="Eject — take this song off the deck (the next one in its queue gets loaded)"
          >
            <Icon name="eject" />
            <span className="lbl">Eject</span>
          </button>
        </div>
        <div className="ctl-group cues" title="Hot cues: click an empty pad to mark this spot, click a lit pad to jump there (⇧-click deletes)">
          <span className="ctl-label">Cues</span>
          <HotCues deck={deck} trackId={d?.track_id ?? null} />
          <MemoryCues deck={deck} trackId={d?.track_id ?? null} />
        </div>
      </div>
      <div className="deck-perf">
        <PerfRow deck={deck} />
        <FxUnit deck={deck} />
        <TempoSlider deck={deck} />
      </div>
      <DeckQueue deck={deck} />
      {mixMenu && <MixMenu deck={deck} x={mixMenu.x} y={mixMenu.y} onClose={() => setMixMenu(null)} />}
      {loopMenu && (
        <Popover x={loopMenu.x} y={loopMenu.y} width={280} onClose={() => setLoopMenu(null)}>
          <div className="sm-title">
            <b>{now?.label ?? "Part"}</b> · drag its edges on the waveform to resize
          </div>
          <LoopFades deck={deck} />
          <button
            onClick={() => {
              setLoopMenu(null);
              api.exitLoop(deck).catch((er) => toast(String(er)));
            }}
          >
            <Icon name="x" />
            Leave the loop
          </button>
        </Popover>
      )}
      {songMenu && track && (
        <Popover x={songMenu.x} y={songMenu.y} width={240} onClose={() => setSongMenu(null)}>
          <div className="sm-title">
            <b>{track.title}</b>
          </div>
          <button
            onClick={() => {
              setSongMenu(null);
              revealSong(track);
            }}
          >
            <Icon name="search" />
            Show in the library
          </button>
          {track.bpm ? (
            <button
              onClick={() => {
                setSongMenu(null);
                const lo = Math.floor(track.bpm! * 0.97);
                const hi = Math.ceil(track.bpm! * 1.03);
                useLayout.setState({ lib: true });
                useStore.setState({ view: "collection", search: `${lo}-${hi}${track.camelot ? ` ~${track.camelot}` : ""}` });
              }}
            >
              <Icon name="waves" />
              Songs that mix with this
            </button>
          ) : null}
          {byId.get(songIdOf(track))?.path.startsWith("/") && (
            <button
              onClick={() => {
                setSongMenu(null);
                api.revealTrack(songIdOf(track)).catch((e) => toast(String(e)));
              }}
            >
              <Icon name="folder" />
              Show in Finder
            </button>
          )}
          {byId.get(songIdOf(track))?.path.startsWith("/") && (
            <button
              onClick={() => {
                setSongMenu(null);
                setInfo({ ...songMenu, id: songIdOf(track) });
              }}
            >
              <Icon name="pencil" />
              Edit info…
            </button>
          )}
          {playlists.some((p) => !p.smart) && <div className="sm-sep" />}
          {playlists
            .filter((p) => !p.smart)
            .map((p) => (
              <button
                key={p.id}
                onClick={() => {
                  setSongMenu(null);
                  const sid = songIdOf(track);
                  if (p.tracks.includes(sid)) return toast(`Already in “${p.name}”`);
                  api
                    .playlistUpdate(p.id, { tracks: [...p.tracks, sid] })
                    .then(() => toast(`Added to “${p.name}”`))
                    .catch((e) => toast(String(e)));
                }}
              >
                <Icon name="playlist" />
                Add to {p.name}
              </button>
            ))}
        </Popover>
      )}
      {info && byId.get(info.id) && <SongInfo key={info.id} t={byId.get(info.id)!} x={info.x} y={info.y} onClose={() => setInfo(null)} />}
      {grid && d?.track_id != null && <GridPanel deck={deck} x={grid.x} y={grid.y} onClose={() => setGrid(null)} />}
      {lyrics && <LyricsPanel deck={deck} x={lyrics.x} y={lyrics.y} onClose={() => setLyrics(null)} />}
    </div>
  );
}


import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { create } from "zustand";
import { api, revealSong, exportPlaylist, importFilesDialog, importFolderDialog, bpmClose, stemPart, camelotCompatible, fmtTime, nSongs, toast, Track, useArtwork, usePlaylists, useStore } from "../lib/api";
import { sendToDeck } from "../lib/drag";
import { toggleAI, useLayout } from "../lib/layout";
import { quickTransition } from "./Mixer";
import { useSamplerOpen } from "./Sampler";
import { useKeysHelp } from "./Keys";
import { useWelcome } from "./Welcome";
import { Hl, Icon, IconName } from "./ui";
import { tracklist } from "../lib/tracklist";

/** `deck`: opened from an empty deck, so songs go there. */
export const usePalette = create<{ open: boolean; deck?: number }>(() => ({ open: false }));

type Action = { id: string; label: string; icon: IconName; keys?: string; run: () => unknown; when?: () => boolean };
type Item = { kind: "action"; a: Action } | { kind: "track"; t: Track; fit?: boolean } | { kind: "ask"; text: string };

const st = () => useStore.getState();
const decks = () => st().ui?.engine.decks;

/** The deck a song from the palette should go to: an empty one, else the one that isn't playing. */
function targetDeck(): number {
  const want = usePalette.getState().deck;
  if (want != null) return want;
  const d = decks();
  if (!d) return 0;
  if (!d[0].track_id) return 0;
  if (!d[1].track_id) return 1;
  if (d[0].playing && !d[1].playing) return 1;
  if (d[1].playing && !d[0].playing) return 0;
  return 1 - (st().ui?.engine.master ?? 0);
}

const ACTIONS: Action[] = [
  { id: "qt", label: "Quick transition", icon: "zap", keys: "T", run: () => quickTransition() },
  ...[0, 1].flatMap((n): Action[] => [
    {
      id: `play${n}`,
      label: `Play / pause deck ${n + 1}`,
      icon: "play",
      keys: n ? "J" : "F",
      when: () => !!decks()?.[n].track_id,
      run: () => (decks()?.[n].playing ? api.pause(n) : api.play(n)),
    },
    { id: `sync${n}`, label: `Sync deck ${n + 1}`, icon: "waves", keys: n ? "L" : "S", when: () => !!decks()?.[n].track_id, run: () => api.deckSync(n) },
    { id: `next${n}`, label: `Next on deck ${n + 1}`, icon: "next", when: () => (st().ui?.deck_queues[n].length ?? 0) > 0, run: () => api.deckSkip(n).then((m) => toast(m)) },
  ]),
  { id: "skip", label: "Skip this song", icon: "next", when: () => !!st().ui?.autopilot, run: () => api.skip().then((m) => toast(m)) },
  { id: "stopset", label: "Stop the AI set", icon: "stop", when: () => !!st().ui?.autopilot, run: () => api.stopSet() },
  { id: "sampler", label: "Sampler", icon: "grid", run: () => useSamplerOpen.setState((s) => ({ open: !s.open })) },
  { id: "waves", label: "Big waveforms", icon: "waves", run: () => useLayout.setState((s) => ({ waves: !s.waves })) },
  { id: "ai", label: "Minimize / show the AI DJ", icon: "sparkles", keys: "A", run: toggleAI },
  { id: "lib", label: "Hide / show the library", icon: "folder", keys: "H", run: () => useLayout.setState((s) => ({ lib: !s.lib })) },
  { id: "v-coll", label: "Collection", icon: "folder", run: () => (st().setView("collection"), useLayout.setState({ lib: true })) },
  { id: "v-queue", label: "AI Queue", icon: "playlist", run: () => (st().setView("queue"), useLayout.setState({ lib: true })) },
  { id: "v-hist", label: "Played", icon: "playlist", run: () => (st().setView("history"), useLayout.setState({ lib: true })) },
  { id: "v-aud", label: "Audius", icon: "headphones", run: () => (st().setView("audius"), useLayout.setState({ lib: true })) },
  {
    id: "copy-set",
    label: "Copy the set's tracklist",
    icon: "copy",
    when: () => !!st().ui?.history.length,
    run: () => {
      const { ui, byId } = st();
      const rows = (ui?.history ?? []).map((id) => byId.get(id)).filter((t): t is Track => !!t);
      const at = ui?.history_at?.length === ui?.history.length ? ui?.history_at : undefined;
      return navigator.clipboard.writeText(tracklist(rows, at, false)).then(() => toast(`Copied ${nSongs(rows.length)}`));
    },
  },
  {
    id: "export-set",
    label: "Export the set as M3U…",
    icon: "share",
    when: () => !!st().ui?.history.length,
    run: () => exportPlaylist(`Set ${new Date().toLocaleDateString()}`, st().ui?.history ?? []),
  },
  { id: "imp-files", label: "Import music files…", icon: "fileAdd", run: () => importFilesDialog() },
  { id: "imp-dir", label: "Add a music folder…", icon: "folderAdd", run: () => importFolderDialog() },
  { id: "connect", label: "Connect an AI", icon: "plug", when: () => !st().ui?.agent_available, run: () => st().setShowConnect(true) },
  {
    id: "compact",
    label: "Compact library rows",
    icon: "sliders",
    run: () => useLayout.setState((s) => ({ compact: !s.compact })),
  },
  {
    id: "dupes",
    label: "Find duplicate songs",
    icon: "copy",
    run: () => (useLayout.setState({ lib: true }), useStore.setState({ view: "collection", search: "is:dupe" })),
  },
  { id: "new", label: "Songs added lately", icon: "plus", run: () => (useLayout.setState({ lib: true }), useStore.setState({ view: "collection", search: "is:new" })) },
  { id: "fresh", label: "Songs you've never played", icon: "sparkles", run: () => (useLayout.setState({ lib: true }), useStore.setState({ view: "collection", search: "is:fresh" })) },
  { id: "unrated", label: "Songs without a rating", icon: "star", run: () => (useLayout.setState({ lib: true }), useStore.setState({ view: "collection", search: "is:unrated" })) },
  { id: "tour", label: "Welcome tour", icon: "sparkles", run: () => useWelcome.setState({ open: true }) },
  { id: "keys", label: "Keyboard shortcuts", icon: "sliders", keys: "?", run: () => useKeysHelp.setState({ open: true }) },
  { id: "prefs", label: "Preferences", icon: "settings", keys: "⌘,", run: () => st().setShowPrefs(true) },
];

/** With nothing typed: up to 5 songs that would mix with what's playing (tempo and key), not yet played. */
function fits(tracks: Track[]): Track[] {
  const ui = st().ui;
  if (!ui) return [];
  const m = ui.engine.decks[ui.engine.master];
  const cur = m.track_id ? st().byId.get(m.track_id) : undefined;
  if (!cur || !m.bpm) return [];
  const skip = new Set([...ui.history, ...ui.engine.decks.map((d) => d.track_id ?? -1)]);
  return tracks
    .filter((t) => t.status === "ok" && !skip.has(t.id) && !stemPart(t) && bpmClose(t.bpm, m.bpm) && camelotCompatible(cur.camelot, t.camelot))
    .sort((a, b) => Math.abs((a.energy ?? 5) - (cur.energy ?? 5)) - Math.abs((b.energy ?? 5) - (cur.energy ?? 5)))
    .slice(0, 5);
}

function score(hay: string, words: string[]) {
  let s = 0;
  for (const w of words) {
    const i = hay.indexOf(w);
    if (i < 0) return -1;
    s += i === 0 ? 3 : hay[i - 1] === " " ? 2 : 1;
  }
  return s;
}

/** A song's cover, or a note (sparkles when it's a suggestion that fits). */
function PalArt({ id, fit }: { id: number; fit?: boolean }) {
  const art = useArtwork(id);
  return (
    <span className={`pal-ic ${fit ? "ai" : ""} ${art ? "art" : ""}`} title={fit ? "Mixes with what's playing" : undefined}>
      {art ? <img src={art} alt="" /> : <Icon name={fit ? "sparkles" : "note"} size={14} />}
      {art && fit && <i className="pal-fit" />}
    </span>
  );
}

export function Palette() {
  const open = usePalette((s) => s.open);
  const tracks = useStore((s) => s.tracks);
  const [q, setQ] = useState("");
  const qWords = useMemo(() => q.toLowerCase().split(/\s+/).filter(Boolean), [q]);
  const [sel, setSel] = useState(0);
  const list = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.code === "KeyK") {
        e.preventDefault();
        if (e.repeat || (document.querySelector(".modal-bg") && !usePalette.getState().open)) return;
        usePalette.setState((s) => ({ open: !s.open, deck: undefined }));
      } else if (e.key === "Escape" && usePalette.getState().open) {
        // works even when focus left the input (clicked the palette's chrome)
        usePalette.setState({ open: false });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  useEffect(() => {
    if (open) {
      setQ("");
      setSel(0);
    }
  }, [open]);

  const items: Item[] = useMemo(() => {
    const words = q.toLowerCase().split(/\s+/).filter(Boolean);
    // playlists are places to go, found by name
    const pls: Action[] = words.length
      ? usePlaylists.getState().list.map((p) => ({
          id: `pl:${p.id}`,
          label: `Playlist: ${p.name}`,
          icon: p.smart ? "sparkles" : "playlist",
          run: () => (st().setView(`pl:${p.id}`), useLayout.setState({ lib: true })),
        }))
      : [];
    const acts = [...ACTIONS, ...pls].filter((a) => (a.when ? a.when() : true))
      .map((a) => ({ a, s: words.length ? score(a.label.toLowerCase(), words) : 0 }))
      .filter((x) => x.s >= 0)
      .sort((x, y) => y.s - x.s)
      .map((x): Item => ({ kind: "action", a: x.a }));
    if (!words.length) return [...fits(tracks).map((t): Item => ({ kind: "track", t, fit: true })), ...acts.slice(0, 8)];
    const songs = tracks
      .filter((t) => t.status === "ok")
      .map((t) => ({ t, s: score(`${t.title} ${t.artist}`.toLowerCase(), words) }))
      .filter((x) => x.s >= 0)
      .sort((x, y) => y.s - x.s)
      .slice(0, 8)
      .map((x): Item => ({ kind: "track", t: x.t }));
    const ask: Item[] = st().ui?.agent_available ? [{ kind: "ask", text: q.trim() }] : [];
    return [...songs, ...acts.slice(0, 4), ...ask];
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [q, tracks, open]);

  useEffect(() => setSel(0), [q]);
  useEffect(() => {
    list.current?.querySelector(".pal-item.on")?.scrollIntoView({ block: "nearest" });
  }, [sel]);

  if (!open) return null;
  const close = () => usePalette.setState({ open: false });
  const run = (it: Item, alt = false, reveal = false, queue = false) => {
    close();
    if (it.kind === "action") return Promise.resolve(it.a.run()).catch((e) => toast(String(e)));
    if (it.kind === "ask") return api.aiBrief(it.text).catch((e) => toast(String(e)));
    if (queue) {
      // ⌘: onto the AI queue
      const t = it.t;
      if (st().ui?.queue.includes(t.id)) return toast(`${t.title} is already in the AI queue`);
      return api
        .queueAdd([t.id])
        .then((q) => toast(q.includes(t.id) ? `Added ${t.title} to the AI queue` : `${t.title} is already playing`))
        .catch((e) => toast(String(e)));
    }
    if (reveal) {
      // ⇧: just find it in the library
      revealSong(it.t);
      return;
    }
    const d = targetDeck();
    sendToDeck(alt ? 1 - d : d, it.t.id);
  };
  const deck = targetDeck();

  return createPortal(
    <div className="pal-bg" onPointerDown={(e) => e.target === e.currentTarget && close()}>
      <div className="pal" role="dialog">
        <div className="pal-input">
          <Icon name="search" size={15} />
          <input
            autoFocus
            value={q}
            placeholder="Search songs and actions"
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") close();
              else if (e.key === "ArrowDown") {
                e.preventDefault();
                setSel((s) => Math.min(items.length - 1, s + 1));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setSel((s) => Math.max(0, s - 1));
              } else if (e.key === "Enter" && !e.nativeEvent.isComposing && items[sel]) {
                e.preventDefault();
                run(items[sel], e.altKey, e.shiftKey, e.metaKey || e.ctrlKey);
              }
            }}
          />
          <kbd>esc</kbd>
        </div>
        <div className="pal-list" ref={list}>
          {items.length === 0 && <div className="pal-empty">No matches</div>}
          {items.map((it, i) => (
            <div
              key={it.kind === "track" ? `t${it.t.id}` : it.kind === "action" ? it.a.id : "ask"}
              className={`pal-item ${i === sel ? "on" : ""}`}
              onPointerMove={() => i !== sel && setSel(i)}
              onClick={(e) => run(it, e.altKey, e.shiftKey, e.metaKey || e.ctrlKey)}
            >
              {it.kind === "track" ? (
                <>
                  <PalArt id={it.t.id} fit={it.fit} />
                  <span className="pal-main">
                    <span className="pal-title">
                      <Hl text={it.t.title} words={qWords} />
                    </span>
                    <span className="pal-sub">
                      <Hl text={it.t.artist} words={qWords} />
                    </span>
                  </span>
                  <span className="pal-meta">
                    {it.t.bpm ? it.t.bpm.toFixed(0) : ""}
                    {it.t.camelot && <b>{it.t.camelot}</b>}
                    {fmtTime(it.t.duration)}
                  </span>
                  {i === sel && (
                    <kbd className={`deck-${deck}`} title={`⌥↵ Deck ${2 - deck} · ⌘↵ AI Queue · ⇧↵ show in the library`}>
                      ↵ Deck {deck + 1}
                    </kbd>
                  )}
                </>
              ) : it.kind === "action" ? (
                <>
                  <span className="pal-ic">
                    <Icon name={it.a.icon} size={14} />
                  </span>
                  <span className="pal-main">
                    <span className="pal-title">
                      <Hl text={it.a.label} words={qWords} />
                    </span>
                  </span>
                  {it.a.keys && <kbd>{it.a.keys}</kbd>}
                </>
              ) : (
                <>
                  <span className="pal-ic ai">
                    <Icon name="sparkles" size={14} />
                  </span>
                  <span className="pal-main">
                    <span className="pal-title">
                      Ask the AI DJ: <i>{it.text}</i>
                    </span>
                  </span>
                </>
              )}
            </div>
          ))}
        </div>
      </div>
    </div>,
    document.body,
  );
}

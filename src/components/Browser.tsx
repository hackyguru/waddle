import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { beginDrag, queuePlaylist, sendToDeck, useDrag, useDropOver } from "../lib/drag";
import { stemPart, streamSrc } from "../lib/api";
import { overlayOpen, typing } from "./Keys";
import { tracklist } from "../lib/tracklist";
import { useLayout, useSetEnd } from "../lib/layout";
import { ActBtn, Hl, Icon, Popover, pressable, type IconName } from "./ui";
import { TapTempo } from "./TapTempo";
import { SongInfo } from "./SongInfo";
import { api, bpmClose, camelotCompatible, hardMix, nSongs, smoothOrder, fmtTime, livePos, importFilesDialog, importFolderDialog, exportPlaylist, toast, Track, refreshLibrary, usePlaylists, useStore, View } from "../lib/api";
import { SmartEditor } from "./Playlists";

/** Library row height: compact rows fit more songs (Preferences › Appearance). */
/** Library columns that can be hidden (right-click the header). */
const COLS: [string, string][] = [
  ["artist", "Artist"],
  ["genre", "Genre"],
  ["bpm", "BPM"],
  ["key", "Key"],
  ["en", "Energy"],
  ["dur", "Time"],
  ["rating", "Rating"],
];
const rowH = () => (useLayout.getState().compact ? 22 : 26);
const SIDE_ICONS = { collection: "folder", queue: "sparkles", history: "check", audius: "headphones" } as const;

type SortKey = "id" | "title" | "artist" | "genre" | "bpm" | "camelot" | "energy" | "duration" | "rating";

const plOf = (v: View) => (v.startsWith("pl:") ? Number(v.slice(3)) : null);

/** The set's energy arc: what's been played, what's on, what's queued — one dot per song. */
/** How long a list plays end to end: "1 h 12 min" (or "Plays for 1 h 12 min" as a tooltip). */
function totalLen(rows: Track[], short = false) {
  const s = rows.reduce((a, t) => a + (t.duration || 0), 0);
  if (!s) return undefined;
  const mins = Math.round(s / 60);
  const h = Math.floor(mins / 60);
  const m = mins % 60;
  const txt = h ? `${h} h ${m} min` : `${Math.max(1, m)} min`;
  return short ? txt : `Plays for ${txt}`;
}

function SetFlow() {
  const ui = useStore((s) => s.ui);
  const byId = useStore((s) => s.byId);
  if (!ui) return null;
  const e = ui.engine;
  const nowId = e.decks[e.master].track_id;
  const past = ui.history.filter((id) => id !== nowId);
  const ids = [...past, ...(nowId ? [nowId] : []), ...ui.queue.filter((id) => id !== nowId)];
  const pts = ids.map((id) => byId.get(id)).filter((t): t is Track => !!t && t.energy != null);
  if (pts.length < 2) return null;
  const W = 1000;
  const H = 56;
  const x = (i: number) => 14 + (i * (W - 28)) / (pts.length - 1);
  // scaled to this set's own range (at least 3 points tall) so the arc is readable
  const es = pts.map((t) => t.energy!);
  let lo = Math.min(...es) - 0.5;
  let hi = Math.max(...es) + 0.5;
  if (hi - lo < 3) {
    const mid = (hi + lo) / 2;
    lo = mid - 1.5;
    hi = mid + 1.5;
  }
  const y = (v: number) => H - 8 - ((v - lo) / (hi - lo)) * (H - 18);
  const nowAt = nowId ? pts.findIndex((t) => t.id === nowId) : -1;
  const line = pts.map((t, i) => `${i ? "L" : "M"}${x(i).toFixed(1)},${y(t.energy!).toFixed(1)}`).join(" ");
  const area = `${line} L${x(pts.length - 1)},${H} L${x(0)},${H} Z`;
  return (
    <div className="set-flow" title="Energy across the set">
      <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none">
        <defs>
          <linearGradient id="sf-fill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0" stopColor="var(--accent)" stopOpacity="0.35" />
            <stop offset="1" stopColor="var(--accent)" stopOpacity="0" />
          </linearGradient>
        </defs>
        <path d={area} fill="url(#sf-fill)" />
        <path d={line} fill="none" stroke="var(--accent)" strokeWidth="2" vectorEffect="non-scaling-stroke" />
      </svg>
      {pts.map((t, i) => (
        <span
          key={`${t.id}-${i}`}
          className={`sf-dot ${i === nowAt ? "now" : nowAt >= 0 && i < nowAt ? "past" : ""}`}
          style={{ left: `${(x(i) / W) * 100}%`, top: `${(y(t.energy!) / H) * 100}%` }}
          title={`${t.title} · energy ${t.energy!.toFixed(1)}${t.bpm ? ` · ${t.bpm.toFixed(0)} BPM` : ""}`}
        />
      ))}
    </div>
  );
}

/** One search word: text anywhere, or "170-175" (BPM range), "174" (about that BPM), "4*" (rated 4+). */
/** The plain words of a search (not ranges, ~keys or ratings), to highlight. */
/** artist:"Name With Spaces" — songs by that artist (any part of the artist field). */
const ARTIST_RE = /artist:"([^"]*)"?/gi;
const artistsIn = (search: string) => [...search.matchAll(ARTIST_RE)].map((m) => m[1].trim().toLowerCase()).filter(Boolean);

function plainWords(search: string): string[] {
  return search
    .replace(ARTIST_RE, " ")
    .toLowerCase()
    .split(/\s+/)
    .filter((w) => w && !w.startsWith("-") && !/^(\d{2,3}(-\d{2,3})?|~\d{1,2}[ab]|[1-5]\*|(is|key):\w+)$/.test(w));
}

/** "Played 3 times · last on Dec 12" (nothing for a song never played in a set). */
function playedLine(t: Track): string {
  if (!t.plays) return "";
  const when = t.last_played ? ` · last on ${new Date(t.last_played * 1000).toLocaleDateString([], { month: "short", day: "numeric" })}` : "";
  return `Played ${t.plays === 1 ? "once" : `${t.plays} times`}${when}`;
}

/** Same song twice in the library: same title and artist, whatever the file. */
const songKey = (t: Track) => `${t.title.trim().toLowerCase()}\u0000${t.artist.trim().toLowerCase()}`;

function wordMatches(w: string, t: Track, hay: string, dupes: Set<string>): boolean {
  // "-remix": leave those out
  if (w.length > 1 && w.startsWith("-")) return !wordMatches(w.slice(1), t, hay, dupes);
  if (w === "is:dupe") return dupes.has(songKey(t));
  if (w === "is:unrated") return !t.rating;
  if (w === "is:failed") return t.status === "error";
  if (w === "is:fresh") return !t.plays;
  if (w === "is:new") return !!t.added && Date.now() / 1000 - t.added < 14 * 86400;
  const exact = /^key:(\d{1,2}[ab])$/.exec(w);
  if (exact) return t.camelot?.toLowerCase() === exact[1];
  const range = /^(\d{2,3})-(\d{2,3})$/.exec(w);
  if (range && t.bpm) {
    const [lo, hi] = [Number(range[1]), Number(range[2])].sort((a, b) => a - b);
    return t.bpm >= lo - 0.5 && t.bpm <= hi + 0.5;
  }
  const key = /^~(\d{1,2}[ab])$/.exec(w);
  if (key) return camelotCompatible(key[1].toUpperCase(), t.camelot);
  const stars = /^([1-5])\*$/.exec(w);
  if (stars) return (t.rating ?? 0) >= Number(stars[1]);
  if (/^\d{2,3}$/.test(w) && t.bpm) {
    const n = Number(w);
    if (n >= 60 && n <= 220 && Math.abs(t.bpm - n) <= 2) return true;
  }
  return hay.includes(w);
}

/** A chip that asks once more before it acts (the second click within 3 s does it). */
function ConfirmChip({ icon, label, ask, title, run }: { icon: IconName; label: string; ask: string; title: string; run: () => Promise<unknown> }) {
  const [sure, setSure] = useState(false);
  useEffect(() => {
    if (!sure) return;
    const t = setTimeout(() => setSure(false), 3000);
    return () => clearTimeout(t);
  }, [sure]);
  return (
    <button
      className={`chip ${sure ? "danger" : ""}`}
      title={title}
      onClick={() => {
        if (!sure) return setSure(true);
        setSure(false);
        run().catch((e) => toast(String(e)));
      }}
    >
      <Icon name={sure ? "check" : icon} size={12} />
      <span className={sure ? "" : "chip-lbl"}>{sure ? ask : label}</span>
    </button>
  );
}

/** Stars for a song, shown straight away and saved in the background. */
function rate(id: number | number[], v: number) {
  const ids = new Set(Array.isArray(id) ? id : [id]);
  useStore.setState((s) => {
    const tracks = s.tracks.map((x) => (ids.has(x.id) ? { ...x, rating: v } : x));
    return { tracks, byId: new Map(tracks.map((x) => [x.id, x])) };
  });
  (ids.size > 1 ? api.setRatings([...ids], v) : api.setRating([...ids][0], v)).catch((er) => toast(String(er)));
}

function Stars({ t }: { t: Track }) {
  const r = t.rating ?? 0;
  return (
    <div className="stars" onPointerDown={(e) => e.stopPropagation()}>
      {[1, 2, 3, 4, 5].map((n) => (
        <span
          key={n}
          className={n <= r ? "on" : ""}
          title={`${n} star${n === 1 ? "" : "s"}${n === r ? " (click again to clear)" : ""}`}
          onClick={(e) => {
            e.stopPropagation();
            rate(t.id, n === r ? 0 : n);
          }}
        >
          <Icon name="star" size={11} filled={n <= r} />
        </span>
      ))}
    </div>
  );
}

function PlaylistItem({ id, name, n, smart, on, onMenu }: { id: number; name: string; n: number; smart: boolean; on: boolean; onMenu: (x: number, y: number) => void }) {
  const over = useDropOver(`pl:${id}`);
  return (
    <div
      data-drop={`pl:${id}`}
      data-ai={`view:pl:${id}`}
      className={`side-item pl ${on ? "on" : ""} ${over ? "drop-over" : ""}`}
      onClick={() => useStore.getState().setView(`pl:${id}`)}
      {...pressable(() => useStore.getState().setView(`pl:${id}`))}
      onContextMenu={(e) => {
        e.preventDefault();
        onMenu(e.clientX, e.clientY);
      }}
      onPointerDown={(e) => beginDrag(e, { kind: "plitem", id, label: name })}
      title={smart ? "Intelligent playlist — its rules pick the tracks (right-click to edit)" : "Drag songs here · right-click to rename or delete"}
    >
      <span className="pl-name">
        <span className="pl-ic">
          <Icon name={smart ? "sparkles" : "playlist"} size={12} />
        </span>
        <span className="pl-text">{name}</span>
      </span>
      <span className="count">{n}</span>
    </div>
  );
}

function camelotSort(c: string | null) {
  if (!c) return 999;
  const n = parseInt(c, 10);
  return n * 2 + (c.endsWith("B") ? 1 : 0);
}

export function Sidebar() {
  const view = useStore((s) => s.view);
  const setView = useStore((s) => s.setView);
  const ui = useStore((s) => s.ui);
  const total = useStore((s) => s.tracks.filter((t) => !stemPart(t)).length);
  const playlists = usePlaylists((s) => s.list);
  const [plMenu, setPlMenu] = useState<{ id: number; x: number; y: number } | null>(null);
  const [smartEdit, setSmartEdit] = useState<{ id: number | null; x: number; y: number } | null>(null);
  const [renaming, setRenaming] = useState<number | null>(null);
  const newPlaylist = async () => {
    const n = playlists.filter((p) => p.name.startsWith("New playlist")).length;
    const id = await api.playlistCreate(n ? `New playlist ${n + 1}` : "New playlist");
    setView(`pl:${id}`);
    setRenaming(id);
  };
  const overQueue = useDropOver("aiq");
  // after a big import, say when it's done, and how many songs couldn't be analyzed
  const pending = ui?.library_pending ?? 0;
  const tracks = useStore((s) => s.tracks);
  const peak = useRef(0);
  const batch = useRef(new Set<number>());
  useEffect(() => {
    if (pending > 0) for (const t of tracks) if (t.status !== "ok" && t.status !== "error") batch.current.add(t.id);
  }, [pending, tracks]);
  useEffect(() => {
    if (pending > 0) {
      peak.current = Math.max(peak.current, pending);
      return;
    }
    const n = peak.current;
    const ids = batch.current;
    peak.current = 0;
    batch.current = new Set();
    if (n < 5) return;
    // the list can be a moment behind the count: read it fresh before saying how it went
    refreshLibrary()
      .catch(() => {})
      .then(() => {
        const failed = useStore.getState().tracks.filter((t) => ids.has(t.id) && t.status === "error").length;
        if (!failed) return toast(`All ${nSongs(n)} analyzed`);
        toast(`Analysis finished · ${nSongs(failed)} failed`, { label: "Show", run: () => useStore.setState({ view: "collection", search: "is:failed" }) }, 8000);
      });
  }, [pending]);
  const items: [View, string, number | undefined][] = [
    ["collection", "Collection", total],
    ["queue", "AI Queue", ui?.queue.length],
    ["history", "Played", ui?.history.length],
    ["audius", "Free sources", undefined],
  ];
  const importFiles = importFilesDialog;
  const addFolder = importFolderDialog;
  const [addMenu, setAddMenu] = useState<{ x: number; y: number } | null>(null);
  return (
    <div className="sidebar">
      {items.map(([v, label, n]) => (
        <div
          key={v}
          data-ai={`view:${v}`}
          data-drop={v === "queue" ? "aiq" : undefined}
          className={`side-item ${view === v ? "on" : ""} ${v === "queue" && overQueue ? "drop-over" : ""}`}
          onClick={() => setView(v)}
          {...pressable(() => setView(v))}
        >
          <span className="side-label">
            <Icon name={SIDE_ICONS[v as keyof typeof SIDE_ICONS] ?? "folder"} size={13} />
            {label}
          </span>
          {n != null && <span className="count">{n}</span>}
        </div>
      ))}
      <div className="side-add-top">
        <div className="add-split">
          <button className="btn add-main" title="Browse for audio files to add to your collection" onClick={importFiles}>
            <Icon name="fileAdd" size={13} />
            Add music…
          </button>
          <button
            className="btn add-caret"
            title="More ways to add — a whole folder"
            aria-label="More add options"
            onClick={(e) => {
              const b = e.currentTarget.getBoundingClientRect();
              setAddMenu({ x: b.left, y: b.bottom + 4 });
            }}
          >
            ▾
          </button>
        </div>
        {addMenu && (
          <Popover x={addMenu.x} y={addMenu.y} width={190} onClose={() => setAddMenu(null)}>
            <button
              className="menu-item"
              onClick={() => {
                setAddMenu(null);
                importFiles();
              }}
            >
              <Icon name="fileAdd" size={13} /> Add files…
            </button>
            <button
              className="menu-item"
              onClick={() => {
                setAddMenu(null);
                addFolder();
              }}
            >
              <Icon name="folderAdd" size={13} /> Add folder…
            </button>
          </Popover>
        )}
      </div>
      <div className="side-head">
        <span>Playlists</span>
        <button title="New playlist" onClick={newPlaylist}>
          <Icon name="plus" size={13} />
        </button>
        <button title="New intelligent playlist — rules pick the tracks (BPM, key, genre, energy, rating…)" onClick={(e) => setSmartEdit({ id: null, x: e.clientX, y: e.clientY })}>
          <Icon name="sparkles" size={13} />
        </button>
      </div>
      <div className="side-pls">
        {playlists.map((p) =>
          renaming === p.id ? (
            <input
              key={p.id}
              className="pl-rename"
              autoFocus
              defaultValue={p.name}
              onFocus={(e) => e.currentTarget.select()}
              onKeyDown={(e) => {
                if (e.key === "Enter") e.currentTarget.blur();
                if (e.key === "Escape") setRenaming(null);
              }}
              onBlur={(e) => {
                const v = e.currentTarget.value.trim();
                if (v && v !== p.name) api.playlistUpdate(p.id, { name: v });
                setRenaming(null);
              }}
            />
          ) : (
            <PlaylistItem key={p.id} id={p.id} name={p.name} n={p.tracks.length} smart={!!p.smart} on={view === `pl:${p.id}`} onMenu={(x, y) => setPlMenu({ id: p.id, x, y })} />
          ),
        )}
      </div>
      {plMenu && (
        <Popover x={plMenu.x} y={plMenu.y} width={220} onClose={() => setPlMenu(null)}>
          {(() => {
            const p = playlists.find((x) => x.id === plMenu.id);
            if (!p) return null;
            return (
              <>
                <div className="sm-title">
                  <b>{p.name}</b>
                </div>
                <button
                  onClick={() => {
                    setPlMenu(null);
                    setRenaming(p.id);
                  }}
                >
                  <Icon name="pencil" />
                  Rename
                </button>
                {p.smart && (
                  <button
                    onClick={() => {
                      setPlMenu(null);
                      setSmartEdit({ id: p.id, x: plMenu.x, y: plMenu.y });
                    }}
                  >
                    <Icon name="sparkles" />
                    Edit rules
                  </button>
                )}
                {p.tracks.length > 0 && (
                  <button
                    onClick={() => {
                      setPlMenu(null);
                      queuePlaylist(p.id);
                    }}
                  >
                    <Icon name="queueAdd" />
                    Add to the AI queue
                  </button>
                )}
                {p.tracks.length > 0 && (
                  <button
                    title={p.smart ? "A regular playlist with the songs that match right now" : undefined}
                    onClick={() => {
                      setPlMenu(null);
                      api
                        .playlistCreate(`${p.name} copy`, { tracks: p.tracks })
                        .then((id) => toast(`Made “${p.name} copy”`, { label: "Open", run: () => setView(`pl:${id}`) }))
                        .catch((e) => toast(String(e)));
                    }}
                  >
                    <Icon name="copy" />
                    Duplicate
                  </button>
                )}
                {p.tracks.length > 0 && (
                  <button
                    onClick={() => {
                      setPlMenu(null);
                      exportPlaylist(p.name, p.tracks);
                    }}
                  >
                    <Icon name="share" />
                    Export as M3U…
                  </button>
                )}
                <button
                  className="danger"
                  onClick={() => {
                    setPlMenu(null);
                    if (view === `pl:${p.id}`) setView("collection");
                    api.playlistDelete(p.id).then(() => toast(`Deleted “${p.name}” (the songs stay in your collection)`));
                  }}
                >
                  <Icon name="trash" />
                  Delete playlist
                </button>
              </>
            );
          })()}
        </Popover>
      )}
      {smartEdit && <SmartEditor id={smartEdit.id} x={smartEdit.x} y={smartEdit.y} onClose={() => setSmartEdit(null)} />}
      <div className="side-sep" />
      {ui && ui.library_pending > 0 && (
        <div className="analyzing">
          <div className="spinner" /> Analyzing {ui.library_pending} track{ui.library_pending === 1 ? "" : "s"}
        </div>
      )}
    </div>
  );
}

function EnergyBar({ v }: { v: number | null }) {
  if (v == null) return <span className="dim">–</span>;
  return (
    <div className="energy">
      <div style={{ width: `${v * 10}%`, background: v > 7 ? "#ff6a3d" : v > 4.5 ? "#ffb23d" : "#3ddc84" }} />
    </div>
  );
}

export function Browser() {
  const tracks = useStore((s) => s.tracks);
  const byId = useStore((s) => s.byId);
  const view = useStore((s) => s.view);
  const search = useStore((s) => s.search);
  const setSearch = useStore((s) => s.setSearch);
  const queueKey = useStore((s) => s.ui?.queue.join(",") ?? "");
  const historyKey = useStore((s) => s.ui?.history.join(",") ?? "");
  const queue = useMemo(() => (queueKey ? queueKey.split(",").map(Number) : []), [queueKey]);
  const history = useMemo(() => (historyKey ? historyKey.split(",").map(Number) : []), [historyKey]);
  const played = useMemo(() => new Set(history), [history]);
  // when each played song started (unix secs), aligned with history — only if the lengths agree
  const atKey = useStore((s) => (s.ui?.history_at?.length === s.ui?.history.length ? (s.ui?.history_at ?? []).join(",") : ""));
  const historyAt = useMemo(() => (atKey ? atKey.split(",").map(Number) : null), [atKey]);
  // song id → when it last started (for the ✓ on played songs)
  const playedAt = useMemo(() => {
    const m = new Map<number, number>();
    if (historyAt) history.forEach((id, i) => m.set(id, historyAt[i]));
    return m;
  }, [history, historyAt]);
  const playA = useStore((s) => s.ui?.engine.decks[0].track_id ?? null);
  const playB = useStore((s) => s.ui?.engine.decks[1].track_id ?? null);
  const [sort, setSort] = useState<{ key: SortKey; dir: 1 | -1 } | null>(() => {
    try {
      const v = JSON.parse(localStorage.getItem("waddle.sort") ?? "null");
      return v && typeof v.key === "string" && (v.dir === 1 || v.dir === -1) ? v : null;
    } catch {
      return null;
    }
  });
  useEffect(() => {
    try {
      localStorage.setItem("waddle.sort", JSON.stringify(sort));
    } catch {
      /* not remembered */
    }
  }, [sort]);
  const [scrollTop, setScrollTop] = useState(0);
  const [height, setHeight] = useState(400);
  // re-measure when the window or the library pane resizes, or the list leaves a blank gap
  useEffect(() => {
    const el = bodyRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setHeight(el.clientHeight));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const compact = useLayout((s) => s.compact);
  const [selected, setSelected] = useState<number | null>(null);
  // which row of the list is selected (the same song can be in a list twice)
  const selRow = useRef(-1);
  // ⌘-click / ⇧-click: several songs at once (queue them, or put them in a playlist)
  const [multi, setMulti] = useState<number[]>([]);
  const [multiMenu, setMultiMenu] = useState<{ x: number; y: number } | null>(null);
  useEffect(() => setMulti([]), [view]);
  useEffect(() => {
    if (!multi.length) return;
    const esc = (e: KeyboardEvent) => e.key === "Escape" && !document.querySelector(".modal-bg, .stem-menu, .pal-bg, .sampler, body.dragging") && setMulti([]);
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [multi.length]);
  const [match, setMatch] = useState<{ bpm: boolean; key: boolean }>({ bpm: false, key: false });
  // the crate without what's already been played this set
  const [hidePlayed, setHidePlayed] = useState(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const playlists = usePlaylists((s) => s.list);
  const plId = plOf(view);
  const pl = plId != null ? playlists.find((p) => p.id === plId) : undefined;
  const manualPl = !!pl && !pl.smart;
  const dragOver = useDrag((s) => (s.p && s.p.kind !== "plitem" ? s.over : null));
  // what the filters match against: the deck playing (the master), else deck 1
  const refDeck = useStore((s) => {
    const e = s.ui?.engine;
    if (!e) return -1;
    return e.decks[e.master].track_id ? e.master : e.decks[0].track_id ? 0 : e.decks[1].track_id ? 1 : -1;
  });
  const refId = useStore((s) => (refDeck >= 0 ? (s.ui?.engine.decks[refDeck].track_id ?? null) : null));
  const refBpm = useStore((s) => (refDeck >= 0 ? Math.round((s.ui?.engine.decks[refDeck].bpm ?? 0) * 10) / 10 : 0));
  const ref = useMemo(() => (refId != null ? { id: refId, bpm: refBpm } : null), [refId, refBpm]);
  const refKey = ref ? byId.get(ref.id)?.camelot : null;

  // each row remembers its position in the real queue / playlist, so remove and reorder
  // hit the right song even while a search or BPM/KEY filter is narrowing the view
  const { rows, srcIdx } = useMemo(() => {
    type Row = [Track, number];
    const from = (ids: number[]) => ids.map((id, i) => [byId.get(id), i]).filter((r) => r[0]) as Row[];
    let list: Row[];
    if (view === "queue") list = from(queue ?? []);
    else if (view === "history") list = from(history ?? []);
    else if (pl) list = from(pl.tracks);
    else list = tracks.map((t, i) => [t, i] as Row);
    // one row per song: vocals-only / instrumental is a switch on the deck, not another track
    // (the AI's DnB-flip stems still play from its queues, they just don't clutter the crate)
    if (view === "collection") list = list.filter(([t]) => !stemPart(t));
    const artists = artistsIn(search);
    const words = search.replace(ARTIST_RE, " ").toLowerCase().split(/\s+/).filter(Boolean);
    if (artists.length) list = list.filter(([t]) => artists.every((a) => t.artist.toLowerCase().includes(a)));
    if (words.length) {
      const dupes = new Set<string>();
      if (words.some((w) => w.endsWith("is:dupe"))) {
        const seen = new Set<string>();
        for (const t of tracks) {
          if (stemPart(t)) continue;
          const k = songKey(t);
          if (seen.has(k)) dupes.add(k);
          seen.add(k);
        }
      }
      list = list.filter(([t]) => {
        const hay = `${t.title} ${t.artist} ${t.album} ${t.genre} ${t.camelot ?? ""} ${t.path}`.toLowerCase();
        return words.every((w) => wordMatches(w, t, hay, dupes));
      });
    }
    if (hidePlayed && view !== "history") list = list.filter(([t]) => !played.has(t.id));
    if (match.bpm && ref) list = list.filter(([t]) => t.id !== ref.id && bpmClose(t.bpm, ref.bpm));
    if (match.key && refKey) list = list.filter(([t]) => t.id !== ref?.id && camelotCompatible(refKey, t.camelot));
    if (sort && (view === "collection" || (pl && !manualPl) || match.bpm || match.key)) {
      const k = sort.key;
      list = [...list].sort(([a], [b]) => {
        const va = k === "camelot" ? camelotSort(a.camelot) : (a[k] ?? "");
        const vb = k === "camelot" ? camelotSort(b.camelot) : (b[k] ?? "");
        return (va < vb ? -1 : va > vb ? 1 : 0) * sort.dir;
      });
    }
    return { rows: list.map((r) => r[0]), srcIdx: list.map((r) => r[1]) };
  }, [tracks, byId, view, search, sort, queue, history, pl, manualPl, match, ref, refKey, hidePlayed, played]);

  // hardware browse encoder + LOAD buttons
  const rowsRef = useRef(rows);
  rowsRef.current = rows;
  const selRef = useRef(selected);
  selRef.current = selected;
  useEffect(() => {
    const subs = [
      listen<number>("midi://browse", (e) => {
        const list = rowsRef.current;
        if (!list.length) return;
        const cur = list[selRow.current]?.id === selRef.current ? selRow.current : list.findIndex((t) => t.id === selRef.current);
        const next = Math.max(0, Math.min(list.length - 1, (cur < 0 ? -1 : cur) + e.payload));
        setSelected(list[next].id);
        selRow.current = next;
        const el = bodyRef.current;
        if (el) {
          const top = next * rowH();
          if (top < el.scrollTop) el.scrollTop = top;
          else if (top + rowH() > el.scrollTop + el.clientHeight) el.scrollTop = top + rowH() - el.clientHeight;
        }
      }),
      listen<number>("midi://load", (e) => {
        const t = rowsRef.current.find((x) => x.id === selRef.current);
        if (t) load(e.payload, t).catch(() => {});
        else toast("Select a track with the browse knob first");
      }),
      listen("midi://browse_press", () => {
        const order: View[] = ["collection", "queue", "history"];
        const v = useStore.getState().view;
        useStore.getState().setView(order[(order.indexOf(v) + 1) % order.length]);
      }),
    ];
    return () => subs.forEach((p) => p.then((u) => u()));
  }, []);

  const start = Math.max(0, Math.floor(scrollTop / rowH()) - 5);
  const end = Math.min(rows.length, Math.ceil((scrollTop + height) / rowH()) + 5);

  const header = (key: SortKey, label: string, cls = "") => (
    <div
      className={`th ${cls} ${sort?.key === key ? "sorted" : ""}`}
      onClick={() => setSort((s) => (s?.key === key ? { key, dir: s.dir === 1 ? -1 : 1 } : { key, dir: 1 }))}
    >
      {label}
      {sort?.key === key && <Icon name={sort.dir === 1 ? "up" : "down"} size={11} className="sort-ic" />}
    </div>
  );

  // 1 / 2 buttons, double-click and the controller's LOAD: onto that deck (its queue if it's busy)
  const load = async (deck: number, t: Track, now = false) => {
    if (t.status !== "ok") {
      toast("Still analyzing that song");
      throw new Error("not ready");
    }
    // the button only flashes ✓ when the song actually landed
    if (!(await sendToDeck(deck, t.id, null, now))) throw new Error("load failed");
  };
  /** When a queued song should come on, roughly: the song on air, then the ones ahead of it. */
  const queueEta = (at: number) => {
    const st = useStore.getState();
    const e = st.ui?.engine;
    const m = e?.decks[e.master];
    // the queue only moves on by itself during an AI set
    if (!st.ui?.autopilot || !m?.playing || !m.track_id) return undefined;
    let secs = Math.max(0, (m.duration - livePos(e!.master)) / (m.rate || 1));
    for (const id of (queue ?? []).slice(0, at)) secs += st.byId.get(id)?.duration ?? 0;
    const when = new Date(Date.now() + secs * 1000);
    return `Around ${when.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
  };
  const headRow = useRef(0);
  const headFor = useRef<number[] | null>(null);
  const [menu, setMenu] = useState<{ t: Track; idx: number; x: number; y: number } | null>(null);
  const [tapFor, setTapFor] = useState<{ t: Track; x: number; y: number } | null>(null);
  const [infoFor, setInfoFor] = useState<{ t: Track; x: number; y: number } | null>(null);
  const hlWords = useMemo(() => plainWords(search), [search]);
  // a song that failed analysis: why (shown in its menu)
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    setProblem(null);
    if (menu?.t.status === "error") api.trackProblem(menu.t.id).then((p) => setProblem(p || null)).catch(() => {});
  }, [menu]);
  // right-click the header: choose which columns show
  const hiddenCols = useLayout((s) => s.hidden);
  const [colMenu, setColMenu] = useState<{ x: number; y: number } | null>(null);

  // a song clicked on a deck: find it in the list, select it and bring it into view
  const reveal = useStore((s) => s.reveal);
  useEffect(() => {
    if (reveal == null) return;
    if (match.bpm || match.key) return setMatch({ bpm: false, key: false });
    if (hidePlayed && played.has(reveal)) return setHidePlayed(false);
    const i = rows.findIndex((r) => r.id === reveal);
    const body = bodyRef.current;
    if (i < 0) toast("That song isn't in the library");
    else {
      setSelected(reveal);
      selRow.current = i;
      setMulti([]);
      if (body) body.scrollTop = Math.max(0, i * rowH() - body.clientHeight / 2 + rowH() / 2);
    }
    useStore.setState({ reveal: null });
  }, [reveal, rows, match, hidePlayed, played]);

  // ↑ ↓ walk the list (from the search box too), ⏎ loads the song like a double-click
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || (e.metaKey && e.key.toLowerCase() !== "a") || e.ctrlKey || e.altKey || e.isComposing) return;
      const body = bodyRef.current;
      if (!body || !body.offsetParent || overlayOpen() || !rows.length) return;
      const el = e.target as HTMLElement | null;
      const inSearch = !!el?.classList?.contains("search");
      // sliders, checkboxes and text fields keep their own keys (the library search box shares)
      if (!inSearch && (typing(el) || el?.tagName === "INPUT")) return;
      // ⌘A: every song in the list (in the search box it selects the text, as usual)
      if (e.metaKey) {
        if (inSearch) return;
        e.preventDefault();
        setMulti([...new Set(rows.map((r) => r.id))]);
        return;
      }
      const cur =
        selected == null ? -1 : rows[selRow.current]?.id === selected ? selRow.current : rows.findIndex((r) => r.id === selected);
      // 1–5 rate the selected song, 0 clears it
      const digit = /^Digit([0-5])$/.exec(e.code);
      // ⇧1 / ⇧2: onto that deck
      if (digit && e.shiftKey && (digit[1] === "1" || digit[1] === "2")) {
        if (e.repeat || inSearch || cur < 0) return;
        e.preventDefault();
        load(Number(digit[1]) - 1, rows[cur]).catch(() => {});
        return;
      }
      if (digit) {
        if (e.shiftKey || e.repeat || inSearch || (cur < 0 && multi.length < 2)) return;
        e.preventDefault();
        if (multi.length > 1) {
          rate(multi, Number(digit[1]));
          toast(digit[1] === "0" ? `Cleared ${multi.length} ratings` : `Rated ${multi.length} songs ${"★".repeat(Number(digit[1]))}`);
        } else rate(rows[cur].id, Number(digit[1]));
        return;
      }
      // Q: the selected song(s) go to the AI queue
      if (e.code === "KeyQ" && !e.shiftKey && !inSearch && view !== "queue") {
        const inQ = new Set(useStore.getState().ui?.queue ?? []);
        const all = multi.length ? multi : cur >= 0 ? [rows[cur].id] : [];
        if (!all.length || e.repeat) return;
        e.preventDefault();
        const ids = all.filter((id) => !inQ.has(id));
        if (!ids.length) return toast(all.length > 1 ? "Already in the AI queue" : `${rows.find((r) => r.id === all[0])?.title ?? "It"} is already in the AI queue`);
        api
          .queueAdd(ids)
          .then(() => toast(ids.length > 1 ? `Added ${ids.length} songs to the AI queue` : `Added ${rows.find((r) => r.id === ids[0])?.title ?? "it"} to the AI queue`))
          .catch((err) => toast(String(err)));
        return;
      }
      // ⌫ in the AI Queue or a playlist: take the selected song(s) out
      if ((e.key === "Backspace" || e.key === "Delete") && !inSearch && (view === "queue" || manualPl)) {
        if (e.repeat || (!multi.length && cur < 0)) return;
        e.preventDefault();
        if (multi.length) removeIds(new Set(multi));
        else {
          // just this row (the same song can be in the list twice)
          const list = [...(view === "queue" ? (queue ?? []) : (pl?.tracks ?? []))];
          list.splice(srcIdx[cur], 1);
          replaceList(list, 1);
        }
        setMulti([]);
        setSelected(null);
        return;
      }
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp" && e.key !== "Enter") return;
      if (e.key === "Enter" && el?.closest?.('button, a, [role="button"], [role="tab"]')) return;
      if (e.key === "Enter") {
        if (cur < 0 || e.repeat) return;
        e.preventDefault();
        load(useStore.getState().ui?.engine.decks[0].playing ? 1 : 0, rows[cur]).catch(() => {});
        return;
      }
      e.preventDefault();
      // ⇧↑ ⇧↓ grow / shrink a selection from the selected song
      if (e.shiftKey && cur >= 0) {
        // keep growing from where the last ⇧-arrow left off; any other selection grows from its far end
        let from = cur;
        if (multi.length && headFor.current === multi) from = headRow.current;
        else if (multi.length) {
          const inSel = new Set(multi);
          const at = rows.map((r, i) => (inSel.has(r.id) ? i : -1)).filter((i) => i >= 0);
          if (at.length) from = Math.abs(at[0] - cur) > Math.abs(at[at.length - 1] - cur) ? at[0] : at[at.length - 1];
        }
        const head = Math.max(0, Math.min(rows.length - 1, from + (e.key === "ArrowDown" ? 1 : -1)));
        headRow.current = head;
        const [lo, hi] = cur < head ? [cur, head] : [head, cur];
        const sel = lo === hi ? [] : rows.slice(lo, hi + 1).map((r) => r.id);
        headFor.current = sel;
        setMulti(sel);
        const top = head * rowH();
        if (top < body.scrollTop) body.scrollTop = top;
        else if (top + rowH() > body.scrollTop + body.clientHeight) body.scrollTop = top + rowH() - body.clientHeight;
        return;
      }
      const next = Math.max(0, Math.min(rows.length - 1, cur < 0 ? 0 : cur + (e.key === "ArrowDown" ? 1 : -1)));
      setSelected(rows[next].id);
      selRow.current = next;
      setMulti([]);
      const top = next * rowH();
      if (top < body.scrollTop) body.scrollTop = top;
      else if (top + rowH() > body.scrollTop + body.clientHeight) body.scrollTop = top + rowH() - body.clientHeight;
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  /** Replace the AI Queue's or this playlist's songs, with an Undo in the toast. */
  const replaceList = async (next: number[], n: number) => {
    const isQ = view === "queue";
    const plId = pl?.id;
    const prev = isQ ? [...(queue ?? [])] : [...(pl?.tracks ?? [])];
    const live = () => (isQ ? (useStore.getState().ui?.queue ?? []) : (usePlaylists.getState().list.find((x) => x.id === plId)?.tracks ?? []));
    const set = (l: number[]) => (isQ ? api.queueSet(l) : plId != null ? api.playlistUpdate(plId, { tracks: l }) : Promise.resolve());
    // what was taken out, and where (next is prev minus some entries, in order)
    const removed: [number, number][] = [];
    for (let i = 0, j = 0; i < prev.length; i++) {
      if (j < next.length && next[j] === prev[i]) j++;
      else removed.push([i, prev[i]]);
    }
    // undo puts those back into the list as it is by then (the set may have moved on)
    const undo = () => {
      const cur = [...live()];
      for (const [i, id] of removed) cur.splice(Math.min(i, cur.length), 0, id);
      set(cur).catch((e) => toast(String(e)));
    };
    try {
      await set(next);
      toast(n === 1 ? "Removed 1 song" : `Removed ${n} songs`, { label: "Undo", run: undo }, 6000);
    } catch (e) {
      toast(String(e));
    }
  };
  const smoothQueue = async () => {
    const isQ = view === "queue";
    const plId = pl?.id;
    const live = () => (isQ ? (useStore.getState().ui?.queue ?? []) : (usePlaylists.getState().list.find((x) => x.id === plId)?.tracks ?? []));
    const set = (l: number[]) => (isQ ? api.queueSet(l) : plId != null ? api.playlistUpdate(plId, { tracks: l }) : Promise.resolve());
    const prev = [...live()];
    // the queue follows the song on air; a playlist keeps its first song
    const from = isQ ? (ref ? byId.get(ref.id) : undefined) : undefined;
    const next = smoothOrder(prev, (id) => byId.get(id), from);
    if (next.every((id, i) => id === prev[i])) return toast("Already in a smooth order");
    await set(next);
    toast(isQ ? "Queue smoothed" : "Playlist smoothed", {
      label: "Undo",
      run: () => {
        const l = live();
        if (l.length === next.length && l.every((id, i) => id === next[i])) set(prev).catch((e) => toast(String(e)));
        else toast("It has changed since");
      },
    }, 6000);
  };
  const removeIds = (gone: Set<number>) => {
    const cur = view === "queue" ? (queue ?? []) : (pl?.tracks ?? []);
    const next = cur.filter((id) => !gone.has(id));
    return replaceList(next, cur.length - next.length);
  };
  const removeFromQueue = (idx: number) => {
    const q = [...(queue ?? [])];
    q.splice(idx, 1);
    replaceList(q, 1);
  };

  return (
    <div className="browser">
      <div className="browser-bar">
        <input
          data-ai="search"
          className="search"
          placeholder="Search title, artist, genre, key, folder…"
          title={"Search title, artist, genre, key or folder\n170-175  BPM range\n174  about 174 BPM\n~8A  keys that mix with 8A · key:8A  just 8A\n4*  rated 4 stars or more\n-remix  leave out remixes\nis:dupe  the same song twice\nartist:\"Name\"  by that artist\nis:new  added in the last 2 weeks · is:fresh  never played\nis:unrated · is:failed"}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          onKeyDown={(e) => {
            if (e.key !== "Escape") return;
            // first clears the search, then leaves the box (so the deck keys work again)
            if (search) {
              e.stopPropagation();
              setSearch("");
            } else e.currentTarget.blur();
          }}
        />
        {search && (
          <button className="search-x" title="Clear (esc)" onClick={() => setSearch("")}>
            <Icon name="x" size={12} />
          </button>
        )}
        <button
          className={`chip ${match.bpm ? "on" : ""}`}
          disabled={!ref}
          onClick={() => setMatch((m) => ({ ...m, bpm: !m.bpm }))}
          title={ref ? `Only songs within ±6% of ${ref.bpm.toFixed(1)} BPM (half / double time count)` : "Load a song to match against"}
        >
          BPM ≈ {ref ? ref.bpm.toFixed(0) : "–"}
        </button>
        <button
          className={`chip ${match.key ? "on" : ""}`}
          disabled={!refKey}
          onClick={() => setMatch((m) => ({ ...m, key: !m.key }))}
          title={refKey ? `Only songs in a key that mixes with ${refKey} (same, ±1, or relative major / minor)` : "Load a song to match against"}
        >
          KEY ≈ {refKey ?? "–"}
        </button>
        {view !== "history" && history.length > 0 && (
          <button className={`chip ${hidePlayed ? "on" : ""}`} onClick={() => setHidePlayed((v) => !v)} title="Hide the songs already played this set">
            <Icon name="check" size={11} />
            <span className="chip-lbl">Hide played</span>
          </button>
        )}
        <div className="browser-count" title={totalLen(rows)}>
          {pl && (
            <b className="pl-title">
              {pl.smart && <Icon name="sparkles" size={12} />}
              {pl.name} ·{" "}
            </b>
          )}
          {rows.length} {rows.length === 1 ? "track" : "tracks"}
          {view !== "collection" && rows.length > 1 && <span className="count-len"> · {totalLen(rows, true)}</span>}
        </div>
        {view === "history" && rows.length > 0 && (
          <ActBtn
            className="chip"
            title="Copy the set's tracklist"
            onRun={() => navigator.clipboard.writeText(tracklist(rows, useStore.getState().ui?.history_at, search || match.bpm || match.key))}
          >
            <Icon name="copy" size={12} />
            <span className="chip-lbl">Copy</span>
          </ActBtn>
        )}
        {view === "history" && rows.length > 0 && (
          <ActBtn
            className="chip"
            title="Save these songs as a playlist"
            onRun={async () => {
              const name = `Set ${new Date().toLocaleDateString([], { month: "short", day: "numeric" })}`;
              // the whole set, each song once, in the order it was first played (not the filtered view)
              const ids = [...new Set(useStore.getState().ui?.history ?? [])];
              const id = await api.playlistCreate(name, { tracks: ids });
              toast(`Saved “${name}” · ${nSongs(ids.length)}`, { label: "Open", run: () => useStore.getState().setView(`pl:${id}`) });
            }}
          >
            <Icon name="queueAdd" size={12} />
            <span className="chip-lbl">Save</span>
          </ActBtn>
        )}
        {view === "history" && rows.length > 0 && (
          <ConfirmChip
            icon="plus"
            label="New set"
            ask="Clear played?"
            title="Start a new set — clears the played list and the set timer"
            run={async () => {
              // the old set can still be kept, from the toast
              const ids = [...new Set(useStore.getState().ui?.history ?? [])];
              const name = `Set ${new Date().toLocaleDateString([], { month: "short", day: "numeric" })}`;
              await api.historyClear();
              useSetEnd.setState({ at: null });
              toast(
                "New set",
                ids.length > 1
                  ? {
                      label: "Save the last one",
                      run: () =>
                        api
                          .playlistCreate(name, { tracks: ids })
                          .then((id) => toast(`Saved “${name}” · ${nSongs(ids.length)}`, { label: "Open", run: () => useStore.getState().setView(`pl:${id}`) }))
                          .catch((e) => toast(String(e))),
                    }
                  : undefined,
                8000,
              );
            }}
          />
        )}
        {(view === "queue" || manualPl) && rows.length > 2 && (
          <ActBtn
            className="chip"
            title={`Reorder so each song mixes easily into the next (tempo and key)${view === "queue" ? ", starting from the song on air" : ""}`}
            onRun={smoothQueue}
          >
            <Icon name="waves" size={12} />
            <span className="chip-lbl">Smooth</span>
          </ActBtn>
        )}
        {view === "queue" && rows.length > 0 && (
          <ConfirmChip icon="trash" label="Clear" ask="Clear queue?" title="Empty the AI queue" run={() => api.queueSet([]).then(() => toast("Queue cleared"))} />
        )}
      </div>
      {(view === "queue" || view === "history") && <SetFlow />}
      <div className={`table ${compact ? "compact" : ""} ${hiddenCols.map((c) => `no-${c}`).join(" ")}`}>
        <div
          className="tr thead"
          onContextMenu={(e) => {
            e.preventDefault();
            setColMenu({ x: e.clientX + 200, y: e.clientY });
          }}
        >
          {view === "history" && historyAt ? (
            <div className="th idx at">Time</div>
          ) : view === "collection" ? (
            <div
              className={`th idx ${sort?.key === "id" ? "sorted" : ""}`}
              title={sort?.key === "id" && sort.dir === -1 ? "Newest first" : sort?.key === "id" ? "Oldest first" : "Sort by when added"}
              onClick={() => setSort((s) => (s?.key === "id" ? (s.dir === -1 ? { key: "id", dir: 1 } : null) : { key: "id", dir: -1 }))}
            >
              {sort?.key === "id" ? <Icon name={sort.dir === 1 ? "up" : "down"} size={11} className="sort-ic" /> : "#"}
            </div>
          ) : (
            <div className="th idx">#</div>
          )}
          {header("title", "Title", "grow")}
          {header("artist", "Artist", "grow artist")}
          {header("genre", "Genre", "genre")}
          {header("bpm", "BPM", "num bpm-col")}
          {header("camelot", "Key", "num key-col")}
          {header("energy", "Energy", "en")}
          {header("duration", "Time", "num dur")}
          {header("rating", "Rating", "rating")}
          <div className="th actions" />
        </div>
        <div
          className="tbody"
          ref={bodyRef}
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        >
          {rows.length === 0 && (
            <div className="empty">
              {view === "collection" && tracks.length === 0 ? (
                <>
                  <div className="empty-title">Your crate is empty</div>
                  <div>Drop music here to import</div>
                  <div className="empty-actions">
                    <button className="chip" onClick={() => importFolderDialog()}>
                      <Icon name="folderAdd" size={12} /> Add a folder
                    </button>
                    <button className="chip" onClick={() => importFilesDialog()}>
                      <Icon name="fileAdd" size={12} /> Import files
                    </button>
                    <button className="chip" onClick={() => useStore.getState().setView("audius")}>
                      <Icon name="headphones" size={12} /> Browse free sources
                    </button>
                  </div>
                </>
              ) : search || match.bpm || match.key || (hidePlayed && view !== "history" && played.size > 0) ? (
                <>
                  <div>No matches</div>
                  <button
                    className="chip"
                    onClick={() => {
                      setSearch("");
                      setMatch({ bpm: false, key: false });
                      setHidePlayed(false);
                    }}
                  >
                    Clear filters
                  </button>
                </>
              ) : view === "queue" ? (
                <div>Nothing queued</div>
              ) : view === "history" ? (
                <div>Nothing played yet</div>
              ) : pl && !pl.smart && !pl.tracks.length ? (
                <div>Empty playlist</div>
              ) : pl?.smart ? (
                <div>No matches</div>
              ) : (
                <div>No tracks</div>
              )}
            </div>
          )}
          <div style={{ height: rows.length * rowH(), position: "relative" }}>
            {rows.slice(start, end).map((t, i) => {
              const idx = start + i;
              const src = srcIdx[idx];
              const playing = t.id === playA || t.id === playB;
              const wasPlayed = !playing && view !== "history" && played.has(t.id);
              const startedAt = view === "history" && historyAt?.[src] ? new Date(historyAt[src] * 1000) : null;
              // against what's playing: does it mix? (only once a song is loaded to compare with)
              const other = ref && t.id !== ref.id && t.status === "ok";
              const bpmFit = other ? (bpmClose(t.bpm, ref.bpm) ? "fit" : "nofit") : "";
              const keyFit = other && refKey ? (camelotCompatible(refKey, t.camelot) ? "fit" : "nofit") : "";
              return (
                <div
                  key={`${t.id}-${idx}`}
                  className={`tr ${selected === t.id || multi.includes(t.id) ? "sel" : ""} ${playing ? "playing" : ""} ${t.status !== "ok" ? "pending" : ""} ${wasPlayed ? "was-played" : ""} ${(manualPl && dragOver === `pl:${plId}:${src}`) || (view === "queue" && dragOver === `aiq:${src}`) ? "drop-target" : ""}`}
                  style={{ position: "absolute", top: idx * rowH(), left: 0, right: 0, height: rowH() }}
                  onClick={(e) => {
                    if (e.metaKey || e.ctrlKey) {
                      const base = multi.length ? multi : selected != null ? [selected] : [];
                      setMulti(base.includes(t.id) ? base.filter((x) => x !== t.id) : [...base, t.id]);
                    } else if (e.shiftKey && selected != null) {
                      const a = rows.findIndex((r) => r.id === selected);
                      const [lo, hi] = a < idx ? [a, idx] : [idx, a];
                      if (a >= 0) setMulti(rows.slice(lo, hi + 1).map((r) => r.id));
                    } else {
                      setSelected(t.id);
                      selRow.current = idx;
                      setMulti([]);
                    }
                  }}
                  onDoubleClick={() => load(useStore.getState().ui?.engine.decks[0].playing ? 1 : 0, t).catch(() => {})}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    setSelected(t.id);
                    selRow.current = idx;
                    setMenu({ t, idx: src, x: e.clientX + 260, y: e.clientY });
                  }}
                  data-track-row={t.id}
                  data-drop={manualPl ? `pl:${plId}:${src}` : view === "queue" ? `aiq:${src}` : undefined}
                  onPointerDown={(e) =>
                    t.status === "ok" &&
                    beginDrag(e, {
                      kind: "track",
                      id: t.id,
                      label: t.title,
                      from: manualPl ? { pl: plId!, idx: src } : undefined,
                      fromQ: view === "queue" ? src : undefined,
                    })
                  }
                >
                  <div
                    className={`td idx ${startedAt ? "at" : ""}`}
                    title={
                      startedAt
                        ? `Started ${startedAt.toLocaleTimeString()}`
                        : wasPlayed && playedAt.has(t.id)
                          ? `Played at ${new Date(playedAt.get(t.id)! * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`
                          : view === "queue"
                            ? queueEta(src)
                            : undefined
                    }
                  >
                    {playing ? <Icon name="play" size={10} /> : wasPlayed ? <Icon name="check" size={11} /> : startedAt ? startedAt.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false }) : idx + 1}
                  </div>
                  <div className="td grow title-cell">
                    {(view === "queue" || manualPl) && !playing && (() => {
                      // the song before it in the real list (a search may be hiding some)
                      const s = srcIdx[idx];
                      const list = view === "queue" ? (queue ?? []) : (pl?.tracks ?? []);
                      const prev = s > 0 ? byId.get(list[s - 1]) : view === "queue" && ref ? byId.get(ref.id) : undefined;
                      const why = prev ? hardMix(prev, t) : null;
                      return why && <span className="jump" title={`Hard mix from “${prev!.title}”: ${why}`} />;
                    })()}
                    <span className="t-title" title={[t.title, t.artist, t.album, playedLine(t), t.added ? `Added ${new Date(t.added * 1000).toLocaleDateString([], { month: "short", day: "numeric", year: "numeric" })}` : ""].filter(Boolean).join("\n")}>
                      <Hl text={t.title} words={hlWords} />
                    </span>
                    {streamSrc(t) && <span className="src-badge" title={t.comment}>{streamSrc(t)}</span>}
                    {stemPart(t) && (
                      <span className="src-badge stem" title={t.comment}>
                        {stemPart(t) === "vocals" ? "Vocals" : "Instr"}
                      </span>
                    )}
                    {stemPart(t) && t.status !== "ok" && t.status !== "error" && <span className="stem-wait">separating…</span>}
                  </div>
                  <div className="td grow dim2 artist">
                    <Hl text={t.artist} words={hlWords} />
                  </div>
                  <div className="td genre dim2">{t.genre}</div>
                  <div className={`td num bpm-cell bpm-col ${bpmFit}`} title={t.status === "error" ? "Couldn't analyze — right-click to see why" : undefined}>{t.status === "ok" ? t.bpm?.toFixed(1) : t.status === "error" ? "err" : "…"}</div>
                  <div className={`td num key-cell key-col ${keyFit}`}>{t.camelot ?? ""}</div>
                  <div className="td en">
                    <EnergyBar v={t.energy} />
                  </div>
                  <div className="td num dur">{fmtTime(t.duration)}</div>
                  <div className="td rating">
                    <Stars t={t} />
                  </div>
                  <div className="td actions">
                    <ActBtn
                      className="rbtn deck-a"
                      title={"Add to Deck 1 — goes on the deck if it's empty, otherwise plays after the current song\n⇧-click: play it on Deck 1 right now"}
                      onRun={(e) => load(0, t, e.shiftKey)}
                    >
                      <span className="full">Deck </span>1
                    </ActBtn>
                    <ActBtn
                      className="rbtn deck-b"
                      title={"Add to Deck 2 — goes on the deck if it's empty, otherwise plays after the current song\n⇧-click: play it on Deck 2 right now"}
                      onRun={(e) => load(1, t, e.shiftKey)}
                    >
                      <span className="full">Deck </span>2
                    </ActBtn>
                    <button
                      className="rbtn"
                      title="Play only a part of this song (pick it on the waveform)"
                      onPointerDown={(e) => e.stopPropagation()}
                      onClick={(e) => {
                        e.stopPropagation();
                        if (t.status !== "ok") return toast("Still analyzing that song");
                        useStore.setState({ segTrack: t.id, segEdit: null });
                      }}
                    >
                      <Icon name="scissors" size={12} />
                      <span className="full">Part</span>
                    </button>
                    <button
                      className="rbtn icon"
                      title="More: AI set, AI queue, tempo fix, remove"
                      onPointerDown={(e) => e.stopPropagation()}
                      onClick={(e) => {
                        e.stopPropagation();
                        const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
                        setMenu({ t, idx: src, x: r.right, y: r.bottom });
                      }}
                    >
                      <Icon name="more" size={13} />
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      </div>
      {colMenu && (
        <Popover x={colMenu.x} y={colMenu.y} width={200} onClose={() => setColMenu(null)}>
          <div className="sm-title">
            <b>Columns</b>
          </div>
          {COLS.map(([c, label]) => {
            const on = !hiddenCols.includes(c);
            return (
              <button
                key={c}
                className={`col-opt ${on ? "on" : ""}`}
                onClick={() => useLayout.setState({ hidden: on ? [...hiddenCols, c] : hiddenCols.filter((x) => x !== c) })}
              >
                <Icon name={on ? "check" : "x"} />
                {label}
              </button>
            );
          })}
        </Popover>
      )}
      {infoFor && <SongInfo t={infoFor.t} x={infoFor.x} y={infoFor.y} onClose={() => setInfoFor(null)} />}
      {tapFor && <TapTempo t={tapFor.t} x={tapFor.x} y={tapFor.y} onClose={() => setTapFor(null)} />}
      {menu && (
        <Popover x={menu.x} y={menu.y} width={260} onClose={() => setMenu(null)}>
          <div className="sm-title">
            <b>{menu.t.title}</b>
          </div>
          {(() => {
            const t = menu.t;
            const run = (f: () => unknown) => () => {
              setMenu(null);
              f();
            };
            return (
              <>
                {t.status === "error" && (
                  <>
                    <div className="sm-problem">
                      <Icon name="alert" size={13} />
                      <span>{problem ?? "Couldn't analyze this song"}</span>
                    </div>
                    <button onClick={run(() => api.retryTrack(t.id).then(() => toast(`Analyzing ${t.title} again`)).catch((err) => toast(String(err))))}>
                      <Icon name="loop" />
                      Try again
                    </button>
                    <div className="sm-sep" />
                  </>
                )}
                <button
                  onClick={run(() =>
                    api.playNext(t.id, false).then((m) => toast(m, undefined, 6000)).catch((err) => toast(String(err))),
                  )}
                >
                  <Icon name="next" />
                  Play next in the AI set
                </button>
                <button
                  onClick={run(() =>
                    api.playNext(t.id, true).then((m) => toast(m, undefined, 6000)).catch((err) => toast(String(err))),
                  )}
                >
                  <Icon name="zap" />
                  Mix into the AI set now
                </button>
                {t.bpm ? (
                  <button
                    onClick={run(() => {
                      // close in tempo (±3%) and in a key that fits
                      const lo = Math.floor(t.bpm! * 0.97);
                      const hi = Math.ceil(t.bpm! * 1.03);
                      useStore.setState({ view: "collection", search: `${lo}-${hi}${t.camelot ? ` ~${t.camelot}` : ""}` });
                      setMatch({ bpm: false, key: false });
                    })}
                  >
                    <Icon name="search" />
                    Songs that mix with this
                  </button>
                ) : null}
                {t.artist.trim() ? (
                  <button
                    onClick={run(() => {
                      useStore.setState({ view: "collection", search: `artist:"${t.artist.trim().replace(/"/g, "")}"` });
                      setMatch({ bpm: false, key: false });
                    })}
                  >
                    <Icon name="search" />
                    More by {t.artist.trim().length > 26 ? `${t.artist.trim().slice(0, 25)}…` : t.artist.trim()}
                  </button>
                ) : null}
                {t.path.startsWith("/") && (
                  <button onClick={run(() => api.revealTrack(t.id).catch((err) => toast(String(err))))}>
                    <Icon name="folder" />
                    Show in Finder
                  </button>
                )}
                <div className="sm-sep" />
                {manualPl && (
                  <button
                    onClick={run(() => {
                      replaceList(
                        pl!.tracks.filter((_, k) => k !== menu.idx),
                        1,
                      );
                    })}
                  >
                    <Icon name="x" />
                    Remove from “{pl!.name}”
                  </button>
                )}
                {playlists
                  .filter((p) => !p.smart && p.id !== plId)
                  .slice(0, 8)
                  .map((p) => (
                    <button
                      key={p.id}
                      onClick={run(() =>
                        p.tracks.includes(t.id)
                          ? toast(`Already in “${p.name}”`)
                          : api.playlistUpdate(p.id, { tracks: [...p.tracks, t.id] }).then(() => toast(`Added to “${p.name}”`)),
                      )}
                    >
                      <Icon name="playlist" />
                      Add to “{p.name}”
                    </button>
                  ))}
                <button
                  onClick={run(async () => {
                    const id = await api.playlistCreate(`${t.artist || t.title} picks`, { tracks: [t.id] });
                    toast("New playlist made — rename it in the sidebar", { label: "Open", run: () => useStore.getState().setView(`pl:${id}`) });
                  })}
                >
                  <Icon name="plus" />
                  New playlist with this song
                </button>
                <div className="sm-sep" />
                {view === "queue" ? (
                  <button onClick={run(() => removeFromQueue(menu.idx))}>
                    <Icon name="x" />
                    Remove from the AI queue
                  </button>
                ) : (
                  <button onClick={run(() => api.queueAdd([t.id]).then(() => toast(`Added ${t.title} to the AI queue`)).catch((err) => toast(String(err))))}>
                    <Icon name="queueAdd" />
                    Add to the AI queue
                  </button>
                )}
                <div className="sm-sep" />
                {!streamSrc(t) && (
                  <button onClick={run(() => setInfoFor({ t, x: menu.x, y: menu.y }))}>
                    <Icon name="pencil" />
                    Edit info…
                  </button>
                )}
                <button onClick={run(() => setTapFor({ t, x: menu.x, y: menu.y }))}>
                  <Icon name="clock" />
                  Set the tempo…
                </button>
                {t.bpm != null && (
                  <>
                    <button onClick={run(() => api.setTrackBpm(t.id, t.bpm! < 110 ? t.bpm! * 2 : t.bpm! / 2))}>
                      <Icon name="gauge" />
                      Fix tempo (½× / 2×)<small>
                        {t.bpm.toFixed(1)} → {(t.bpm < 110 ? t.bpm * 2 : t.bpm / 2).toFixed(1)} BPM
                      </small>
                    </button>
                  </>
                )}
                {view === "collection" && (
                  <button
                    className="danger"
                    onClick={run(() => {
                      if (t.id === playA || t.id === playB) return toast("That song is loaded on a deck");
                      api.removeTracks([t.id]).then(() => toast(`Removed ${t.title}`));
                    })}
                  >
                    <Icon name="trash" />
                    Remove from library<small>The file stays on your disk</small>
                  </button>
                )}
              </>
            );
          })()}
        </Popover>
      )}
      {multi.length > 1 && (
        <div className="multi-bar">
          <b>{multi.length} selected</b>
          {view === "queue" || manualPl ? (
            <ActBtn
              className="mb-btn"
              onRun={async () => {
                await removeIds(new Set(multi));
                setMulti([]);
              }}
            >
              <Icon name="x" size={13} /> Remove
            </ActBtn>
          ) : (
            <ActBtn className="mb-btn" onRun={() => api.queueAdd(multi).then(() => toast(`Added ${multi.length} songs to the AI queue`))}>
              <Icon name="queueAdd" size={13} /> AI queue
            </ActBtn>
          )}
          <button className="mb-btn" onClick={(e) => setMultiMenu({ x: e.currentTarget.getBoundingClientRect().right, y: e.currentTarget.getBoundingClientRect().top - 8 })}>
            <Icon name="playlist" size={13} /> Playlist <Icon name="up" size={11} />
          </button>
          <button className="mb-x" title="Clear the selection" onClick={() => setMulti([])}>
            <Icon name="x" size={13} />
          </button>
        </div>
      )}
      {multiMenu && (
        <Popover x={multiMenu.x} y={multiMenu.y} width={240} onClose={() => setMultiMenu(null)}>
          {playlists
            .filter((p) => !p.smart)
            .map((p) => (
              <button
                key={p.id}
                onClick={() => {
                  setMultiMenu(null);
                  const add = multi.filter((id) => !p.tracks.includes(id));
                  api.playlistUpdate(p.id, { tracks: [...p.tracks, ...add] }).then(() => toast(add.length ? `Added ${add.length} to “${p.name}”` : `Already in “${p.name}”`));
                }}
              >
                <Icon name="playlist" />
                {p.name}
              </button>
            ))}
          <button
            onClick={async () => {
              setMultiMenu(null);
              const id = await api.playlistCreate("New playlist", { tracks: multi });
              toast(`New playlist with ${multi.length} songs`, { label: "Open", run: () => useStore.getState().setView(`pl:${id}`) });
            }}
          >
            <Icon name="plus" />
            New playlist
          </button>
        </Popover>
      )}
    </div>
  );
}

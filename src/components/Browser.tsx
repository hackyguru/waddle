import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { beginDrag, sendToDeck, useDrag, useDropOver } from "../lib/drag";
import { isAudius, stemPart } from "../lib/api";
import { ActBtn, Icon, Popover } from "./ui";
import { api, bpmClose, camelotCompatible, fmtTime, IMPORT_EXTENSIONS, importMusic, toast, Track, usePlaylists, useStore, View } from "../lib/api";
import { SmartEditor } from "./Playlists";

const ROW_H = 26;

type SortKey = "title" | "artist" | "genre" | "bpm" | "camelot" | "energy" | "duration" | "rating";

const plOf = (v: View) => (v.startsWith("pl:") ? Number(v.slice(3)) : null);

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
            const v = n === r ? 0 : n;
            useStore.setState((s) => {
              const tracks = s.tracks.map((x) => (x.id === t.id ? { ...x, rating: v } : x));
              return { tracks, byId: new Map(tracks.map((x) => [x.id, x])) };
            });
            api.setRating(t.id, v).catch((er) => toast(String(er)));
          }}
        >
          ★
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
      onContextMenu={(e) => {
        e.preventDefault();
        onMenu(e.clientX, e.clientY);
      }}
      title={smart ? "Intelligent playlist — its rules pick the tracks (right-click to edit)" : "Drag songs here · right-click to rename or delete"}
    >
      <span className="pl-name">
        <span className="pl-ic">{smart ? "✦" : "♫"}</span>
        {name}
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
  const items: [View, string, number | undefined][] = [
    ["collection", "Collection", total],
    ["queue", "AI Queue", ui?.queue.length],
    ["history", "Played", ui?.history.length],
    ["audius", "Audius", undefined],
  ];
  const importFiles = async () => {
    const picked = await open({
      multiple: true,
      title: "Import music",
      filters: [{ name: "Music & video", extensions: IMPORT_EXTENSIONS }],
    });
    if (picked) importMusic(Array.isArray(picked) ? picked : [picked]);
  };
  const addFolder = async () => {
    const dir = await open({ directory: true, multiple: false, title: "Add a music folder" });
    if (typeof dir === "string") importMusic([dir]);
  };
  return (
    <div className="sidebar">
      {items.map(([v, label, n]) => (
        <div key={v} data-ai={`view:${v}`} className={`side-item ${view === v ? "on" : ""}`} onClick={() => setView(v)}>
          <span>{label}</span>
          {n != null && <span className="count">{n}</span>}
        </div>
      ))}
      <div className="side-head">
        <span>PLAYLISTS</span>
        <button title="New playlist" onClick={newPlaylist}>
          ＋
        </button>
        <button title="New intelligent playlist — rules pick the tracks (BPM, key, genre, energy, rating…)" onClick={(e) => setSmartEdit({ id: null, x: e.clientX, y: e.clientY })}>
          ✦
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
        {!playlists.length && <div className="pl-empty">Make one with ＋, then drag songs onto it</div>}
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
                  ✎ Rename
                </button>
                {p.smart && (
                  <button
                    onClick={() => {
                      setPlMenu(null);
                      setSmartEdit({ id: p.id, x: plMenu.x, y: plMenu.y });
                    }}
                  >
                    ✦ Edit rules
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
                  🗑 Delete playlist
                </button>
              </>
            );
          })()}
        </Popover>
      )}
      {smartEdit && <SmartEditor id={smartEdit.id} x={smartEdit.x} y={smartEdit.y} onClose={() => setSmartEdit(null)} />}
      <div className="side-sep" />
      <button className="btn add-folder" onClick={importFiles}>
        + Import files
      </button>
      <button className="btn add-folder" onClick={addFolder}>
        + Add folder
      </button>
      <div className="import-hint">MP3, M4A, MP4, FLAC, WAV, AIFF — or drop files anywhere</div>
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
  const playA = useStore((s) => s.ui?.engine.decks[0].track_id ?? null);
  const playB = useStore((s) => s.ui?.engine.decks[1].track_id ?? null);
  const [sort, setSort] = useState<{ key: SortKey; dir: 1 | -1 } | null>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [height, setHeight] = useState(400);
  const [selected, setSelected] = useState<number | null>(null);
  const [match, setMatch] = useState<{ bpm: boolean; key: boolean }>({ bpm: false, key: false });
  const bodyRef = useRef<HTMLDivElement>(null);
  const playlists = usePlaylists((s) => s.list);
  const plId = plOf(view);
  const pl = plId != null ? playlists.find((p) => p.id === plId) : undefined;
  const manualPl = !!pl && !pl.smart;
  const dragOver = useDrag((s) => (s.p ? s.over : null));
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

  const rows: Track[] = useMemo(() => {
    let list: Track[];
    if (view === "queue") list = (queue ?? []).map((id) => byId.get(id)).filter(Boolean) as Track[];
    else if (view === "history") list = (history ?? []).map((id) => byId.get(id)).filter(Boolean) as Track[];
    else if (pl) list = pl.tracks.map((id) => byId.get(id)).filter(Boolean) as Track[];
    else list = tracks;
    // one row per song: vocals-only / instrumental is a switch on the deck, not another track
    // (the AI's DnB-flip stems still play from its queues, they just don't clutter the crate)
    if (view === "collection") list = list.filter((t) => !stemPart(t));
    const words = search.toLowerCase().split(/\s+/).filter(Boolean);
    if (words.length) {
      list = list.filter((t) => {
        const hay = `${t.title} ${t.artist} ${t.album} ${t.genre} ${t.camelot ?? ""} ${t.path}`.toLowerCase();
        return words.every((w) => hay.includes(w));
      });
    }
    if (match.bpm && ref) list = list.filter((t) => t.id !== ref.id && bpmClose(t.bpm, ref.bpm));
    if (match.key && refKey) list = list.filter((t) => t.id !== ref?.id && camelotCompatible(refKey, t.camelot));
    if (sort && (view === "collection" || (pl && !manualPl) || match.bpm || match.key)) {
      const k = sort.key;
      list = [...list].sort((a, b) => {
        const va = k === "camelot" ? camelotSort(a.camelot) : (a[k] ?? "");
        const vb = k === "camelot" ? camelotSort(b.camelot) : (b[k] ?? "");
        return (va < vb ? -1 : va > vb ? 1 : 0) * sort.dir;
      });
    }
    return list;
  }, [tracks, byId, view, search, sort, queue, history, pl, manualPl, match, ref, refKey]);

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
        const cur = list.findIndex((t) => t.id === selRef.current);
        const next = Math.max(0, Math.min(list.length - 1, (cur < 0 ? -1 : cur) + e.payload));
        setSelected(list[next].id);
        const el = bodyRef.current;
        if (el) {
          const top = next * ROW_H;
          if (top < el.scrollTop) el.scrollTop = top;
          else if (top + ROW_H > el.scrollTop + el.clientHeight) el.scrollTop = top + ROW_H - el.clientHeight;
        }
      }),
      listen<number>("midi://load", (e) => {
        const t = rowsRef.current.find((x) => x.id === selRef.current);
        if (t) load(e.payload, t);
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

  const start = Math.max(0, Math.floor(scrollTop / ROW_H) - 5);
  const end = Math.min(rows.length, Math.ceil((scrollTop + height) / ROW_H) + 5);

  const header = (key: SortKey, label: string, cls = "") => (
    <div
      className={`th ${cls} ${sort?.key === key ? "sorted" : ""}`}
      onClick={() => setSort((s) => (s?.key === key ? { key, dir: s.dir === 1 ? -1 : 1 } : { key, dir: 1 }))}
    >
      {label}
      {sort?.key === key && (sort.dir === 1 ? " ▲" : " ▼")}
    </div>
  );

  // 1 / 2 buttons, double-click and the controller's LOAD: onto that deck (its queue if it's busy)
  const load = async (deck: number, t: Track, now = false) => {
    if (t.status !== "ok") {
      toast("Still analyzing that song");
      throw new Error("not ready");
    }
    await sendToDeck(deck, t.id, null, now);
  };
  const [menu, setMenu] = useState<{ t: Track; idx: number; x: number; y: number } | null>(null);

  const removeFromQueue = (idx: number) => {
    const q = [...(queue ?? [])];
    q.splice(idx, 1);
    api.queueSet(q);
  };

  return (
    <div className="browser">
      <div className="browser-bar">
        <input
          data-ai="search"
          className="search"
          placeholder="Search title, artist, genre, key, folder…"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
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
        <div className="browser-count">
          {pl && <b className="pl-title">{pl.smart ? "✦ " : ""}{pl.name} · </b>}
          {rows.length} tracks
        </div>
      </div>
      <div className="table">
        <div className="tr thead">
          <div className="th idx">#</div>
          {header("title", "Title", "grow")}
          {header("artist", "Artist", "grow")}
          {header("genre", "Genre", "genre")}
          {header("bpm", "BPM", "num")}
          {header("camelot", "Key", "num")}
          {header("energy", "Energy", "en")}
          {header("duration", "Time", "num")}
          {header("rating", "Rating", "rating")}
          <div className="th actions" />
        </div>
        <div
          className="tbody"
          ref={(el) => {
            bodyRef.current = el;
            if (el && el.clientHeight !== height) setHeight(el.clientHeight);
          }}
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        >
          {rows.length === 0 && (
            <div className="empty">
              {view === "collection" && tracks.length === 0 ? (
                <>
                  <div className="empty-title">Your crate is empty</div>
                  <div>Drop MP3 / MP4 files or folders here, or use Import on the left. Waddle analyzes BPM, key, beat grid, energy and phrases locally.</div>
                </>
              ) : view === "queue" ? (
                <div>Nothing queued. Describe a set in the AI DJ panel →</div>
              ) : pl && !pl.smart && !pl.tracks.length ? (
                <div>Drag songs from the collection onto “{pl.name}” in the sidebar.</div>
              ) : pl?.smart ? (
                <div>No songs match these rules yet — right-click the playlist to edit them.</div>
              ) : (
                <div>No tracks</div>
              )}
            </div>
          )}
          <div style={{ height: rows.length * ROW_H, position: "relative" }}>
            {rows.slice(start, end).map((t, i) => {
              const idx = start + i;
              const playing = t.id === playA || t.id === playB;
              return (
                <div
                  key={`${t.id}-${idx}`}
                  className={`tr ${selected === t.id ? "sel" : ""} ${playing ? "playing" : ""} ${t.status !== "ok" ? "pending" : ""} ${manualPl && dragOver === `pl:${plId}:${idx}` ? "drop-target" : ""}`}
                  style={{ position: "absolute", top: idx * ROW_H, left: 0, right: 0, height: ROW_H }}
                  onClick={() => setSelected(t.id)}
                  onDoubleClick={() => load(useStore.getState().ui?.engine.decks[0].playing ? 1 : 0, t)}
                  data-track-row={t.id}
                  data-drop={manualPl ? `pl:${plId}:${idx}` : undefined}
                  onPointerDown={(e) => t.status === "ok" && beginDrag(e, { kind: "track", id: t.id, label: t.title, from: manualPl ? { pl: plId!, idx } : undefined })}
                >
                  <div className="td idx">{playing ? "▶" : idx + 1}</div>
                  <div className="td grow title-cell">
                    <span className="t-title">{t.title}</span>
                    {isAudius(t) && <span className="src-badge" title={t.comment}>AUDIUS</span>}
                    {stemPart(t) && (
                      <span className="src-badge stem" title={t.comment}>
                        {stemPart(t) === "vocals" ? "VOCALS" : "INSTR"}
                      </span>
                    )}
                    {stemPart(t) && t.status !== "ok" && t.status !== "error" && <span className="stem-wait">separating…</span>}
                  </div>
                  <div className="td grow dim2">{t.artist}</div>
                  <div className="td genre dim2">{t.genre}</div>
                  <div className="td num">{t.status === "ok" ? t.bpm?.toFixed(1) : t.status === "error" ? "err" : "…"}</div>
                  <div className="td num key-cell">{t.camelot ?? ""}</div>
                  <div className="td en">
                    <EnergyBar v={t.energy} />
                  </div>
                  <div className="td num">{fmtTime(t.duration)}</div>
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
                        setMenu({ t, idx, x: r.right, y: r.bottom });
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
                <button
                  onClick={run(() =>
                    api.playNext(t.id, false).then((m) => toast(`⏭ ${m}`, undefined, 6000)).catch((err) => toast(String(err))),
                  )}
                >
                  ⏭ Play next in the AI set<small>Mixes in at the current song's outro</small>
                </button>
                <button
                  onClick={run(() =>
                    api.playNext(t.id, true).then((m) => toast(`⚡ ${m}`, undefined, 6000)).catch((err) => toast(String(err))),
                  )}
                >
                  ⚡ Mix into the AI set now<small>At the next 8-bar phrase</small>
                </button>
                <div className="sm-sep" />
                {manualPl && (
                  <button
                    onClick={run(() => {
                      const list = pl!.tracks.filter((_, k) => k !== menu.idx);
                      api.playlistUpdate(pl!.id, { tracks: list });
                    })}
                  >
                    ✕ Remove from “{pl!.name}”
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
                      ♫ Add to “{p.name}”
                    </button>
                  ))}
                <button
                  onClick={run(async () => {
                    const id = await api.playlistCreate(`${t.artist || t.title} picks`, { tracks: [t.id] });
                    toast("New playlist made — rename it in the sidebar", { label: "Open", run: () => useStore.getState().setView(`pl:${id}`) });
                  })}
                >
                  ＋ New playlist with this song
                </button>
                <div className="sm-sep" />
                {view === "queue" ? (
                  <button onClick={run(() => removeFromQueue(menu.idx))}>✕ Remove from the AI queue</button>
                ) : (
                  <button onClick={run(() => api.queueAdd([t.id]).then(() => toast(`Added ${t.title} to the AI queue`)).catch((err) => toast(String(err))))}>
                    ＋ Add to the AI queue
                  </button>
                )}
                {t.bpm != null && (
                  <>
                    <div className="sm-sep" />
                    <button onClick={run(() => api.setTrackBpm(t.id, t.bpm! < 110 ? t.bpm! * 2 : t.bpm! / 2))}>
                      ½× / 2× Fix tempo<small>
                        {t.bpm.toFixed(1)} → {(t.bpm < 110 ? t.bpm * 2 : t.bpm / 2).toFixed(1)} BPM, if it was detected at half or double speed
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
                    🗑 Remove from library<small>The file stays on your disk</small>
                  </button>
                )}
              </>
            );
          })()}
        </Popover>
      )}
    </div>
  );
}

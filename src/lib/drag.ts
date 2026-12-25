// In-app drag and drop, done with pointer events instead of HTML5 drag-and-drop:
// the webview's native file-drop handler (used to import files from Finder) swallows
// HTML5 drags, so dragging a track inside the app would show "Drop to import".
//
// Drop targets are elements with a data-drop attribute:
//   "deck:<d>"            the deck itself → play it on that deck NOW
//   "queue:<d>"           a deck's queue panel → append
//   "queue:<d>:<index>"   a row in the queue → insert before it
//   "pl:<id>"             a playlist in the sidebar → append
//   "pl:<id>:<index>"     a row of the playlist being shown → insert / move before it
//   "aiq:<index>"         a row of the AI Queue → insert / move before it
import { create } from "zustand";
import { api, AudiusTrack, toast, usePlaylists, useStore } from "./api";
import { ensureAudius } from "./audius";

export type DragPayload =
  | { kind: "track"; id: number; label: string; from?: { pl: number; idx: number }; fromQ?: number }
  | { kind: "qitem"; deck: number; uid: number; label: string }
  | { kind: "audius"; track: AudiusTrack; label: string }
  | { kind: "plitem"; id: number; label: string };
/** Something that carries a song. */
type SongPayload = Exclude<DragPayload, { kind: "plitem" }>;

export const useDrag = create<{ p: DragPayload | null; x: number; y: number; over: string | null }>(() => ({
  p: null,
  x: 0,
  y: 0,
  over: null,
}));

function targetAt(x: number, y: number): string | null {
  const el = document.elementFromPoint(x, y)?.closest("[data-drop]") as HTMLElement | null;
  return el?.dataset.drop ?? null;
}

/** Call from onPointerDown. Becomes a drag after the pointer moves a few pixels, so clicks still work. */
export function beginDrag(e: React.PointerEvent, payload: DragPayload) {
  if (e.button !== 0) return;
  if ((e.target as HTMLElement).closest("button, input, select")) return;
  const sx = e.clientX;
  const sy = e.clientY;
  let started = false;
  const move = (ev: PointerEvent) => {
    if (!started) {
      if (Math.hypot(ev.clientX - sx, ev.clientY - sy) < 6) return;
      started = true;
      document.body.classList.add("dragging");
    }
    useDrag.setState({ p: payload, x: ev.clientX, y: ev.clientY, over: targetAt(ev.clientX, ev.clientY) });
  };
  const end = (ev: PointerEvent | null) => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("keydown", key);
    document.body.classList.remove("dragging");
    useDrag.setState({ p: null, over: null });
    if (started && ev) {
      const t = targetAt(ev.clientX, ev.clientY);
      if (t) drop(t, payload);
    }
    if (started) {
      // a drag that ends where it began must not also count as a click
      const eat = (c: MouseEvent) => (c.stopPropagation(), c.preventDefault());
      window.addEventListener("click", eat, { capture: true, once: true });
      setTimeout(() => window.removeEventListener("click", eat, { capture: true }), 0);
    }
  };
  const up = (ev: PointerEvent) => end(ev);
  const key = (ev: KeyboardEvent) => ev.key === "Escape" && end(null);
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  window.addEventListener("keydown", key);
}

/** Add a track to a deck: during an AI set the idle deck means "play next", otherwise its queue
 *  (`now`: put it on the deck right away — blends in on the beat if the deck is playing). */
export async function sendToDeck(deck: number, trackId: number, at: number | null = null, now = false): Promise<boolean> {
  const ui = useStore.getState().ui;
  try {
    if (now && !ui?.autopilot) {
      const msg = await api.deckQueueAdd(deck, trackId, { now: true });
      toast(msg, undefined, 5000);
      return true;
    }
    if (ui?.autopilot) {
      const msg = await api.loadDeck(deck, trackId);
      toast(msg || `Loaded on deck ${deck + 1}`, undefined, 6000);
      return true;
    }
    await api.deckQueueAdd(deck, trackId, { at });
    const d = ui?.engine.decks[deck];
    const other = ui?.engine.decks[1 - deck];
    const name = useStore.getState().byId.get(trackId)?.title ?? "Track";
    if (!d?.track_id) toast(`${name} is on deck ${deck + 1} — press Play${other?.playing ? " and it comes in on the next bar, in sync" : ""}`, undefined, 5000);
    else toast(`${name} queued on deck ${deck + 1} — it blends in when the current track ends`, undefined, 5000);
    return true;
  } catch (e) {
    toast(String(e));
    return false;
  }
}

async function dropOnPlaylist(id: number, at: number | null, p: SongPayload) {
  const pl = usePlaylists.getState().list.find((x) => x.id === id);
  if (!pl) return;
  if (pl.smart) return toast(`“${pl.name}” is intelligent — it picks its own tracks`);
  let trackId: number;
  if (p.kind === "track") trackId = p.id;
  else if (p.kind === "audius") {
    try {
      trackId = await ensureAudius(p.track);
    } catch (e) {
      return toast(String(e));
    }
  } else {
    const it = useStore.getState().ui?.deck_queues[p.deck].find((x) => x.uid === p.uid);
    if (!it) return;
    trackId = it.track_id;
  }
  const list = [...pl.tracks];
  if (p.kind === "track" && p.from?.pl === id) {
    // reorder inside the playlist
    const [moved] = list.splice(p.from.idx, 1);
    let to = at ?? list.length;
    if (at != null && p.from.idx < at) to -= 1;
    list.splice(to, 0, moved);
  } else {
    if (at == null && list.includes(trackId)) return toast(`Already in “${pl.name}”`);
    list.splice(at ?? list.length, 0, trackId);
  }
  usePlaylists.setState((s) => ({ list: s.list.map((x) => (x.id === id ? { ...x, tracks: list } : x)) }));
  try {
    await api.playlistUpdate(id, { tracks: list });
    if (!(p.kind === "track" && p.from?.pl === id)) toast(`Added to “${pl.name}”`);
  } catch (e) {
    toast(String(e));
  }
}

/** A song dropped on a row of the AI Queue: moves there (or joins the queue there). */
async function dropInQueue(at: number, p: SongPayload) {
  const st = useStore.getState();
  let list = [...(st.ui?.queue ?? [])];
  try {
    if (p.kind === "track" && p.fromQ != null) {
      if (list[p.fromQ] !== p.id) return; // the queue changed under the drag
      list.splice(p.fromQ, 1);
      list.splice(p.fromQ < at ? at - 1 : at, 0, p.id);
    } else {
      const id =
        p.kind === "track" ? p.id : p.kind === "audius" ? await ensureAudius(p.track) : st.ui?.deck_queues[p.deck].find((x) => x.uid === p.uid)?.track_id;
      if (id == null) return;
      // an Audius song can take a while to fetch: use the queue as it is now
      list = [...(useStore.getState().ui?.queue ?? [])];
      at = Math.min(at, list.length);
      const was = list.indexOf(id);
      if (was >= 0) list.splice(was, 1);
      list.splice(was >= 0 && was < at ? at - 1 : at, 0, id);
      if (p.kind === "qitem") await api.deckQueueRemove(p.deck, p.uid);
    }
    await api.queueSet(list);
  } catch (e) {
    toast(String(e));
  }
}

/** A playlist's songs to the end of the AI queue (each once, skipping those already queued). */
export function queuePlaylist(plId: number) {
  const pl = usePlaylists.getState().list.find((x) => x.id === plId);
  if (!pl?.tracks.length) return;
  const inQ = new Set(useStore.getState().ui?.queue ?? []);
  const add = [...new Set(pl.tracks)].filter((id) => !inQ.has(id));
  if (!add.length) return toast(`“${pl.name}” is already in the AI queue`);
  return api
    .queueAdd(add)
    .then(() => toast(`Added ${add.length === 1 ? "1 song" : `${add.length} songs`} from “${pl.name}” to the AI queue`))
    .catch((e) => toast(String(e)));
}

async function drop(target: string, p: DragPayload) {
  const [kind, d, i] = target.split(":");
  if (p.kind === "plitem") {
    // a playlist dropped on another in the sidebar: it moves there
    // a playlist dropped on AI Queue in the sidebar: its songs join the queue
    if (kind === "aiq" && d == null) return queuePlaylist(p.id);
    if (kind !== "pl" || i != null || Number(d) === p.id) return;
    const ids = usePlaylists.getState().list.map((x) => x.id).filter((x) => x !== p.id);
    const to = ids.indexOf(Number(d));
    if (to < 0) return;
    const was = usePlaylists.getState().list.findIndex((x) => x.id === p.id);
    // dragged down: lands after the target; up: before it
    ids.splice(was <= to ? to + 1 : to, 0, p.id);
    usePlaylists.setState((s) => ({ list: ids.map((id) => s.list.find((x) => x.id === id)!).filter(Boolean) }));
    return api.playlistsOrder(ids).catch((e) => toast(String(e)));
  }
  if (kind === "pl") return dropOnPlaylist(Number(d), i != null ? Number(i) : null, p);
  if (kind === "aiq" && d != null) return dropInQueue(Number(d), p);
  if (kind === "ai" || kind === "aiq") {
    // onto the AI DJ: plays next in the set (or joins the queue when no set is playing);
    // onto AI Queue in the sidebar: to the end of the queue. A song from a deck's Up next moves.
    try {
      const st = useStore.getState();
      const id =
        p.kind === "track" ? p.id : p.kind === "audius" ? await ensureAudius(p.track) : st.ui?.deck_queues[p.deck].find((x) => x.uid === p.uid)?.track_id;
      if (id == null) return;
      const name = st.byId.get(id)?.title ?? "Song";
      const live = !!st.ui?.engine.decks.some((x) => x.playing);
      if (kind === "ai" && live) toast(await api.playNext(id, false), undefined, 6000);
      else {
        const q = await api.queueAdd([id]);
        if (!q.includes(id)) return toast(`${name} is already playing`);
        toast(`${name} added to the AI queue`);
      }
      if (p.kind === "qitem") await api.deckQueueRemove(p.deck, p.uid);
    } catch (e) {
      toast(String(e));
    }
    return;
  }
  const deck = Number(d);
  const at = i != null ? Number(i) : null;
  if (kind !== "deck" && kind !== "queue") return;
  const now = kind === "deck";
  if (p.kind === "track") return sendToDeck(deck, p.id, at, now);
  if (p.kind === "audius") {
    toast(`Streaming ${p.track.title} from ${p.track.id.startsWith("ia:") ? "the Internet Archive" : p.track.id.startsWith("jam:") ? "Jamendo" : "Audius"}…`, undefined, 8000);
    try {
      return sendToDeck(deck, await ensureAudius(p.track), at, now);
    } catch (e) {
      return toast(String(e));
    }
  }
  // a queued item dropped on a deck: play it now
  if (now) {
    try {
      if (p.deck === deck) {
        await api.deckQueueMove(deck, p.uid, 0);
        toast(await api.deckSkip(deck), undefined, 5000);
      } else {
        const item = useStore.getState().ui?.deck_queues[p.deck].find((x) => x.uid === p.uid);
        if (!item) return;
        await api.deckQueueRemove(p.deck, p.uid);
        toast(await api.deckQueueAdd(deck, item.track_id, { startBar: item.start_bar, endBar: item.end_bar, label: item.label, fadeBars: item.fade_bars, now: true }), undefined, 5000);
      }
    } catch (e) {
      toast(String(e));
    }
    return;
  }
  // moving a queued item
  if (p.deck === deck) {
    const q = useStore.getState().ui?.deck_queues[deck] ?? [];
    // the engine takes the item out before inserting, so dropping it further down lands one earlier
    const from = q.findIndex((x) => x.uid === p.uid);
    let to = at ?? q.length;
    if (at != null && from >= 0 && from < at) to -= 1;
    await api.deckQueueMove(deck, p.uid, to).catch((e) => toast(String(e)));
    return;
  }
  const item = useStore.getState().ui?.deck_queues[p.deck].find((x) => x.uid === p.uid);
  if (!item) return;
  await api.deckQueueRemove(p.deck, p.uid);
  await api.deckQueueAdd(deck, item.track_id, { startBar: item.start_bar, endBar: item.end_bar, label: item.label, fadeBars: item.fade_bars, at });
}

/** Is a drag hovering this drop key (or, with prefix, any key starting with it)? */
export function useDropOver(key: string, prefix = false) {
  // a dragged playlist only lights up other playlists
  return useDrag(
    (s) =>
      s.p != null &&
      (s.p.kind !== "plitem" || key === "aiq" || (key.startsWith("pl:") && s.over !== `pl:${s.p.id}`)) &&
      s.over != null &&
      (prefix ? s.over.startsWith(key) : s.over === key),
  );
}

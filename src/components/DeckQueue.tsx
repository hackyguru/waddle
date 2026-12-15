import { api, bpmClose, camelotCompatible, DeckQueueItem, fmtTime, songIdOf, toast, useArtwork, useStore } from "../lib/api";
import { useLayout } from "../lib/layout";
import { beginDrag, useDrag, useDropOver } from "../lib/drag";
import { ActBtn, Icon } from "./ui";

/** Jump to a queued item: blends in on the beat if the deck is playing, else it's cued. */
async function playNow(deck: number, uid: number, index: number) {
  try {
    if (index > 0) await api.deckQueueMove(deck, uid, 0);
    toast(await api.deckSkip(deck), undefined, 5000);
  } catch (e) {
    toast(String(e));
    throw e;
  }
}

function segText(it: { start_bar: number | null; end_bar: number | null; label: string | null } | null | undefined) {
  if (!it || it.start_bar == null || it.end_bar == null) return "whole track";
  const bars = `bars ${it.start_bar + 1}–${it.end_bar}`;
  return it.label ? `${it.label} · ${bars}` : bars;
}

function Row({ deck, it, i, prevId }: { deck: number; it: DeckQueueItem; i: number; prevId: number | null }) {
  const t = useStore((s) => s.byId.get(it.track_id));
  const over = useDropOver(`queue:${deck}:${i}`);
  const art = useArtwork(it.track_id);
  // does it mix with the song it follows? (the one before it in the queue, else the one on the deck)
  const cur = useStore((s) => {
    const id = prevId ?? s.ui?.engine.decks[deck].track_id;
    return id != null ? s.byId.get(id) : undefined;
  });
  const bpmFit = t?.bpm && cur?.bpm ? (bpmClose(t.bpm, cur.bpm) ? "fit" : "nofit") : "";
  const keyFit = t?.camelot && cur?.camelot ? (camelotCompatible(cur.camelot, t.camelot) ? "fit" : "nofit") : "";
  return (
    <div
      className={`dq-row ${over ? "drop-before" : ""}`}
      data-drop={`queue:${deck}:${i}`}
      onPointerDown={(e) => beginDrag(e, { kind: "qitem", deck, uid: it.uid, label: t?.title ?? "Track" })}
      title={`${t?.artist ? t.artist + " – " : ""}${t?.title ?? ""}\n${segText(it)} · ${it.fade_bars}-bar blend · drag to reorder`}
    >
      {art ? <img className="dq-art" src={art} alt="" draggable={false} /> : <span className="dq-n">{i + 1}</span>}
      <span
        className="dq-title reveal"
        onClick={() => {
          if (!t) return;
          useLayout.setState({ lib: true });
          useStore.setState({ view: "collection", search: "", reveal: songIdOf(t) });
        }}
      >
        {t?.title ?? `#${it.track_id}`}
      </span>
      {t?.bpm ? (
        <span className="dq-mix">
          <span className={bpmFit}>{t.bpm.toFixed(0)}</span>
          {t.camelot && <span className={keyFit}>{t.camelot}</span>}
        </span>
      ) : null}
      <span className={`dq-seg ${it.start_bar != null ? "on" : ""}`}>{segText(it)}</span>
      <ActBtn className="qbtn play" title="Play this now — it blends in on the beat" onRun={() => playNow(deck, it.uid, i)}>
        <Icon name="play" size={11} />
      </ActBtn>
      <button
        className="qbtn"
        title="Play only a part of this song"
        onPointerDown={(e) => e.stopPropagation()}
        onClick={() => useStore.setState({ segTrack: it.track_id, segEdit: { deck, item: it } })}
      >
        <Icon name="scissors" size={11} />
      </button>
      <button className="qbtn" title="Remove from this queue" onPointerDown={(e) => e.stopPropagation()} onClick={() => api.deckQueueRemove(deck, it.uid)}>
        <Icon name="x" size={11} />
      </button>
    </div>
  );
}

/** A deck's own queue: what's on the deck, what comes next, and what will happen — in words. */
export function DeckQueue({ deck }: { deck: number }) {
  const ui = useStore((s) => s.ui);
  const overPanel = useDropOver(`queue:${deck}`, true);
  const dragging = useDrag((s) => s.p != null && s.p.kind !== "plitem");
  if (!ui) return null;
  const d = ui.engine.decks[deck];
  const o = ui.engine.decks[1 - deck];
  const items = ui.deck_queues[deck];

  let status: string;
  if (d.track_id == null) {
    status = "";
  } else if (d.starting) {
    const bars = d.start_beat != null ? Math.round((d.start_beat - o.beat) / 4) : 1;
    status = bars > 1 ? `In ${bars} bars` : "Next bar…";
  } else if (d.playing) {
    if (d.repeat) status = "Looping";
    else if (items.length && d.region) {
      const fadeSec = (items[0].fade_bars * 4 * 60) / (d.bpm || 120);
      const left = (d.region[1] - d.pos) / (d.rate || 1) - fadeSec;
      status = left > 0 ? `Next in ${fmtTime(left)}` : "Blending…";
    } else status = "";
    if (d.xfading) status = "Blending…";
  } else if (d.ended) {
    status = items.length ? "Starting next…" : "Finished";
  } else {
    status = "";
  }

  return (
    <div className={`deck-queue ${overPanel ? "over" : ""} ${items.length === 0 ? "is-empty" : ""}`} data-drop={`queue:${deck}`}>
      <div className="dq-head">
        <span className="dq-label">Up next</span>
        {items.length > 0 && <span className="count">{items.length}</span>}
        <span className="dq-spacer" />
        {items.length > 0 && (
          <button className="dq-clear" data-ai={`dq-clear:${deck}`} onClick={() => api.deckQueueClear(deck)} title="Empty this deck's queue">
            Clear
          </button>
        )}
        <ActBtn
          className="dq-next"
          dataAi={`skip:${deck}`}
          disabled={items.length === 0}
          onRun={() => playNow(deck, items[0].uid, 0)}
          title={items.length === 0 ? "Next — nothing queued yet" : d.playing ? "Next — blend into the next song now, on the beat" : "Next — put the next song on the deck"}
        >
          <Icon name="next" size={11} />
          <span>Next</span>
        </ActBtn>
      </div>
      {dragging ? (
        <div className="dq-hint drop">Drop to queue</div>
      ) : (
        status && <div className="dq-hint">{status}</div>
      )}
      {items.length > 0 && (
        <div className="dq-list">
          {items.map((it, i) => (
            <Row key={it.uid} deck={deck} it={it} i={i} prevId={i > 0 ? items[i - 1].track_id : null} />
          ))}
        </div>
      )}
    </div>
  );
}

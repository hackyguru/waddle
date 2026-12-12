import { api, DeckQueueItem, fmtTime, toast, useStore } from "../lib/api";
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

function Row({ deck, it, i }: { deck: number; it: DeckQueueItem; i: number }) {
  const t = useStore((s) => s.byId.get(it.track_id));
  const over = useDropOver(`queue:${deck}:${i}`);
  return (
    <div
      className={`dq-row ${over ? "drop-before" : ""}`}
      data-drop={`queue:${deck}:${i}`}
      onPointerDown={(e) => beginDrag(e, { kind: "qitem", deck, uid: it.uid, label: t?.title ?? "Track" })}
      title={`${t?.artist ? t.artist + " – " : ""}${t?.title ?? ""}\n${segText(it)} · ${it.fade_bars}-bar blend · drag to reorder`}
    >
      <span className="dq-n">{i + 1}</span>
      <span className="dq-title">{t?.title ?? `#${it.track_id}`}</span>
      <span className={`dq-seg ${it.start_bar != null ? "on" : ""}`}>{segText(it)}</span>
      <ActBtn className="qbtn play" title="Play this now — it blends in on the beat" onRun={() => playNow(deck, it.uid, i)}>
        <Icon name="play" size={11} />
      </ActBtn>
      <button
        className="qbtn"
        title="Play only a part of this song (✂)"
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
  const dragging = useDrag((s) => s.p != null);
  if (!ui) return null;
  const d = ui.engine.decks[deck];
  const o = ui.engine.decks[1 - deck];
  const items = ui.deck_queues[deck];
  const other = `deck ${2 - deck}`;

  let status: string;
  if (d.track_id == null) {
    status = "Drag songs here. The first one goes on the deck; press ▶ and it comes in on the beat.";
  } else if (d.starting) {
    const bars = d.start_beat != null ? Math.round((d.start_beat - o.beat) / 4) : 1;
    status = bars > 1 ? `Comes in on ${other}'s bar ${Math.round(d.start_beat! / 4) + 1} — in ${bars} bars, beat-matched.` : `Coming in on ${other}'s next bar…`;
  } else if (d.playing) {
    if (d.repeat) status = items.length ? "Looping — turn Loop off and the next song blends in at the end." : "Looping this song.";
    else if (items.length && d.region) {
      const fadeSec = (items[0].fade_bars * 4 * 60) / (d.bpm || 120);
      const left = (d.region[1] - d.pos) / (d.rate || 1) - fadeSec;
      status = left > 0 ? `Next song blends in ${fmtTime(left)}.` : "Blending into the next song…";
    } else if (d.segment) status = "Fades out at the end of this part.";
    else status = "Plays to the end.";
    if (d.xfading) status = "Blending…";
  } else if (d.ended) {
    status = items.length ? "Starting the next song…" : "Finished.";
  } else {
    status = o.playing ? `Press ▶ and it comes in on ${other}'s next bar, beat-matched.` : "Press ▶ to start.";
  }

  return (
    <div className={`deck-queue ${overPanel ? "over" : ""} ${items.length === 0 ? "is-empty" : ""}`} data-drop={`queue:${deck}`}>
      <div className="dq-head">
        <span className="dq-label">UP NEXT</span>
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
        <div className="dq-hint drop">⬇ Drop here to play it after the current song</div>
      ) : (
        <div className="dq-hint">{items.length === 0 && d.track_id != null ? `${status} Drag songs here to play them next.` : status}</div>
      )}
      {items.length > 0 && (
        <div className="dq-list">
          {items.map((it, i) => (
            <Row key={it.uid} deck={deck} it={it} i={i} />
          ))}
        </div>
      )}
    </div>
  );
}

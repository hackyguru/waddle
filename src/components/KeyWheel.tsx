import { useMemo } from "react";
import { camelotCompatible, stemPart, useStore } from "../lib/api";
import { useLayout } from "../lib/layout";
import { Popover } from "./ui";

const SIZE = 232;
const C = SIZE / 2;

/** A ring segment from radius r0 to r1, centred on angle a (degrees, 0 = top), 30° wide. */
function seg(a: number, r0: number, r1: number) {
  const p = (deg: number, r: number) => {
    const rad = ((deg - 90) * Math.PI) / 180;
    return `${(C + r * Math.cos(rad)).toFixed(2)} ${(C + r * Math.sin(rad)).toFixed(2)}`;
  };
  const a0 = a - 14.2;
  const a1 = a + 14.2;
  return `M ${p(a0, r1)} A ${r1} ${r1} 0 0 1 ${p(a1, r1)} L ${p(a1, r0)} A ${r0} ${r0} 0 0 0 ${p(a0, r0)} Z`;
}

function at(a: number, r: number) {
  const rad = ((a - 90) * Math.PI) / 180;
  return { x: C + r * Math.cos(rad), y: C + r * Math.sin(rad) };
}

/** The Camelot wheel around the song's key: what mixes with it, and how many songs you have in each key. */
export function KeyWheel({ camelot, x, y, onClose }: { camelot: string | null; x: number; y: number; onClose: () => void }) {
  const tracks = useStore((s) => s.tracks);
  const counts = useMemo(() => {
    const m = new Map<string, number>();
    for (const t of tracks) if (t.camelot && !stemPart(t)) m.set(t.camelot.toUpperCase(), (m.get(t.camelot.toUpperCase()) ?? 0) + 1);
    return m;
  }, [tracks]);
  const cur = camelot?.toUpperCase() ?? null;
  const pick = (k: string) => {
    useLayout.setState({ lib: true });
    useStore.setState({ view: "collection", search: `key:${k.toLowerCase()}` });
    onClose();
  };
  const ring = (l: "A" | "B", r0: number, r1: number) =>
    Array.from({ length: 12 }, (_, i) => {
      const n = i + 1;
      const k = `${n}${l}`;
      const a = (n % 12) * 30;
      const state = k === cur ? "cur" : cur && camelotCompatible(cur, k) ? "fit" : "";
      const mid = at(a, (r0 + r1) / 2);
      const c = counts.get(k) ?? 0;
      return (
        <g key={k} className={`kw-seg ${state} ${c ? "" : "empty"}`} onClick={() => pick(k)}>
          <title>{`${k} · ${c} song${c === 1 ? "" : "s"}${state === "fit" ? " · mixes" : ""}`}</title>
          <path d={seg(a, r0, r1)} />
          <text x={mid.x} y={mid.y - 3}>
            {k}
          </text>
          <text className="kw-n" x={mid.x} y={mid.y + 9}>
            {c || ""}
          </text>
        </g>
      );
    });
  return (
    <Popover x={x} y={y} width={SIZE + 16} onClose={onClose}>
      <div className="key-wheel">
        <svg width={SIZE} height={SIZE} viewBox={`0 0 ${SIZE} ${SIZE}`}>
          {ring("B", 78, 114)}
          {ring("A", 42, 77)}
          <text className="kw-mid" x={C} y={C + 5}>
            {cur ?? "–"}
          </text>
        </svg>
      </div>
    </Popover>
  );
}

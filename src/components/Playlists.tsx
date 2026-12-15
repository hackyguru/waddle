import { useState } from "react";
import { api, toast, usePlaylists, useStore, type SmartRules } from "../lib/api";
import { Popover } from "./ui";

const num = (v: string) => (v.trim() === "" || isNaN(Number(v)) ? null : Number(v));

/** Create / edit an intelligent playlist: rules pick its songs, and it keeps itself up to date. */
export function SmartEditor({ id, x, y, onClose }: { id: number | null; x: number; y: number; onClose: () => void }) {
  const pl = usePlaylists((s) => (id != null ? s.list.find((p) => p.id === id) : undefined));
  const [name, setName] = useState(pl?.name ?? "");
  const [r, setR] = useState<SmartRules>(pl?.smart ?? {});
  const tracks = useStore((s) => s.tracks);
  const set = (k: keyof SmartRules, v: unknown) => setR((x) => ({ ...x, [k]: v }));
  const field = (label: string, k: keyof SmartRules, ph: string, w = 70) => (
    <label className="sr-f">
      <span>{label}</span>
      <input style={{ width: w }} placeholder={ph} value={(r[k] as string | number | null | undefined) ?? ""} onChange={(e) => set(k, e.target.value)} />
    </label>
  );
  const range = (label: string, a: keyof SmartRules, b: keyof SmartRules, ph: [string, string]) => (
    <label className="sr-f">
      <span>{label}</span>
      <input style={{ width: 54 }} placeholder={ph[0]} value={(r[a] as number | null | undefined) ?? ""} onChange={(e) => set(a, e.target.value)} />
      <i>–</i>
      <input style={{ width: 54 }} placeholder={ph[1]} value={(r[b] as number | null | undefined) ?? ""} onChange={(e) => set(b, e.target.value)} />
    </label>
  );
  const clean = (): SmartRules => ({
    text: (r.text ?? "").trim(),
    genre: (r.genre ?? "").trim(),
    artist: (r.artist ?? "").trim(),
    bpm_min: num(String(r.bpm_min ?? "")),
    bpm_max: num(String(r.bpm_max ?? "")),
    energy_min: num(String(r.energy_min ?? "")),
    energy_max: num(String(r.energy_max ?? "")),
    keys: String(r.keys ?? "")
      .split(/[\s,]+/)
      .map((k) => k.trim().toUpperCase())
      .filter(Boolean),
    compatible_with: String(r.compatible_with ?? "").trim().toUpperCase() || null,
    rating_min: num(String(r.rating_min ?? "")),
    never_played: !!r.never_played,
    added_days: num(String(r.added_days ?? "")),
    limit: num(String(r.limit ?? "")),
  });
  const save = async () => {
    const n = name.trim() || "Intelligent playlist";
    try {
      if (id == null) {
        const nid = await api.playlistCreate(n, { smart: clean() });
        useStore.getState().setView(`pl:${nid}`);
      } else await api.playlistUpdate(id, { name: n, smart: clean() });
      onClose();
    } catch (e) {
      toast(String(e));
    }
  };
  const genres = [...new Set(tracks.map((t) => t.genre).filter(Boolean))].slice(0, 12);
  return (
    <Popover x={x} y={y} width={330} onClose={onClose}>
      <div className="sm-title">
        <b>{id == null ? "New intelligent playlist" : "Edit rules"}</b> · songs that match all of these
      </div>
      <div className="smart-ed">
        <label className="sr-f">
          <span>Name</span>
          <input style={{ width: 200 }} autoFocus placeholder="e.g. Peak time 126–130" value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        {field("Words", "text", "any words in title, artist…", 200)}
        {field("Genre", "genre", genres.length ? genres.slice(0, 3).join(", ") : "house", 200)}
        {field("Artist", "artist", "", 200)}
        {range("BPM", "bpm_min", "bpm_max", ["120", "130"])}
        {range("Energy", "energy_min", "energy_max", ["1", "10"])}
        {field("Keys", "keys", "8A, 9A", 120)}
        {field("Mixes with", "compatible_with", "e.g. 8A", 60)}
        {field("Rating ≥", "rating_min", "0–5", 60)}
        {field("Added within", "added_days", "days", 60)}
        <label className="sr-f">
          <span>Never played</span>
          <input type="checkbox" checked={!!r.never_played} onChange={(e) => set("never_played", e.target.checked)} />
        </label>
        {field("At most", "limit", "songs (newest)", 100)}
      </div>
      <div className="sr-actions">
        <button onClick={onClose}>Cancel</button>
        <button className="primary" onClick={save}>
          {id == null ? "Create" : "Save"}
        </button>
      </div>
    </Popover>
  );
}

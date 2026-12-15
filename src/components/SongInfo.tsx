import { useState } from "react";
import { api, toast, type Track } from "../lib/api";
import { Popover } from "./ui";

/** Fix a song's title, artist or genre (in the library only; the file stays as it is). */
export function SongInfo({ t, x, y, onClose }: { t: Track; x: number; y: number; onClose: () => void }) {
  const [f, setF] = useState({ title: t.title, artist: t.artist, genre: t.genre });
  const changed = f.title !== t.title || f.artist !== t.artist || f.genre !== t.genre;
  const save = () => {
    if (!f.title.trim()) return;
    onClose();
    if (!changed) return;
    api.setTrackInfo(t.id, f.title, f.artist, f.genre).catch((e) => toast(String(e)));
  };
  const field = (k: "title" | "artist" | "genre", label: string, first?: boolean) => (
    <label className="si-row">
      <span>{label}</span>
      <input
        autoFocus={first}
        value={f[k]}
        onChange={(e) => setF((v) => ({ ...v, [k]: e.target.value }))}
        onKeyDown={(e) => {
          if (e.key === "Enter") save();
          e.stopPropagation(); // typing here isn't a shortcut
          if (e.key === "Escape") onClose();
        }}
      />
    </label>
  );
  return (
    <Popover x={x} y={y} width={300} onClose={onClose}>
      <div className="song-info">
        {field("title", "Title", true)}
        {field("artist", "Artist")}
        {field("genre", "Genre")}
        <div className="si-actions">
          <button className="chip" onClick={onClose}>
            Cancel
          </button>
          <button className="chip on" disabled={!f.title.trim()} onClick={save}>
            Save
          </button>
        </div>
      </div>
    </Popover>
  );
}

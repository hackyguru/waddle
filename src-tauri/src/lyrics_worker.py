# Waddle lyrics worker: keeps Whisper (large-v3-turbo: MLX on Apple silicon, faster-whisper CPU int8 elsewhere) loaded and
# transcribes a song's separated vocals with a time for every word, so you can find a lyric and
# loop it on the beat.
#
# stdin, one JSON job per line: {"id", "vocals" (audio file), "out" (json path)}
# stdout, one JSON event per line: ready / done / error
import json, math, os, re, sys, traceback

import numpy as np, soundfile as sf
from scipy.signal import resample_poly

MODEL = os.environ.get("DJP_WHISPER_MODEL")  # engine-specific default below
# things Whisper says over silence
HALLUCINATIONS = {"thank you", "thanks for watching", "thank you for watching", "you", "bye", "subtitles by the amaraorg community"}


def say(**k):
    sys.stdout.write(json.dumps(k) + "\n")
    sys.stdout.flush()


def _load_engine():
    global MODEL, ENGINE, _fw
    wanted = MODEL  # DJP_WHISPER_MODEL, if set
    mlx_exc = None
    try:
        import mlx_whisper  # noqa: F401  (Apple silicon)

        MODEL = wanted or "mlx-community/whisper-large-v3-turbo"
        mlx_whisper.transcribe(np.zeros(16000, dtype=np.float32), path_or_hf_repo=MODEL, language="en")  # load (first time: download)
        ENGINE = "mlx"
        return
    except Exception as ex:
        mlx_exc = ex
        traceback.print_exc()  # → lyrics.log (the worker's stderr)
    try:
        from faster_whisper import WhisperModel

        # an MLX repo id handed to CTranslate2 would fail: fall back to the portable default
        MODEL = wanted if (wanted and not wanted.startswith("mlx-community/")) else "large-v3-turbo"
        _fw = WhisperModel(MODEL, device="cpu", compute_type="int8")  # load (first time: download)
    except Exception as ex2:
        raise RuntimeError(f"MLX Whisper failed ({mlx_exc!r}); the faster-whisper fallback failed too: {ex2}") from ex2
    ENGINE = "faster-whisper"


try:
    _load_engine()
except Exception as ex:
    traceback.print_exc()  # → lyrics.log (the worker's stderr)
    say(error=f"lyrics engine failed to start: {type(ex).__name__}: {ex}")
    raise SystemExit(1)
say(ready=True)


def norm(t):
    return re.sub(r"[^\w']+", " ", t.lower()).strip()


def lines_of(words):
    """Group words into sung lines: Whisper's own segments, split further on pauses, sentence
    ends and long runs."""
    out, cur = [], []
    for i, w in enumerate(words):
        if cur:
            gap = w["s"] - cur[-1]["e"]
            prev = cur[-1]["w"]
            if w["seg"] != cur[-1]["seg"] or gap > 0.6 or prev.endswith((".", "!", "?")) or (len(cur) >= 6 and prev.endswith(",") and gap > 0.15) or len(cur) >= 12:
                out.append(cur)
                cur = []
        cur.append(dict(w, i=i))
    if cur:
        out.append(cur)
    return [{"text": " ".join(x["w"] for x in l), "s": l[0]["s"], "e": l[-1]["e"], "w0": l[0]["i"], "w1": l[-1]["i"] + 1} for l in out]


def strip(words):
    return [{k: w[k] for k in ("w", "s", "e")} for w in words]


for line in sys.stdin:
    try:
        job = json.loads(line)
    except Exception:
        continue
    jid = job.get("id")
    try:
        if jid is None:
            raise ValueError("job has no id")
        x, sr = sf.read(job["vocals"], dtype="float32", always_2d=True)
        x = x.mean(1)
        g = math.gcd(16000, sr)
        x16 = resample_poly(x, 16000 // g, sr // g).astype(np.float32)
        if ENGINE == "mlx":
            r = mlx_whisper.transcribe(x16, path_or_hf_repo=MODEL, word_timestamps=True, condition_on_previous_text=False)
        else:
            segs, info = _fw.transcribe(x16, language="en", word_timestamps=True, condition_on_previous_text=False, beam_size=1)
            r = {"language": info.language, "segments": [{"text": s.text, "words": [{"start": w.start, "end": w.end, "word": w.word} for w in (s.words or [])]} for s in segs]}
        # loudness of the vocal (50 ms frames): words over silence are made up
        hop = 800
        n = len(x16) // hop
        env = np.sqrt((x16[: n * hop].reshape(n, hop) ** 2).mean(1) + 1e-12)
        loud = float(np.percentile(env, 95)) if n else 0.0
        words = []
        for si, seg in enumerate(r.get("segments", [])):
            if norm(seg.get("text", "")) in HALLUCINATIONS:
                continue
            for w in seg.get("words", []):
                s, e, t = float(w["start"]), float(w["end"]), w["word"].strip()
                if not t or e <= s:
                    continue
                a, b = int(s * 16000) // hop, max(int(s * 16000) // hop + 1, int(e * 16000) // hop)
                if n and env[a:b].max(initial=0) < loud * 0.08:
                    continue
                words.append({"w": t, "s": round(s, 3), "e": round(e, 3), "seg": si})
        data = {"language": r.get("language"), "model": MODEL, "words": strip(words), "lines": lines_of(words)}
        tmp = job["out"] + ".tmp"
        with open(tmp, "w") as f:
            json.dump(data, f)
        os.replace(tmp, job["out"])
        say(id=jid, done=True, words=len(words))
    except Exception as ex:
        say(id=jid, error=f"{type(ex).__name__}: {ex}", trace=traceback.format_exc()[-400:])

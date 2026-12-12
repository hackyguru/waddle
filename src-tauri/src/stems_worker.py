# Waddle stem worker: keeps Demucs (htdemucs) loaded — on the Mac GPU when it works — and
# separates songs into vocals + music, 20 s at a time starting where the song is playing, so the
# deck can use each piece as soon as it's ready.
#
# stdin, one JSON job per line: {"id", "input" (raw interleaved stereo f32), "sr", "out", "first"}
# stdout, one JSON event per line: ready / chunk / done / error
import json, os, sys, traceback

import numpy as np, soundfile as sf, torch
from demucs.pretrained import get_model
from demucs.apply import apply_model
from demucs.audio import convert_audio

CHUNK, PAD = 20.0, 2.0


def say(**k):
    sys.stdout.write(json.dumps(k) + "\n")
    sys.stdout.flush()


torch.set_num_threads(max(2, (os.cpu_count() or 4) // 2))  # leave room for the audio engine
model = get_model("htdemucs")
model.eval()
SR = model.samplerate
VI = model.sources.index("vocals")
device = "cpu"
if torch.backends.mps.is_available():
    try:
        with torch.no_grad():
            apply_model(model, torch.zeros(1, 2, SR * 8), device="mps", split=True, progress=False)
        device = "mps"
    except Exception:
        device = "cpu"
say(ready=True, device=device)


def run(m, x):
    global device
    try:
        with torch.no_grad():
            return apply_model(m, x, device=device, split=True, overlap=0.25, progress=False)[0].cpu()
    except Exception:
        if device == "cpu":
            raise
        device = "cpu"  # GPU trouble: carry on on the CPU
        say(device=device)
        return run(m, x)


for line in sys.stdin:
    try:
        job = json.loads(line)
    except Exception:
        continue
    jid, out = job["id"], job["out"]
    try:
        x = torch.from_numpy(np.fromfile(job["input"], dtype=np.float32).reshape(-1, 2).T.copy())
        x = convert_audio(x, int(job["sr"]), SR, model.audio_channels)
        n = x.shape[1]
        ref = x.mean(0)
        mu, sd = ref.mean(), ref.std() + 1e-8
        xn = (x - mu) / sd
        voc = np.zeros((n, 2), dtype=np.float32)
        mus = np.zeros((n, 2), dtype=np.float32)
        step, pad = int(CHUNK * SR), int(PAD * SR)
        count = (n + step - 1) // step
        first = min(max(int(float(job.get("first", 0)) * SR) // step, 0), max(count - 1, 0))
        order = list(range(first, count)) + list(range(0, first))
        for k in order:
            s, e = k * step, min((k + 1) * step, n)
            a, b = max(0, s - pad), min(n, e + pad)
            y = run(model, xn[None, :, a:b]) * sd + mu
            y = y[:, :, s - a : s - a + (e - s)]
            v = y[VI].T.numpy()
            mu_ = (y.sum(0) - y[VI]).T.numpy()
            voc[s:e], mus[s:e] = v, mu_
            base = os.path.join(out, f"part-{k}")
            v.astype(np.float32).tofile(base + ".v.tmp")
            mu_.astype(np.float32).tofile(base + ".m.tmp")
            os.replace(base + ".v.tmp", base + ".v.f32")
            os.replace(base + ".m.tmp", base + ".m.f32")
            say(id=jid, chunk=k, start=s / SR, end=e / SR, frames=n, sr=SR, done_chunks=order.index(k) + 1, of=count)
        for name, arr in (("vocals", voc), ("instrumental", mus)):
            tmp = os.path.join(out, name + ".tmp.flac")
            sf.write(tmp, np.clip(arr, -1, 1), SR, format="FLAC", subtype="PCM_16")
            os.replace(tmp, os.path.join(out, name + ".flac"))
        say(id=jid, done=True, device=device)
    except Exception as ex:
        say(id=jid, error=f"{type(ex).__name__}: {ex}", trace=traceback.format_exc()[-400:])

"""The license texts of everything compiled into the app, written to the file named in argv[1]."""
import json, pathlib, subprocess, sys

root = pathlib.Path(__file__).resolve().parent.parent
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "aarch64-apple-darwin"], cwd=root / "src-tauri"))
pkgs = []
for p in meta["packages"]:
    if p["source"]:
        pkgs.append((p["name"], p["version"], p["license"] or "see below", p["repository"] or "https://crates.io/crates/" + p["name"], pathlib.Path(p["manifest_path"]).parent))
for group in json.loads(subprocess.check_output(["pnpm", "licenses", "list", "--prod", "--json"], cwd=root)).values():
    for p in group:
        for v, d in zip(p["versions"], p["paths"]):
            pkgs.append((p["name"], v, p["license"], p.get("homepage") or "https://www.npmjs.com/package/" + p["name"], pathlib.Path(d)))

out, missing = ["Waddle includes the software below. Each part keeps its own license; its source is at the address given.\n"], []
for name, version, lic, url, d in sorted(pkgs, key=lambda p: p[0].lower()):
    out.append(f"{'=' * 78}\n{name} {version}\n{lic}\n{url}\n")
    texts = [f for f in sorted(d.iterdir()) if f.is_file() and f.name.lower().startswith(("license", "licence", "copying", "copyright", "notice", "unlicense"))]
    if not texts:
        missing.append(name)
    out += [f.read_text(errors="replace").strip() + "\n" for f in texts]
pathlib.Path(sys.argv[1]).write_text("\n".join(out))
print(f"{len(pkgs)} packages; {len(missing)} ship no license file of their own")

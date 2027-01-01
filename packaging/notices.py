"""Write out the licences of everything that is built into the program.

notices.py TARGET OUT: gathers the licence files of the libraries that a
build for TARGET (x86_64-unknown-linux-gnu, say) is made from. Those alike
are written once.
"""

import json
import pathlib
import subprocess
import sys

target, out = sys.argv[1:]
command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]
found = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
packages = {p["id"]: p for p in found["packages"]}
needs = {n["id"]: n["deps"] for n in found["resolve"]["nodes"]}

# What is only for building or testing is not in the program.
root = found["resolve"]["root"]
used, left = set(), [root]
while left:
    package = left.pop()
    if package not in used:
        used.add(package)
        left += [d["pkg"] for d in needs[package] if any(k["kind"] is None for k in d["dep_kinds"])]
used.discard(root)

texts, bare = {}, []
for package in sorted((packages[i] for i in used), key=lambda p: (p["name"], p["version"])):
    name = f"{package['name']} {package['version']} ({package['license'] or 'see its licence'})"
    folder = pathlib.Path(package["manifest_path"]).parent
    starts = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "OFL", "UFL")
    files = [f for f in folder.rglob("*") if f.is_file() and f.name.upper().startswith(starts) and f.suffix not in (".rs", ".toml")]
    for file in sorted(files):
        text = file.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
        texts.setdefault(text, []).append(name)
    if not files:
        bare.append(f"{name}  {package['repository'] or ''}")

line = "=" * 78
with open(out, "w", encoding="utf-8", newline="\n") as to:
    to.write("Specks is built with these libraries, under their own licences.\n\n")
    to.write("Those under the Mozilla Public License are used as they were published; their\n")
    to.write("source can be had from https://crates.io.\n")
    for text, names in texts.items():
        to.write(f"\n{line}\n" + "\n".join(dict.fromkeys(names)) + f"\n{line}\n\n{text}\n")
    if bare:
        to.write(f"\n{line}\nThese come without a text of their licence:\n{line}\n\n" + "\n".join(bare) + "\n")
    icc = pathlib.Path(__file__).parent.parent / "assets/icc/README.md"
    to.write(f"\n{line}\nProfiles of printing conditions\n{line}\n\n" + icc.read_text(encoding="utf-8"))
print(f"{len(used)} libraries, {len(texts)} texts, {len(bare)} without one")

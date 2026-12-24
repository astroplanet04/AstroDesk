"""Raccoglie le licenze delle dipendenze: python scripts/third-party.py > THIRD_PARTY_LICENSES.txt"""
import json
import subprocess
import sys
from pathlib import Path

sys.stdout.reconfigure(encoding="utf-8")
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--locked"]))
for p in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
    if p["source"] is None:  # i nostri pacchetti
        continue
    print("=" * 80, f'{p["name"]} {p["version"]} - {p["license"]}', p["repository"] or "", sep="\n")
    folder = Path(p["manifest_path"]).parent
    for f in sorted(folder.iterdir()):
        if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
            print(f"\n--- {f.name}\n", f.read_text(encoding="utf-8", errors="replace"), sep="\n")

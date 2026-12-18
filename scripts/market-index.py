#!/usr/bin/env python3
"""Rebuild market/index.json from the folders in market/plugins/.

Each folder is one entry. Version and name come from its plugin.toml;
the file list and SHA-256 sums are recomputed. Fields only the index
has (kind, author, homepage, description override) are kept from the
current index, so edit those in index.json and run this after changing
any plugin file:

    python3 scripts/market-index.py
"""

import hashlib
import json
import sys
import tomllib
from pathlib import Path

root = Path(__file__).resolve().parent.parent / "market"
index_path = root / "index.json"
old = {}
if index_path.exists():
    old = {i["id"]: i for i in json.loads(index_path.read_text("utf-8"))["items"]}

items = []
for folder in sorted((root / "plugins").iterdir()):
    if not folder.is_dir() or folder.name.startswith("."):
        continue
    manifest = tomllib.loads((folder / "plugin.toml").read_text("utf-8"))
    if manifest["id"] != folder.name:
        sys.exit(f"{folder}: id in plugin.toml is {manifest['id']!r}")
    prev = old.get(folder.name, {})
    is_theme = not manifest.get("commands") and not manifest.get("parsers")
    names = sorted(p.name for p in folder.iterdir() if p.is_file())
    names.sort(key=lambda n: n != "plugin.toml")
    items.append({
        "id": manifest["id"],
        "name": manifest.get("name") or manifest["id"],
        "version": manifest.get("version", ""),
        "kind": prev.get("kind", "theme" if is_theme else "plugin"),
        "description": prev.get("description") or manifest.get("description", ""),
        "author": prev.get("author", ""),
        "homepage": prev.get("homepage", ""),
        "files": [
            {"path": n, "sha256": hashlib.sha256((folder / n).read_bytes()).hexdigest()}
            for n in names
        ],
    })

index_path.write_text(
    json.dumps({"version": 1, "items": items}, ensure_ascii=False, indent=2) + "\n", "utf-8"
)
print(f"{index_path}: {len(items)} entries")

#!/usr/bin/env python3
"""Prints the licenses of every crate that is compiled into the app.

  scripts/licenses.py >THIRD-PARTY-LICENSES.txt

The texts are read from the sources Cargo.lock names, so the list always
belongs to the build next to it.
"""

import json
import subprocess
from collections import deque
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin")
NAMES = ("license", "licence", "copying", "notice", "unlicense")


def linked(target):
    """The packages the binary needs, without build and test helpers."""
    command = ["cargo", "metadata", "--format-version=1", "--locked", "--filter-platform", target]
    data = json.loads(subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout)
    packages = {package["id"]: package for package in data["packages"]}
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    seen = {identity for identity, package in packages.items() if package["name"] == "saihai"}
    waiting = deque(seen)
    while waiting:
        for dependency in nodes[waiting.popleft()]["deps"]:
            normal = any(kind["kind"] is None for kind in dependency["dep_kinds"])
            if normal and dependency["pkg"] not in seen:
                seen.add(dependency["pkg"])
                waiting.append(dependency["pkg"])
    return {identity: packages[identity] for identity in seen if packages[identity]["source"]}


def texts(package):
    folder = Path(package["manifest_path"]).parent
    files = {path for path in folder.iterdir() if path.is_file() and path.name.lower().startswith(NAMES)}
    if package["license_file"]:
        files.add(folder / package["license_file"])
    found = (path.read_text(errors="replace").replace("\r\n", "\n").strip() for path in sorted(files))
    return [text for text in found if text]


packages = {}
for target in TARGETS:
    packages.update(linked(target))
packages = sorted(packages.values(), key=lambda package: (package["name"], package["version"]))

users = {}
print("Saihai contains the open source software listed here. The license texts follow the list.")
print("A crate that ships no license text of its own is named with its authors; the standard texts apply to it.\n")
for package in packages:
    label = f"{package['name']} {package['version']}"
    print(f"{label} ({package['license'] or 'see its license text'})")
    print(f"    https://crates.io/crates/{package['name']}/{package['version']}")
    own = texts(package)
    if not own and package["authors"]:
        print(f"    by {', '.join(author.split(' <')[0] for author in package['authors'])}")
    for text in own:
        users.setdefault(text, []).append(label)

for text, labels in users.items():
    print(f"\n{'=' * 80}\n{', '.join(labels)}\n{'-' * 80}\n\n{text}")

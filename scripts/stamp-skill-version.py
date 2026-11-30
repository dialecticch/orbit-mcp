#!/usr/bin/env python3
"""Stamp the release bundle version into existing skill version metadata."""
import pathlib
import re
import sys

root, version = pathlib.Path(sys.argv[1]), sys.argv[2]
if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?", version):
    raise SystemExit("invalid release version")
for path in root.rglob("SKILL.md"):
    text = path.read_text()
    front, body = text.split("\n---\n", 1)
    front = re.sub(r"(?m)^( *)version:.*$", lambda match: match[1] + "version: " + version, front)
    path.write_text(front + "\n---\n" + body)

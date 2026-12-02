#!/usr/bin/env python3
"""Print the matching CHANGELOG section for a release."""

import re
import sys
from pathlib import Path


if len(sys.argv) != 2:
    raise SystemExit("usage: release-notes.py VERSION")

version = sys.argv[1].removeprefix("v")
text = Path("CHANGELOG").read_text(encoding="utf-8")
header = re.search(rf"^## \[{re.escape(version)}\].*$", text, re.MULTILINE)
if not header:
    raise SystemExit(f"CHANGELOG has no section for version {version}")
body_start = text.find("\n", header.end())
if body_start < 0:
    raise SystemExit(f"CHANGELOG section for {version} is empty")
body = text[body_start + 1 :]
next_header = re.search(r"^## \[", body, re.MULTILINE)
if next_header:
    body = body[: next_header.start()]
body = body.strip()
if not body:
    raise SystemExit(f"CHANGELOG section for {version} is empty")
print(body)

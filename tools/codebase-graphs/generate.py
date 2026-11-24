#!/usr/bin/env python3
"""Generate the structure and hotspot graphs for this checkout.

    tools/codebase-graphs/generate.sh

Writes snapshot/index.html, snapshot/structure.html and snapshot/hotspots.html.
The HTML files embed their data and do not need a network connection to open.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from analyze import build, markdown_summary
from metrics import EMAIL_RE, TOKEN_RE, redact
from render import write_snapshot

HERE = Path(__file__).resolve().parent


def repo_root() -> Path:
    return HERE.parents[1]


def assert_public(text: str) -> None:
    """Stop if a token or an email would be written. The message stays redacted."""
    for pattern, label in ((TOKEN_RE, "token"), (EMAIL_RE, "email")):
        match = pattern.search(text)
        if not match:
            continue
        start = max(0, match.start() - 40)
        end = min(len(text), match.end() + 40)
        snippet = redact(text[start:end])
        raise SystemExit(f"refusing to write the graph: a {label} was about to be saved, near: {snippet}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate offline codebase graphs.")
    parser.add_argument("--repo", type=Path, default=repo_root(), help="checkout to read (default: this repo)")
    parser.add_argument(
        "--out",
        type=Path,
        default=HERE / "snapshot",
        help="directory for index.html, structure.html and hotspots.html",
    )
    args = parser.parse_args()
    repo = args.repo.resolve()
    if not (repo / ".git").exists() and not (repo / ".git").is_file():
        # A worktree's .git is a file. Either shape is fine; a missing one is not.
        print(f"not a git checkout: {repo}", file=sys.stderr)
        return 1
    print(f"reading {repo}", file=sys.stderr)
    model = build(repo)
    summary = markdown_summary(model)
    payload = json.dumps(model)
    assert_public(payload)
    assert_public(summary)
    write_snapshot(args.out.resolve(), model, summary)
    print(f"wrote {args.out.resolve()}", file=sys.stderr)
    print(f"files {model['meta']['files']}  items {model['meta']['items']}  commits {model['meta']['commits']}")
    print("hottest:")
    for row in model["files"][:8]:
        if row["score"] <= 0:
            continue
        print(f"  {row['score']:6}  rev {row['rev']:3}  ccn {row['ccn']:4}  {row['path']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

"""Join structure and git history into the two graph models."""

from __future__ import annotations

from datetime import date
from pathlib import Path

from metrics import (
    age_days,
    author_added,
    coupling_pairs,
    file_stats,
    hotspot_score,
    load_history,
    neighbor_index,
)
from structure import build_structure

TOP_HOT = 15


def build(repo: Path) -> dict:
    structure = build_structure(repo)
    commits, authors, history_start, history_end = load_history(str(repo))
    stats = file_stats(commits)
    added = author_added(stats)
    for author in authors:
        author.added = added.get(author.name, 0)
    as_of = max(date.today().isoformat(), history_end or date.today().isoformat())
    current_paths = {module["path"] for module in structure["modules"]}
    pairs = [
        pair
        for pair in coupling_pairs(commits)
        if pair["a"] in current_paths and pair["b"] in current_paths
    ]
    neighbors = neighbor_index(pairs)

    for module in structure["modules"]:
        stat = stats.get(module["path"])
        module["rev"] = stat.revisions if stat else 0
        module["score"] = hotspot_score(module["rev"], module["ccn"])
        module["age"] = age_days(stat.last, as_of) if stat else None
        if stat and stat.added:
            owner, share = stat.ownership()
            module["owner"] = owner
            module["ownership"] = round(share, 3)
        else:
            module["owner"] = ""
            module["ownership"] = 0

    hot_files = []
    for module in structure["modules"]:
        stat = stats.get(module["path"])
        authors_here = []
        if stat:
            authors_here = [
                {"name": name, "added": lines}
                for name, lines in sorted(stat.authors.items(), key=lambda item: -item[1])
            ]
        hot_files.append(
            {
                "path": module["path"],
                "loc": module["loc"],
                "ccn": module["ccn"],
                "maxCcn": module["maxCcn"],
                "rev": module["rev"],
                "added": stat.added if stat else 0,
                "deleted": stat.deleted if stat else 0,
                "owner": module["owner"],
                "ownership": module["ownership"],
                "authors": authors_here[:4],
                "authorCount": len(stat.authors) if stat else 0,
                "age": module["age"],
                "last": stat.last if stat else "",
                "first": stat.first if stat else "",
                "score": module["score"],
                "test": module["test"],
                "coupled": neighbors.get(module["path"], []),
            }
        )
    _flag(hot_files)
    hot_files.sort(key=lambda row: (-row["score"], -row["rev"], row["path"]))

    commit = _head(repo)
    meta = {
        "commit": commit,
        "asOf": as_of,
        "historyStart": history_start,
        "historyEnd": history_end,
        "commits": len(commits),
        "files": len(structure["modules"]),
        "items": len(structure["items"]),
        "formula": "hotspot score = revisions × cyclomatic complexity (lizard, summed per file)",
        "coupling": "degree = shared commits / min(revisions), ignoring commits that touch more than 30 source files",
        "ownership": "share of added lines. Git names that share an identity are merged; emails are not kept.",
        "calls": "Calls are resolved by name in the same file and through imports. This is not a type-checked call graph.",
    }
    author_rows = [
        {
            "name": author.name,
            "aliases": author.aliases,
            "commits": author.commits,
            "added": author.added,
            "bot": author.bot,
        }
        for author in sorted(authors, key=lambda author: -author.commits)
    ]
    return {
        "meta": meta,
        "groups": structure["groups"],
        "units": structure["units"],
        "integrations": structure["integrations"],
        "modules": structure["modules"],
        "items": structure["items"],
        "functions": structure["functions"],
        "files": hot_files,
        "couples": pairs,
        "authors": author_rows,
        "directories": directory_rollups(hot_files),
    }


def _flag(files: list[dict]) -> None:
    ranked = sorted((row for row in files if row["loc"] >= 40), key=lambda row: -row["score"])
    hot_paths = {row["path"] for row in ranked[:TOP_HOT]}
    for row in files:
        flags = []
        if row["path"] in hot_paths and row["rev"] > 0:
            flags.append("hot")
        if row["maxCcn"] >= 20 or row["ccn"] >= 200:
            flags.append("complex")
        if row["loc"] >= 800:
            flags.append("long")
        if (
            row["ownership"] >= 0.85
            and row["rev"] >= 8
            and row["loc"] >= 100
            and row["authorCount"] <= 2
        ):
            flags.append("island")
        if any(link["degree"] >= 0.6 and link["shared"] >= 6 for link in row["coupled"]):
            flags.append("coupled")
        row["flags"] = flags


def directory_rollups(files: list[dict]) -> list[dict]:
    buckets: dict[str, dict] = {}
    for row in files:
        parts = row["path"].split("/")
        directory = parts[:-1]
        if len(directory) < 2:
            continue
        depth = 4 if directory[0] == "apps" and len(directory) >= 4 else min(3, len(directory))
        key = "/".join(directory[:depth])
        bucket = buckets.get(key)
        if bucket is None:
            bucket = {"path": key, "loc": 0, "score": 0, "rev": 0, "files": 0}
            buckets[key] = bucket
        bucket["loc"] += row["loc"]
        bucket["score"] += row["score"]
        bucket["rev"] += row["rev"]
        bucket["files"] += 1
    rows = list(buckets.values())
    rows.sort(key=lambda row: -row["score"])
    return rows[:12]


def _head(repo: Path) -> str:
    import subprocess

    return subprocess.check_output(["git", "-C", repo, "rev-parse", "--short", "HEAD"], text=True).strip()


def markdown_summary(model: dict) -> str:
    meta = model["meta"]
    lines = [
        "# Codebase graph snapshot",
        "",
        f"Commit `{meta['commit']}`, history {meta['historyStart']} to {meta['historyEnd']} "
        f"({meta['commits']} commits, {meta['files']} source files, {meta['items']} functions and types). "
        f"Age is measured as of {meta['asOf']}.",
        "",
        model["meta"]["formula"] + ". " + model["meta"]["coupling"] + ".",
        "",
        "## Authors",
        "",
    ]
    for author in model["authors"]:
        alias = f" (also {', '.join(author['aliases'])})" if author["aliases"] else ""
        kind = "bot" if author["bot"] else "person"
        lines.append(
            f"- {author['name']}{alias} — {kind}, {author['commits']} commits, {author['added']} lines added"
        )
    lines += ["", "## Hottest files", "", "| Score | Revisions | Complexity | Lines | Owner | Path |", "|---:|---:|---:|---:|---|---|"]
    for row in model["files"][:TOP_HOT]:
        if row["score"] <= 0:
            continue
        lines.append(
            f"| {row['score']} | {row['rev']} | {row['ccn']} | {row['loc']} | {row['owner'] or '—'} | `{row['path']}` |"
        )
    lines += ["", "## Hottest directories", "", "| Score | Revisions | Lines | Files | Directory |", "|---:|---:|---:|---:|---|"]
    for row in model["directories"]:
        lines.append(
            f"| {row['score']} | {row['rev']} | {row['loc']} | {row['files']} | `{row['path']}` |"
        )
    lines += ["", "## Files that change together", "", "| Degree | Shared commits | File | File |", "|---:|---:|---|---|"]
    for row in model["couples"][:15]:
        lines.append(f"| {row['degree']:.0%} | {row['shared']} | `{row['a']}` | `{row['b']}` |")
    lines += ["", "## Largest complex functions", "", "| Complexity | Lines | File | Function |", "|---:|---:|---|---|"]
    for row in model["functions"][:15]:
        lines.append(
            f"| {row['ccn']} | {row['nloc']} | `{row['path']}` | `{row['name']}` line {row['line']} |"
        )
    lines += ["", "## Where integrations live", ""]
    for integration in model["integrations"]:
        units = [unit["name"] for unit in model["units"] if integration["id"] in unit["integrations"]]
        files = sum(1 for module in model["modules"] if integration["id"] in module["integrations"])
        lines.append(
            f"- **{integration['name']}** ({integration['category']}) — {files} files, units: {', '.join(units) or 'none'}. {integration['blurb']}"
        )
    lines += [
        "",
        "## How to read a flag",
        "",
        "- hot: one of the 15 highest revision × complexity scores (files of at least 40 lines)",
        "- complex: a function at or above cyclomatic complexity 20, or a file at or above 200",
        "- long: 800 lines of code or more",
        "- island: one author owns at least 85% of the added lines, with 8 or more revisions and 100 lines",
        "- coupled: changes with another file on at least 60% of the less-changed file's commits, 6 or more times",
        "",
    ]
    return "\n".join(lines) + "\n"

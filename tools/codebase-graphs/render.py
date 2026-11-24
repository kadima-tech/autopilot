"""Write the self-contained HTML graphs and the landing page."""

from __future__ import annotations

import html
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent


def write_snapshot(out: Path, model: dict, summary: str) -> None:
    out.mkdir(parents=True, exist_ok=True)
    css = (HERE / "assets" / "app.css").read_text(encoding="utf-8")
    script = (HERE / "assets" / "app.js").read_text(encoding="utf-8")
    d3 = (HERE / "vendor" / "d3.min.js").read_text(encoding="utf-8")
    structure = {
        key: model[key]
        for key in ("meta", "groups", "units", "integrations", "modules", "items")
    }
    hotspots = {
        key: model[key]
        for key in ("meta", "files", "functions", "couples", "authors", "directories", "integrations")
    }
    _page(out / "structure.html", "structure", "Autopilot structure", structure, css, script, d3)
    _page(out / "hotspots.html", "hotspots", "Autopilot hotspots", hotspots, css, script, d3)
    (out / "index.html").write_text(_landing(model), encoding="utf-8")
    (out / "SUMMARY.md").write_text(summary, encoding="utf-8")


def _page(path: Path, view: str, title: str, model: dict, css: str, script: str, d3: str) -> None:
    payload = json.dumps(model, separators=(",", ":")).replace("<", "\\u003c")
    path.write_text(
        f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{html.escape(title)}</title>
<style>
{css}
</style>
</head>
<body data-view="{view}">
<div id="app"></div>
<script id="model" type="application/json">{payload}</script>
<script>window.MODEL = JSON.parse(document.getElementById("model").textContent);</script>
<script>
{d3}
</script>
<script>
{script}
</script>
</body>
</html>
""",
        encoding="utf-8",
    )


def _landing(model: dict) -> str:
    meta = model["meta"]
    cards = """
    <a class="card" href="structure.html"><strong>Structure</strong>
    <span>Crates, packages, folders, functions and the external systems they talk to. Drill from the system down to a function.</span></a>
    <a class="card" href="hotspots.html"><strong>Hotspots</strong>
    <span>Change frequency crossed with complexity, plus coupling, age and ownership. The worst files are listed and coloured red.</span></a>
    """
    authors = "".join(
        f"<li>{html.escape(author['name'])}"
        + (
            f" (also {html.escape(', '.join(author['aliases']))})"
            if author["aliases"]
            else ""
        )
        + f" — {'bot' if author['bot'] else 'person'}, {author['commits']} commits, {author['added']} lines added</li>"
        for author in model["authors"]
    )
    hot_rows = "".join(
        "<tr>"
        f"<td>{row['score']}</td><td>{row['rev']}</td><td>{row['ccn']}</td><td>{row['loc']}</td>"
        f"<td>{html.escape(row['owner'] or '—')}</td><td><code>{html.escape(row['path'])}</code></td>"
        "</tr>"
        for row in model["files"][:12]
        if row["score"] > 0
    )
    fn_rows = "".join(
        "<tr>"
        f"<td>{row['ccn']}</td><td>{row['nloc']}</td>"
        f"<td><code>{html.escape(row['name'])}</code>:{row['line']}</td>"
        f"<td><code>{html.escape(row['path'])}</code></td>"
        "</tr>"
        for row in model["functions"][:10]
    )
    couple_rows = "".join(
        "<tr>"
        f"<td>{row['degree']:.0%}</td><td>{row['shared']}</td>"
        f"<td><code>{html.escape(row['a'])}</code></td>"
        f"<td><code>{html.escape(row['b'])}</code></td>"
        "</tr>"
        for row in model["couples"][:10]
    )
    integrations = "".join(
        f"<li><strong>{html.escape(item['name'])}</strong> ({html.escape(item['category'])}) — {html.escape(item['blurb'])}</li>"
        for item in model["integrations"]
    )
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Autopilot codebase graphs</title>
<style>
{(HERE / "assets" / "app.css").read_text(encoding="utf-8")}
</style>
</head>
<body>
<div id="landing">
<h1>Autopilot codebase graphs</h1>
<p class="about">Commit <code>{html.escape(meta["commit"])}</code> · history {html.escape(meta["historyStart"])} to {html.escape(meta["historyEnd"])} · {meta["commits"]} commits · {meta["files"]} source files · {meta["items"]} functions and types. Open either graph from this folder; both work offline.</p>
<div class="cards">{cards}</div>
<h2>Authors</h2>
<ul>{authors}</ul>
<h2>Hottest files</h2>
<p class="about">{html.escape(meta["formula"])}.</p>
<table>
<thead><tr><th>Score</th><th>Revisions</th><th>Complexity</th><th>Lines</th><th>Owner</th><th>Path</th></tr></thead>
<tbody>{hot_rows}</tbody>
</table>
<h2>Functions under the most pressure</h2>
<table>
<thead><tr><th>Complexity</th><th>Lines</th><th>Function</th><th>File</th></tr></thead>
<tbody>{fn_rows}</tbody>
</table>
<h2>Files that change together</h2>
<p class="about">{html.escape(meta["coupling"])}.</p>
<table>
<thead><tr><th>Degree</th><th>Shared</th><th>File</th><th>File</th></tr></thead>
<tbody>{couple_rows}</tbody>
</table>
<h2>External integrations</h2>
<ul>{integrations}</ul>
<p class="about">Regenerate with <code>tools/codebase-graphs/generate.sh</code>. The written notes for this snapshot are in SUMMARY.md.</p>
</div>
</body>
</html>
"""

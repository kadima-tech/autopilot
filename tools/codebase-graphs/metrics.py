"""Git metrics in the style of code-maat (Adam Tornhill / CodeScene).

Author emails are used only to merge names that belong to one person, then
discarded. Nothing in the returned data contains an email or a secret.
"""

from __future__ import annotations

import re
import subprocess
from collections import Counter, defaultdict
from dataclasses import dataclass, field

# Token shapes that must never survive into a graph, a signature or a log line.
# Word-boundary prefixes so a path like run-task-snapshot.rs is not a secret.
TOKEN_RE = re.compile(
    r"(?<![A-Za-z0-9])(?:"
    r"ghp_[A-Za-z0-9]{10,}|gho_[A-Za-z0-9]{10,}|ghr_[A-Za-z0-9]{10,}|"
    r"github_pat_[A-Za-z0-9_]{10,}|glpat-[A-Za-z0-9_\-]{10,}|"
    r"sk-ant-[A-Za-z0-9_\-]{10,}|sk-[A-Za-z0-9]{20,}|"
    r"xox[baprs]-[A-Za-z0-9\-]{10,}|lin_api_[A-Za-z0-9]{8,}|"
    r"apmcp_[A-Za-z0-9_\-]{8,}|AKIA[A-Z0-9]{16}|Bearer\s+[A-Za-z0-9._\-]{8,}"
    r")"
)
EMAIL_RE = re.compile(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}")
SECRET_ASSIGN_RE = re.compile(
    r"(?i)(token|secret|api[_-]?key|password|authorization)\s*[:=]\s*\S+"
)

SOURCE_SUFFIXES = (".rs", ".ts", ".tsx", ".js", ".mjs", ".py")
# Commits that touch more files than this are bulk moves. They still count as
# a revision of each file, and they do not count as coupling.
BULK_COMMIT_FILES = 30


def redact(text: str) -> str:
    """Strip tokens, emails and secret assignments from a short label."""
    cleaned = TOKEN_RE.sub("[redacted]", text or "")
    cleaned = EMAIL_RE.sub("[redacted]", cleaned)
    cleaned = SECRET_ASSIGN_RE.sub(r"\1=[redacted]", cleaned)
    cleaned = re.sub(r"\s+", " ", cleaned).strip()
    return cleaned


def is_source_path(path: str) -> bool:
    lowered = path.lower()
    if not lowered.endswith(SOURCE_SUFFIXES):
        return False
    name = lowered.rsplit("/", 1)[-1]
    if name.startswith(".env") or name.endswith((".pem", ".key")):
        return False
    if "id_rsa" in lowered or "/node_modules/" in lowered or "/target/" in lowered:
        return False
    return True


def is_test_path(path: str) -> bool:
    name = path.rsplit("/", 1)[-1]
    if ".test." in name or name.endswith("_test.rs") or name.endswith(".fixture.ts"):
        return True
    parts = set(path.split("/"))
    return "tests" in parts


def expand_rename(spec: str) -> tuple[str, str] | None:
    """Split a git numstat rename into (old path, new path).

    Git prints either ``old => new`` or a single brace pair
    ``prefix{old => new}suffix``.
    """
    spec = spec.strip()
    if " => " not in spec:
        return None
    match = re.search(r"\{([^{}]*) => ([^{}]*)\}", spec)
    if match:
        old = spec[: match.start()] + match.group(1) + spec[match.end() :]
        new = spec[: match.start()] + match.group(2) + spec[match.end() :]
        return _clean_path(old), _clean_path(new)
    if spec.count(" => ") == 1:
        old, new = spec.split(" => ")
        return _clean_path(old), _clean_path(new)
    return None


def _clean_path(path: str) -> str:
    parts = [part for part in path.split("/") if part not in ("", ".")]
    return "/".join(parts)


def stitch_renames(commits: list[dict]) -> None:
    """Rewrite historical paths onto the path they have by the newest commit.

    ``commits`` is newest first. Each file entry may set ``renamed_from``.
    After this returns, ``path`` is the current path and ``renamed_from`` is
    removed. Two historical names of one file in a single commit collapse.
    """
    forward: dict[str, str] = {}

    def canon(path: str) -> str:
        seen: set[str] = set()
        while path in forward and path not in seen:
            seen.add(path)
            path = forward[path]
        return path

    for commit in commits:
        renamed = []
        for entry in commit["files"]:
            old = entry.get("renamed_from")
            if old:
                forward[old] = canon(entry["path"])
                renamed.append(old)
        merged: dict[str, dict] = {}
        for entry in commit["files"]:
            path = canon(entry["path"])
            bucket = merged.get(path)
            added = entry.get("added") or 0
            deleted = entry.get("deleted") or 0
            if bucket is None:
                merged[path] = {"path": path, "added": added, "deleted": deleted}
            else:
                bucket["added"] += added
                bucket["deleted"] += deleted
        commit["files"] = list(merged.values())


@dataclass
class AuthorTotal:
    name: str
    aliases: list[str] = field(default_factory=list)
    commits: int = 0
    added: int = 0
    bot: bool = False


@dataclass
class FileStat:
    path: str
    revisions: int = 0
    added: int = 0
    deleted: int = 0
    authors: dict[str, int] = field(default_factory=dict)
    first: str = ""
    last: str = ""

    def ownership(self) -> tuple[str, float]:
        if not self.authors or self.added <= 0:
            return "", 0.0
        name, lines = max(self.authors.items(), key=lambda item: item[1])
        return name, lines / self.added


def load_history(repo: str) -> tuple[list[dict], list[AuthorTotal], str, str]:
    """Read ``git log`` once. Emails never leave this function."""
    separator = "\x1e"
    pretty = f"{separator}%H%x1f%ad%x1f%an%x1f%ae"
    raw = subprocess.check_output(
        [
            "git",
            "-C",
            repo,
            "log",
            "-M",
            "--date=short",
            "--numstat",
            f"--pretty=format:{pretty}",
        ],
        text=True,
        errors="replace",
    )
    # email -> counter of display names, in the order identities appear
    by_email: dict[str, Counter] = {}
    email_order: list[str] = []
    commits: list[dict] = []
    for chunk in raw.split(separator):
        chunk = chunk.strip("\n")
        if not chunk:
            continue
        lines = chunk.split("\n")
        header = lines[0].split("\x1f")
        if len(header) < 4:
            continue
        _sha, date, name, email = header[0], header[1], header[2].strip(), header[3].strip().lower()
        if email not in by_email:
            by_email[email] = Counter()
            email_order.append(email)
        if name:
            by_email[email][name] += 1
        files = []
        for line in lines[1:]:
            if not line.strip():
                continue
            parts = line.split("\t")
            if len(parts) < 3:
                continue
            added_s, deleted_s, spec = parts[0], parts[1], parts[2]
            renamed = expand_rename(spec)
            if renamed:
                _old, path = renamed
            else:
                _old, path = None, spec.strip()
            if not is_source_path(path):
                continue
            added = int(added_s) if added_s.isdigit() else 0
            deleted = int(deleted_s) if deleted_s.isdigit() else 0
            entry = {"path": path, "added": added, "deleted": deleted}
            if renamed:
                entry["renamed_from"] = renamed[0]
            files.append(entry)
        commits.append({"date": date, "email": email, "files": files})

    display: dict[str, str] = {}
    authors: list[AuthorTotal] = []
    for email in email_order:
        names = by_email[email]
        label = names.most_common(1)[0][0] if names else "unknown"
        aliases = sorted(name for name in names if name != label)
        bot = label == "Autopilot"
        display[email] = label
        authors.append(AuthorTotal(name=label, aliases=aliases, bot=bot))

    for commit in commits:
        commit["author"] = display.get(commit.pop("email"), "unknown")
    stitch_renames(commits)

    dates = [commit["date"] for commit in commits if commit["date"]]
    start = min(dates) if dates else ""
    end = max(dates) if dates else ""
    # Newest-first is what git log returns. Keep that order for callers that
    # don't care, and expose totals here.
    commits_per: Counter = Counter()
    for commit in commits:
        commits_per[commit["author"]] += 1
    for author in authors:
        author.commits = commits_per[author.name]
    return commits, authors, start, end


def file_stats(commits: list[dict]) -> dict[str, FileStat]:
    """Aggregate revisions, churn and added-lines ownership per current path."""
    stats: dict[str, FileStat] = {}
    # commits are newest first; walk oldest first so first/last are natural
    for commit in reversed(commits):
        author = commit["author"]
        date = commit["date"]
        for entry in commit["files"]:
            stat = stats.get(entry["path"])
            if stat is None:
                stat = FileStat(path=entry["path"], first=date)
                stats[entry["path"]] = stat
            stat.revisions += 1
            stat.added += entry["added"]
            stat.deleted += entry["deleted"]
            stat.authors[author] = stat.authors.get(author, 0) + entry["added"]
            stat.last = date
    return stats


def author_added(stats: dict[str, FileStat]) -> dict[str, int]:
    totals: dict[str, int] = defaultdict(int)
    for stat in stats.values():
        for name, lines in stat.authors.items():
            totals[name] += lines
    return dict(totals)


def coupling_pairs(
    commits: list[dict],
    *,
    min_shared: int = 8,
    min_degree: float = 0.5,
    bulk: int = BULK_COMMIT_FILES,
    limit: int = 180,
) -> list[dict]:
    """Logical coupling: files changed in the same commit.

    Degree is the code-maat ratio ``shared / min(revisions of either file)``.
    Bulk commits are revisions, not coupling.
    """
    revisions: dict[str, int] = defaultdict(int)
    shared: dict[tuple[str, str], int] = defaultdict(int)
    for commit in commits:
        files = sorted({entry["path"] for entry in commit["files"]})
        for path in files:
            revisions[path] += 1
        if len(files) < 2 or len(files) > bulk:
            continue
        for index, left in enumerate(files):
            for right in files[index + 1 :]:
                shared[(left, right)] += 1
    rows = []
    for (left, right), count in shared.items():
        if count < min_shared:
            continue
        degree = count / min(revisions[left], revisions[right])
        if degree < min_degree:
            continue
        rows.append(
            {
                "a": left,
                "b": right,
                "shared": count,
                "degree": round(degree, 3),
            }
        )
    rows.sort(key=lambda row: (-row["shared"], -row["degree"], row["a"]))
    return rows[:limit]


def neighbor_index(pairs: list[dict], per_file: int = 6) -> dict[str, list[dict]]:
    grouped: dict[str, list[dict]] = defaultdict(list)
    for row in pairs:
        grouped[row["a"]].append({"path": row["b"], "shared": row["shared"], "degree": row["degree"]})
        grouped[row["b"]].append({"path": row["a"], "shared": row["shared"], "degree": row["degree"]})
    trimmed = {}
    for path, neighbors in grouped.items():
        neighbors.sort(key=lambda item: (-item["degree"], -item["shared"]))
        trimmed[path] = neighbors[:per_file]
    return trimmed


def hotspot_score(revisions: int, complexity: int) -> int:
    """Revisions crossed with complexity. The CodeScene ranking input."""
    return int(revisions) * max(int(complexity), 1)


def age_days(last: str, as_of: str) -> int | None:
    if not last or not as_of:
        return None
    from datetime import date

    end = date.fromisoformat(as_of)
    start = date.fromisoformat(last)
    return max(0, (end - start).days)


def assert_public_text(text: str) -> None:
    """Fail the generator if a secret or an email reached the output."""
    if TOKEN_RE.search(text):
        raise SystemExit("refusing to write the graph: a token-like string was about to be saved")
    if EMAIL_RE.search(text):
        raise SystemExit("refusing to write the graph: an email address was about to be saved")

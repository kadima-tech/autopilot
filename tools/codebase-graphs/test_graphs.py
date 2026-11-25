"""Unit tests for the graph generator. They do not need a network."""

from __future__ import annotations

import unittest

from metrics import (
    coupling_pairs,
    expand_rename,
    file_stats,
    hotspot_score,
    redact,
    stitch_renames,
)
from structure import (
    integrations_for,
    module_key,
    parse_use_paths,
    resolve_rust_module,
    resolve_ts_specifier,
)


class RenameTests(unittest.TestCase):
    def test_brace_and_full_path_forms(self):
        self.assertEqual(
            expand_rename("apps/native/kit/examples/{ci_inspector.rs => ci_tab.rs}"),
            (
                "apps/native/kit/examples/ci_inspector.rs",
                "apps/native/kit/examples/ci_tab.rs",
            ),
        )
        self.assertEqual(
            expand_rename("{apps/native/shared => crates/platform}/src/machine.rs"),
            ("apps/native/shared/src/machine.rs", "crates/platform/src/machine.rs"),
        )
        self.assertEqual(
            expand_rename("apps/native/{ => plugins}/engineering/src/chat_source.rs"),
            (
                "apps/native/engineering/src/chat_source.rs",
                "apps/native/plugins/engineering/src/chat_source.rs",
            ),
        )
        self.assertEqual(
            expand_rename("apps/native/Cargo.lock => Cargo.lock"),
            ("apps/native/Cargo.lock", "Cargo.lock"),
        )
        self.assertIsNone(expand_rename("apps/api/src/domain/commands.ts"))

    def test_history_follows_a_rename_onto_the_current_path(self):
        commits = [
            {
                "author": "A",
                "date": "2026-11-20",
                "files": [
                    {
                        "path": "crates/platform/src/machine.rs",
                        "added": 2,
                        "deleted": 1,
                        "renamed_from": "apps/native/shared/src/machine.rs",
                    }
                ],
            },
            {
                "author": "A",
                "date": "2026-11-10",
                "files": [{"path": "apps/native/shared/src/machine.rs", "added": 40, "deleted": 0}],
            },
        ]
        stitch_renames(commits)
        stats = file_stats(commits)
        self.assertIn("crates/platform/src/machine.rs", stats)
        self.assertNotIn("apps/native/shared/src/machine.rs", stats)
        self.assertEqual(stats["crates/platform/src/machine.rs"].revisions, 2)
        self.assertEqual(stats["crates/platform/src/machine.rs"].added, 42)


class MetricTests(unittest.TestCase):
    def test_bulk_commits_do_not_create_coupling(self):
        files = [{"path": f"src/f{i}.rs", "added": 1, "deleted": 0} for i in range(40)]
        commits = [{"author": "A", "date": "2026-11-01", "files": files}]
        for day in range(4):
            commits.append(
                {
                    "author": "A",
                    "date": f"2026-11-{day + 2:02d}",
                    "files": [
                        {"path": "src/f0.rs", "added": 1, "deleted": 0},
                        {"path": "src/f1.rs", "added": 1, "deleted": 0},
                    ],
                }
            )
        pairs = coupling_pairs(commits, min_shared=5, min_degree=0.5, bulk=30)
        self.assertEqual(pairs, [])

    def test_repeated_pairs_couple(self):
        commits = []
        for day in range(6):
            commits.append(
                {
                    "author": "A",
                    "date": f"2026-11-{day + 1:02d}",
                    "files": [
                        {"path": "a.rs", "added": 1, "deleted": 0},
                        {"path": "b.rs", "added": 1, "deleted": 0},
                    ],
                }
            )
        pairs = coupling_pairs(commits, min_shared=5, min_degree=0.5)
        self.assertEqual(len(pairs), 1)
        self.assertEqual(pairs[0]["shared"], 6)
        self.assertEqual(pairs[0]["degree"], 1.0)

    def test_hotspot_score_crosses_revisions_with_complexity(self):
        self.assertEqual(hotspot_score(10, 8), 80)
        self.assertEqual(hotspot_score(4, 0), 4)

    def test_redact_drops_tokens_and_emails(self):
        cleaned = redact("fn login(token: &str) // ghp_abcdefghijklmnopqrstuvwxyz user@example.com")
        self.assertNotIn("ghp_", cleaned)
        self.assertNotIn("@", cleaned)
        self.assertIn("[redacted]", cleaned)


class StructureTests(unittest.TestCase):
    def test_module_paths(self):
        self.assertEqual(module_key("lib.rs"), ())
        self.assertIsNone(module_key("main.rs"))
        self.assertEqual(module_key("domain/mod.rs"), ("domain",))
        self.assertEqual(module_key("domain/memory.rs"), ("domain", "memory"))

    def test_use_paths_and_resolution(self):
        paths = parse_use_paths("use crate::lock::{is_process_alive, DataDirLock};")
        self.assertEqual(paths, ["crate::lock::is_process_alive", "crate::lock::DataDirLock"])
        index = {("lock",): "apps/server/src/lock.rs", (): "apps/server/src/lib.rs"}
        self.assertEqual(
            resolve_rust_module(index, (), "crate::lock::DataDirLock"),
            "apps/server/src/lock.rs",
        )
        self.assertIsNone(resolve_rust_module(index, (), "std::path::Path"))

    def test_typescript_relative_import(self):
        files = {"apps/api/src/domain/commands.ts", "apps/api/src/db/index.ts", "apps/api/src/db.ts"}
        self.assertEqual(
            resolve_ts_specifier("apps/api/src/domain/commands.ts", "../db", files),
            "apps/api/src/db.ts",
        )
        self.assertIsNone(resolve_ts_specifier("apps/api/src/domain/commands.ts", "@autopilot/contracts", files))

    def test_integration_rules_do_not_keep_the_matched_text(self):
        hits = integrations_for(
            "plugins/github/forge.ts",
            'const API = "https://api.github.com"; token = "ghp_realtokenvalue123456"',
            set(),
        )
        self.assertIn("github", hits)
        self.assertNotIn("postgres", integrations_for("apps/native/ui/src/lib.rs", "fn paint()", set()))


if __name__ == "__main__":
    unittest.main()

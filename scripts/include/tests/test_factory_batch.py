"""The software factory's batch script (.claude/factory/batch.py): `just test-scripts`.

A small agent merges the approved pull requests onto an integration branch, so every mechanical decision is the
script's: whether a head conflicts beyond the editor's version line, the merge, each pull request's release level and
the one version bump. These tests pin them. git is real, in a throwaway repository that neither the person's git
configuration nor a hook's GIT_DIR reaches.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / ".claude" / "factory"))

import batch  # noqa: E402
import gate  # noqa: E402

SCRIPT = ROOT / ".claude" / "factory" / "batch.py"
TOML = "crates/cityloom_editor/Cargo.toml"
LOCK = "Cargo.lock"
CODE = "crates/cityloom_editor/src/lib.rs"
BASE_VERSION = "0.116.14"
NEVER_FETCHED = "0123456789abcdef0123456789abcdef01234567"


def toml(version: str = BASE_VERSION, serde: str = "1.0.0", extra: str = "") -> str:
    return (
        f'[package]\nname = "cityloom_editor"\nversion = "{version}"\nedition = "2024"\n\n'
        f'[dependencies]\nany_spawner = "0.3.0"\njs-sys = "0.3.107"\nserde = "{serde}"\n{extra}'
    )


def lock(version: str = BASE_VERSION, serde: str = "1.0.0") -> str:
    return (
        f'version = 4\n\n[[package]]\nname = "cityloom_editor"\nversion = "{version}"\n'
        f'dependencies = [\n "any_spawner",\n "serde",\n]\n\n[[package]]\nname = "serde"\nversion = "{serde}"\n'
    )


def versions(version: str, **changes: str) -> dict[str, str]:
    """Both version files at `version`."""
    return {TOML: toml(version, **changes), LOCK: lock(version, **changes)}


class Repository(unittest.TestCase):
    """A repository whose `main` has one commit, `self.base`, with both version files at BASE_VERSION."""

    def setUp(self) -> None:
        clean = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        clean.update(
            GIT_CONFIG_GLOBAL=os.devnull,
            GIT_CONFIG_NOSYSTEM="1",
            GIT_AUTHOR_NAME="t",
            GIT_AUTHOR_EMAIL="t@example.invalid",
            GIT_COMMITTER_NAME="t",
            GIT_COMMITTER_EMAIL="t@example.invalid",
        )
        environment = mock.patch.dict(os.environ, clean, clear=True)
        environment.start()
        self.addCleanup(environment.stop)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.repo = self.folder / "repo"
        self.repo.mkdir()
        self.git("init", "-q", "-b", "main")
        self.base = self.commit({**versions(BASE_VERSION), CODE: "// base\n"}, "base")

    def git(self, *args: str) -> str:
        return subprocess.run(["git", *args], cwd=self.repo, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, files: dict[str, str | None], message: str) -> str:
        """Writes the files (None deletes one) and commits them."""
        for name, text in files.items():
            path = self.repo / name
            if text is None:
                path.unlink()
                continue
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(text.encode("utf-8"))
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD")

    def branch(self, name: str, files: dict[str, str | None], start: str | None = None) -> str:
        """A branch of one commit from `start` (the base), leaving `main` checked out; its head."""
        self.git("checkout", "-q", "-b", name, start or self.base)
        head = self.commit(files, name)
        self.git("checkout", "-q", "main")
        return head

    def read(self, name: str) -> str:
        return (self.repo / name).read_bytes().decode("utf-8")

    def state(self) -> tuple[str, str]:
        return self.git("rev-parse", "HEAD"), self.git("status", "--porcelain", "--untracked-files=all")

    def cli(self, command: str, *args: str) -> tuple[int, str]:
        done = subprocess.run(
            [sys.executable, str(SCRIPT), command, "--repo", str(self.repo), *args], capture_output=True, text=True
        )
        return done.returncode, done.stdout.strip()


class Conflicts(Repository):
    def test_version_lines_alone_are_no_conflict(self) -> None:
        theirs = self.branch("pr", versions("0.116.15"))
        ours = self.commit(versions("0.117.0"), "main moved")
        before = self.state()
        self.assertEqual(batch.conflicts(self.repo, ours, theirs), [])
        self.assertEqual(self.cli("conflicts", "--ours", "main", "--theirs", theirs), (0, "clean"))
        self.assertEqual(self.state(), before)

    def test_a_dependency_beside_the_version_is_a_real_conflict(self) -> None:
        theirs = self.branch("pr", {TOML: toml("0.116.15", serde="1.0.2")})
        ours = self.commit({TOML: toml("0.117.0", serde="1.0.1")}, "main moved")
        self.assertEqual(batch.conflicts(self.repo, ours, theirs), [TOML])
        self.assertEqual(self.cli("conflicts", "--ours", ours, "--theirs", theirs), (1, TOML))

    def test_every_conflicting_path_is_named_and_a_version_file_alone_is_not(self) -> None:
        theirs = self.branch("pr", {**versions("0.116.15"), CODE: "// theirs\n"})
        ours = self.commit({**versions("0.117.0"), CODE: "// ours\n"}, "main moved")
        self.assertEqual(batch.conflicts(self.repo, ours, theirs), [CODE])

    def test_modify_delete_is_a_real_conflict(self) -> None:
        theirs = self.branch("pr", {LOCK: None})
        ours = self.commit({LOCK: lock("0.117.0")}, "main moved")
        self.assertEqual(batch.conflicts(self.repo, ours, theirs), [LOCK])

    def test_add_add_is_a_real_conflict(self) -> None:
        base = self.commit({LOCK: None}, "no lock")
        theirs = self.branch("pr", {LOCK: lock("0.116.15")}, start=base)
        ours = self.commit({LOCK: lock("0.117.0")}, "main moved")
        self.assertEqual(batch.conflicts(self.repo, ours, theirs), [LOCK])

    def test_an_unknown_sha_is_refused(self) -> None:
        before = self.state()
        for command, args in (
            ("conflicts", ("--ours", "main", "--theirs", NEVER_FETCHED)),
            ("conflicts", ("--ours", NEVER_FETCHED, "--theirs", "main")),
            ("merge", ("--head", NEVER_FETCHED, "--message", "m")),
        ):
            with self.subTest(command=command, args=args):
                status, out = self.cli(command, *args)
                self.assertEqual(status, 2)
                self.assertRegex(out, f"^REFUSED .*{NEVER_FETCHED}")
        with self.assertRaises(gate.Refused):
            batch.conflicts(self.repo, "main", NEVER_FETCHED)
        with self.assertRaises(gate.Refused):
            batch.merge(self.repo, NEVER_FETCHED, "m")
        self.assertEqual(self.state(), before)

    def test_histories_with_nothing_in_common_are_refused(self) -> None:
        self.git("checkout", "-q", "--orphan", "other")
        other = self.commit({CODE: "// other\n"}, "unrelated")
        status, out = self.cli("conflicts", "--ours", "main", "--theirs", other)
        self.assertEqual(status, 2)
        self.assertTrue(out.startswith("REFUSED "), out)

    def test_a_repository_that_is_not_there_is_refused(self) -> None:
        self.repo = self.folder / "gone"
        status, out = self.cli("conflicts", "--ours", "main", "--theirs", "main")
        self.assertEqual(status, 2)
        self.assertTrue(out.startswith("REFUSED "), out)


class Merge(Repository):
    def test_merge_keeps_our_version_and_theirs_otherwise(self) -> None:
        head = self.branch("pr", {**versions("0.116.15", serde="1.0.2"), CODE: "// theirs\n"})
        ours = self.commit({**versions("0.117.0"), "web/new.js": "// ours\n"}, "main moved")
        self.assertEqual(batch.merge(self.repo, head, "Merge the pull request"), [])
        self.assertEqual(self.read(TOML), toml("0.117.0", serde="1.0.2"))
        self.assertEqual(self.read(LOCK), lock("0.117.0", serde="1.0.2"))
        self.assertEqual(self.read(CODE), "// theirs\n")
        self.assertEqual(self.read("web/new.js"), "// ours\n")
        self.git("merge-base", "--is-ancestor", head, "HEAD")
        self.assertEqual(self.git("rev-list", "--parents", "-n", "1", "HEAD").split()[1:], [ours, head])
        self.assertEqual(self.git("log", "-1", "--format=%B"), "Merge the pull request")
        self.assertEqual(self.git("symbolic-ref", "--short", "HEAD"), "main")
        self.assertEqual(self.state()[1], "")

    def test_a_merge_with_nothing_to_resolve_still_makes_a_merge_commit(self) -> None:
        head = self.branch("pr", {CODE: "// theirs\n"})
        status, out = self.cli("merge", "--head", head, "--message", "m")
        self.assertEqual((status, out), (0, f"merged {self.git('rev-parse', 'HEAD')}"))
        self.assertEqual(self.git("rev-list", "--parents", "-n", "1", "HEAD").split()[1:], [self.base, head])
        self.assertEqual(self.state()[1], "")

    def test_a_head_already_in_the_branch_adds_no_commit(self) -> None:
        ours = self.commit({CODE: "// more\n"}, "main moved")
        self.assertEqual(self.cli("merge", "--head", self.base, "--message", "m"), (0, f"merged {ours}"))
        self.assertEqual(self.state(), (ours, ""))

    def test_a_real_conflict_leaves_the_branch_as_it_was(self) -> None:
        head = self.branch("pr", {**versions("0.116.15"), CODE: "// theirs\n"})
        self.commit({**versions("0.117.0"), CODE: "// ours\n"}, "main moved")
        before = self.state()
        self.assertEqual(batch.merge(self.repo, head, "m"), [CODE])
        self.assertEqual(self.cli("merge", "--head", head, "--message", "m"), (1, CODE))
        self.assertEqual(self.state(), before)
        self.assertEqual(self.read(CODE), "// ours\n")
        self.assertFalse((self.repo / ".git" / "MERGE_HEAD").exists())

    def test_a_resolution_git_remembers_is_not_applied(self) -> None:
        """rerere would put into `main` a resolution that nobody approved."""
        self.git("config", "rerere.enabled", "true")
        self.git("config", "rerere.autoupdate", "true")
        head = self.branch("pr", {CODE: "// theirs\n"})
        ours = self.commit({CODE: "// ours\n"}, "main moved")
        with self.assertRaises(subprocess.CalledProcessError):
            self.git("merge", head)
        self.commit({CODE: "// remembered\n"}, "resolved by hand")
        self.git("reset", "-q", "--hard", ours)
        with self.assertRaises(subprocess.CalledProcessError):
            self.git("merge", head)
        self.assertEqual(self.read(CODE), "// remembered\n", "git itself applies it")
        self.git("reset", "-q", "--hard", ours)
        self.assertEqual(batch.merge(self.repo, head, "m"), [CODE])
        self.assertEqual(self.state(), (ours, ""))

    def test_a_dirty_worktree_is_refused(self) -> None:
        head = self.branch("pr", {CODE: "// theirs\n"})
        for name in (CODE, "untracked.txt"):
            with self.subTest(name=name):
                (self.repo / name).write_text("// not committed\n", encoding="utf-8")
                before = self.state()
                status, out = self.cli("merge", "--head", head, "--message", "m")
                self.assertEqual(status, 2)
                self.assertRegex(out, "^REFUSED .*uncommitted")
                self.assertEqual(self.state(), before)
                self.git("checkout", "-q", "--", ".")
                self.git("clean", "-qfd")


class Level(Repository):
    def level(self, head: str, body: str = "") -> str:
        return batch.level(self.repo, "main", head, body)

    def level_cli(self, head: str, body: str) -> tuple[int, str]:
        path = self.folder / "body.md"
        path.write_bytes(body.encode("utf-8"))
        return self.cli("level", "--base", "main", "--head", head, "--body-file", str(path))

    def test_level_reads_the_release_line_with_crlf(self) -> None:
        head = self.branch("pr", {CODE: "// theirs\n"})
        body = "What it does.\r\n\r\nRelease: minor\r\nMore.\r\n"
        self.assertEqual(self.level(head, body), "minor")
        self.assertEqual(self.level_cli(head, body), (0, "minor"))

    def test_the_release_line_wins_over_the_branchs_bump(self) -> None:
        head = self.branch("pr", {**versions("0.116.15"), CODE: "// theirs\n"})
        self.assertEqual(self.level(head, "Release: minor\nRelease: minor\n"), "minor")

    def test_only_a_release_line_as_check_version_reads_it_counts(self) -> None:
        head = self.branch("pr", {**versions("0.116.15"), CODE: "// theirs\n"})
        for body in (
            " Release: minor",
            "Release:  minor",
            "release: minor",
            "Release: minor.",
            "Release: minors",
            "Release: <level>",
            "text\rRelease: minor",  # a lone CR ends no line for check-version.sh
            "Release: minor Release: major.",
        ):
            with self.subTest(body=body):
                self.assertEqual(self.level(head, body), "patch")
                self.assertEqual(self.level_cli(head, body), (0, "patch"))

    def test_the_release_line_is_read_as_check_version_reads_it(self) -> None:
        head = self.branch("pr", {**versions("0.116.15"), CODE: "// theirs\n"})
        script = self.repo / "scripts" / "check-version.sh"
        script.parent.mkdir()
        shutil.copy(ROOT / "scripts" / "check-version.sh", script)
        for body in (
            "Release: minor",
            "Release: minor \t\r\nmore",
            "Release: minor\f\v",
            "Release: minor\x1f",  # a space to Python's \s, not to [[:space:]]
            "Release: minor\u00a0.",
            "Release:\tminor",
            "Release: minor # why",
            "\ufeffRelease: minor",
            "Release: minor\rRelease: major",
            "Release: Minor",
        ):
            with self.subTest(body=body):
                # At the base's version the script passes only a description whose line it reads.
                environment = {**os.environ, "HEAD_REF": "alex/topic", "PR_BODY": body}
                done = subprocess.run([str(script), "--pull-request", "main"], env=environment, capture_output=True)
                self.assertEqual(self.level(head, body), "minor" if done.returncode == 0 else "patch")

    def test_disagreeing_release_lines_fail(self) -> None:
        head = self.branch("pr", {CODE: "// theirs\n"})
        body = "Release: patch\r\nRelease: minor\r\n"
        with self.assertRaises(batch.No):
            self.level(head, body)
        status, out = self.level_cli(head, body)
        self.assertEqual(status, 1)
        self.assertIn("minor patch", out)

    def test_without_a_line_the_level_is_the_branchs_own_bump(self) -> None:
        for version, expected in (("0.116.15", "patch"), ("0.117.0", "minor"), ("1.0.0", "major")):
            with self.subTest(expected=expected):
                head = self.branch(expected, {**versions(version), CODE: "// theirs\n"})
                self.assertEqual(self.level(head), expected)
        self.assertEqual(self.level(self.branch("docs", {"docs/page.md": "words\n"})), "none")

    def test_the_bump_is_counted_from_the_merge_base(self) -> None:
        head = self.branch("pr", {"docs/page.md": "words\n"})
        self.commit({**versions("0.117.0"), CODE: "// ours\n"}, "main moved")
        self.assertEqual(self.level(head), "none")

    def test_a_version_change_alone_is_no_product_code(self) -> None:
        head = self.branch("pr", {"docs/page.md": "words\n"})
        self.assertEqual(self.level(head, "Release: none"), "none")
        bumped = self.branch("bump", versions("0.116.15"))
        self.assertEqual(self.level(bumped, "Release: none"), "none")

    def test_none_for_product_code_fails(self) -> None:
        head = self.branch("pr", {CODE: "// theirs\n"})
        dependency = self.branch("dependency", {TOML: toml(serde="1.0.2")})
        for sha, body in ((head, ""), (head, "Release: none"), (dependency, "")):
            with self.subTest(sha=sha, body=body):
                with self.assertRaises(batch.No):
                    self.level(sha, body)
        status, out = self.level_cli(head, "")
        self.assertEqual(status, 1)
        self.assertIn("product code", out)

    def test_a_version_that_went_down_fails(self) -> None:
        head = self.branch("pr", {**versions("0.116.13"), CODE: "// theirs\n"})
        with self.assertRaises(batch.No):
            self.level(head)

    def test_an_unknown_revision_or_no_body_file_is_refused(self) -> None:
        status, out = self.level_cli(NEVER_FETCHED, "Release: patch")
        self.assertEqual(status, 2)
        self.assertRegex(out, f"^REFUSED .*{NEVER_FETCHED}")
        status, out = self.cli(
            "level", "--base", "main", "--head", "main", "--body-file", str(self.folder / "no-body.md")
        )
        self.assertEqual(status, 2)
        self.assertTrue(out.startswith("REFUSED "), out)


class Bump(Repository):
    def test_next_version(self) -> None:
        for levels, expected in (
            (["patch", "minor"], "0.117.0"),
            (["minor", "patch", "none"], "0.117.0"),
            (["patch", "patch"], "0.116.15"),
            (["none", "patch"], "0.116.15"),
            (["none"], "0.116.14"),
            ([], "0.116.14"),
        ):
            with self.subTest(levels=levels):
                self.assertEqual(batch.next_version(BASE_VERSION, levels), expected)
        for levels in (["major"], ["patch", "major"]):
            with self.subTest(levels=levels):
                with self.assertRaises(batch.No):
                    batch.next_version(BASE_VERSION, levels)

    def test_next_version_refuses_what_it_cannot_read(self) -> None:
        for base, levels in (("0.116", ["patch"]), (BASE_VERSION, ["Patch"])):
            with self.subTest(base=base, levels=levels):
                with self.assertRaises(gate.Refused):
                    batch.next_version(base, levels)

    def test_bump_counts_from_the_base_not_the_checked_out_line(self) -> None:
        self.commit(versions("0.116.20", serde="1.0.2"), "a merged pull request's own bump")
        self.assertEqual(batch.bump(self.repo, self.base, ["patch"]), "0.116.15")
        self.assertEqual(self.read(TOML), toml("0.116.15", serde="1.0.2"))
        self.assertEqual(self.read(LOCK), lock("0.116.20", serde="1.0.2"))
        self.assertEqual(self.git("diff", "--numstat"), f"1\t1\t{TOML}")

    def test_bump_of_none_puts_the_bases_version_back(self) -> None:
        self.commit(versions("0.116.20"), "a merged pull request's own bump")
        self.assertEqual(self.cli("bump", "--base", self.base, "--level", "none"), (0, BASE_VERSION))
        self.assertEqual(self.read(TOML), toml(BASE_VERSION))

    def test_bump_takes_several_levels_and_refuses_major(self) -> None:
        self.assertEqual(
            self.cli("bump", "--base", "main", "--level", "patch", "--level", "minor"), (0, "0.117.0")
        )
        self.git("checkout", "-q", "--", ".")
        status, out = self.cli("bump", "--base", "main", "--level", "patch", "--level", "major")
        self.assertEqual(status, 1)
        self.assertIn("major", out)
        self.assertEqual(self.state(), (self.base, ""))

    def test_bump_is_refused_on_a_dirty_worktree_or_an_unknown_base(self) -> None:
        status, out = self.cli("bump", "--base", NEVER_FETCHED, "--level", "patch")
        self.assertEqual(status, 2)
        self.assertRegex(out, f"^REFUSED .*{NEVER_FETCHED}")
        (self.repo / CODE).write_text("// not committed\n", encoding="utf-8")
        status, out = self.cli("bump", "--base", "main", "--level", "patch")
        self.assertEqual(status, 2)
        self.assertRegex(out, "^REFUSED .*uncommitted")
        self.assertEqual(self.read(TOML), toml())


if __name__ == "__main__":
    unittest.main()

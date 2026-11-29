"""What the product owner may accept in the user's place (`gate.py accept-scope`).

An accepted pull request merges with no action from the user, and merging deploys, so this fails closed: what cannot be
read or parsed is refused. A change waits for the user when it touches a path outside those a feature is made of, or a
type of file its folder does not admit (`ALLOWED`), or what the product owner is judged by (`PROTECTED`), or is of a risky kind (`RISKY`), or changes more than
the editor's version in the Cargo files. The shared lists a feature must add itself to (`LISTS`) may only gain entries.
So does a change that is not to an ordinary file's content: a link, a submodule or a mode.

Standard library only; scripts/include/tests/test_factory_accept.py tests it.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Callable, List, Mapping, Optional, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts" / "ci"))

from ci_changes import glob  # noqa: E402

_EDITOR = "crates/cityloom_editor"

# Where a feature's own files are, each folder with the types of file it admits: those of source, messages, markup,
# styles, images, fonts, test data and documentation git tracks there, and no type that only configures a tool. A path
# no folder names, a dotfile, a file without an extension and any other extension are refused; the case counts. Besides
# these, only `LISTS` and `VERSION_FILES` may change, each by its own rule.
ALLOWED = (
    ("crates/*/src/**", ("rs", "ftl", "md")),
    ("crates/*/tests/**", ("rs", "json", "osm")),
    ("web/**", ("html", "css", "js", "svg", "png", "ttf", "pbf", "txt")),
    ("tests/e2e/tests/**", ("ts",)),
    ("tests/e2e/fixtures/**", ("osm", "pbf")),
    ("website/docs/**", ("md",)),
    ("website/i18n/**", ("md", "json")),
    ("website/sidebars.ts", ("ts",)),
    ("docs/**", ("md",)),
)

_AGENTS = "instructions or configuration of an agent"
_TOOLS = "configuration of a tool that builds, checks or reads the change"

# The rules, the standard and what decides whether a check passes. A name that starts `**/` is refused at any depth, an
# allowed folder's included. These and `RISKY` are matched without regard to case (`_names`).
PROTECTED = (
    ("**/.claude/**", "the factory itself"),
    (".github/**", "the repository's automation and CI"),
    ("scripts/**", "the scripts that check and ship the product"),
    (f"{_EDITOR}/src/i18n_guard.rs", "a guard"),
    (f"{_EDITOR}/src/layout_guard.rs", "a guard"),
    (f"{_EDITOR}/src/dependency_guard.rs", "a guard"),
    (f"{_EDITOR}/src/shared/contrast.rs", "a guard"),
    ("crates/*/src/**/*_guard.rs", "a guard"),
    ("PRODUCT.md", "the standard a feature is judged by"),
    ("**/CLAUDE.md", "the rules the code is written by"),
    ("DESIGN.md", "the rules of the design"),
    ("docs/glossary-fr-ca.md", "the terms of the French wording"),
    ("justfile", "what the checks run"),
    ("sonar-project.properties", "what the analysis checks"),
    ("tests/e2e/playwright.config.ts", "what the browser tests run"),
    ("**/CLAUDE.local.md", _AGENTS),
    ("**/AGENTS.md", _AGENTS),
    ("**/.mcp.json", _AGENTS),
    ("**/.npmrc", _TOOLS),
    ("**/npm-shrinkwrap.json", _TOOLS),
    ("**/tsconfig*.json", _TOOLS),
    ("**/.cargo/**", _TOOLS),
    ("**/.prettierrc*", _TOOLS),
    ("**/.prettierignore", _TOOLS),
    ("**/.gitattributes", _TOOLS),
    ("**/.gitmodules", _TOOLS),
    ("**/prettier.config.*", _TOOLS),
    ("**/jsconfig*.json", _TOOLS),
    ("**/.ignore", _TOOLS),
    ("**/.editorconfig", _TOOLS),
    ("**/clippy.toml", _TOOLS),
    ("**/.clippy.toml", _TOOLS),
)

_ACCOUNTS = "accounts, sign-in, sharing or sync"
_STORED = "stored data or its migration"
_DEPENDENCIES = "dependencies or the format they are checked against"
_DEPLOYMENT = "deployment"

# The first entry that names a path gives its reason.
RISKY = (
    ("crates/cityloom_server/migrations/**", _STORED),
    ("crates/cityloom_server/**", f"the server ({_ACCOUNTS})"),
    (f"{_EDITOR}/src/**/store.rs", _STORED),
    (f"{_EDITOR}/src/**/store/**", _STORED),
    (f"{_EDITOR}/src/project/migrate.rs", _STORED),
    (f"{_EDITOR}/src/project/migrate/**", _STORED),
    (f"{_EDITOR}/src/account/**", _ACCOUNTS),
    (f"{_EDITOR}/src/share/**", _ACCOUNTS),
    (f"{_EDITOR}/src/sync/**", _ACCOUNTS),
    # Their code runs in the deploy job, while it holds RAILWAY_TOKEN.
    ("crates/citymodel_builder/**", _DEPLOYMENT),
    ("crates/cityloom_model/**", _DEPLOYMENT),
    ("**/node_modules/**", _DEPENDENCIES),
    ("web/vendor/**", _DEPENDENCIES),
    ("web/pkg/**", "what the build makes"),
    ("**/package.json", _DEPENDENCIES),
    ("**/package-lock.json", _DEPENDENCIES),
    ("**/package.yaml", _DEPENDENCIES),
    ("**/rustfmt.toml", _DEPENDENCIES),
    ("**/.rustfmt.toml", _DEPENDENCIES),
    ("deploy/**", _DEPLOYMENT),
    ("dockerfiles/**", _DEPLOYMENT),
    ("**/railway*", _DEPLOYMENT),
    ("**/.railway*", _DEPLOYMENT),
)

# The two Cargo files a feature changes, in the editor's version alone; any other change to a Cargo file is refused.
VERSION_FILES = (f"{_EDITOR}/Cargo.toml", "Cargo.lock")
_CARGO_FILES = ("**/Cargo.toml", "**/Cargo.lock")

# A feature adds itself to these, which are in protected folders or decide which tests run.
_SPEC_MAP = "scripts/ci/spec-map.json"
LISTS = ("scripts/ci/features.json", _SPEC_MAP, "tests/e2e/tiers.json")

# git's modes of a tree entry: none (the path is not there), an ordinary file, a symbolic link and a submodule.
_ABSENT, _FILE, _LINK, _SUBMODULE = "000000", "100644", "120000", "160000"

Reader = Callable[[str], Tuple[Optional[str], Optional[str]]]
VersionOnly = Callable[[str, str, str], bool]


def _names(pattern: str, path: str) -> bool:
    """Whether a refusing pattern names the path. Without regard to case: on a file system that ignores it (macOS's),
    `Claude.md` is read as `CLAUDE.md`. What lets a path through (`ALLOWED`, `LISTS`, `VERSION_FILES`) is exact."""
    return glob(pattern.casefold(), path.casefold())


def _reason_in(table: Tuple[Tuple[str, str], ...], path: str) -> Optional[str]:
    return next((reason for pattern, reason in table if _names(pattern, path)), None)


def _unique_keys(pairs: List[Tuple[str, object]]) -> dict:
    found = dict(pairs)
    if len(found) != len(pairs):
        raise ValueError("a key is there twice")
    return found


def _not_json(constant: str) -> object:
    raise ValueError(f"{constant} is not JSON")


def _parse(text: str) -> object:
    return json.loads(text, object_pairs_hook=_unique_keys, parse_constant=_not_json)


def _same(before: object, after: object) -> bool:
    """Equal as JSON: unlike `==`, true is not 1."""
    return json.dumps(before, sort_keys=True) == json.dumps(after, sort_keys=True)


def _id_of(item: object) -> Optional[str]:
    found = item.get("id") if isinstance(item, dict) else None
    return found if isinstance(found, str) else None


def _only_gains(before: object, after: object) -> bool:
    """Whether `after` is `before` with entries added: every key and item of `before` is there, the items in their order,
    and nothing else differs. Items with an `id` are matched by it and may gain entries; others must be equal."""
    if isinstance(before, dict):
        return isinstance(after, dict) and all(k in after and _only_gains(v, after[k]) for k, v in before.items())
    if not isinstance(before, list):
        return _same(before, after)
    if not isinstance(after, list):
        return False
    # An id used twice would let the entry that counts be one that was never compared.
    ids = [i for i in map(_id_of, after) if i is not None]
    if len(ids) != len(set(ids)):
        return False
    left = iter(after)
    for old in before:
        wanted = _id_of(old)
        if wanted is None:
            if not any(_same(old, new) for new in left):
                return False
        else:
            match = next((new for new in left if _id_of(new) == wanted), None)
            if match is None or not _only_gains(old, match):
                return False
    return True


def _list_problem(path: str, before: Optional[str], after: Optional[str]) -> Optional[str]:
    if before is None or after is None:
        return "a shared list added or deleted, and one may only gain entries"
    try:
        old, new = _parse(before), _parse(after)
        if path == _SPEC_MAP:
            # The rules are first-match, so an added one can stop specs running: only the groups may gain.
            if not (isinstance(old, dict) and isinstance(new, dict)):
                return "not the object the spec map is"
            rest_old = {k: v for k, v in old.items() if k != "groups"}
            rest_new = {k: v for k, v in new.items() if k != "groups"}
            if not _same(rest_old, rest_new):
                return "changed outside its groups (its rules are first-match, so even an added one can stop specs running)"
        if not _only_gains(old, new):
            return "an entry removed, changed, reordered or repeated, and it may only gain entries"
    except (ValueError, RecursionError) as why:
        return f"cannot be compared as JSON ({why})"
    return None


def _mode_problem(before: str, after: str) -> Optional[str]:
    """Why a change from one mode to another is refused. A link or a submodule brings in what no path here names, and
    what a file may do is not a feature."""
    if {before, after} & {_LINK, _SUBMODULE}:
        return "a symbolic link or a submodule"
    if before == _ABSENT:
        return None if after == _FILE else f"a new executable, or a file of another unusual mode ({after})"
    if after not in (before, _ABSENT):
        return f"its mode changed, from {before} to {after}"
    return None


def _place_problem(path: str) -> Optional[str]:
    """Why a path no rule names is not one of a feature's files: where it is, or what type it is."""
    types = next((types for folder, types in ALLOWED if glob(folder, path)), None)
    if types is None:
        return "outside the folders a feature is made of"
    name = path.rsplit("/", 1)[-1]
    _, dot, extension = name.rpartition(".")
    if name.startswith(".") or not dot or extension not in types:
        return "not a type of file a feature has in that folder"
    return None


def _problem(path: str, mode: Tuple[str, str], read: Reader, version_only: VersionOnly) -> Optional[str]:
    if not path.isprintable():
        return "a path with a control or unprintable character, which no pattern can be trusted to match"
    why = _mode_problem(*mode)
    if why:  # before the content, which for a link is only where it points
        return why
    if path in LISTS:  # before PROTECTED, which names the folder of two of them
        return _list_problem(path, *read(path))
    reason = _reason_in(PROTECTED, path)
    if reason:
        return f"protected: {reason}"
    reason = _reason_in(RISKY, path)
    if reason:
        return f"risky: {reason}"
    if any(_names(pattern, path) for pattern in _CARGO_FILES):
        if path in VERSION_FILES:
            before, after = read(path)
            if before is not None and after is not None and version_only(path, before, after):
                return None
        return f"risky: {_DEPENDENCIES} (only the version of cityloom_editor may change)"
    return _place_problem(path)


def scope_problems(
    changed: List[str], read: Reader, version_only: VersionOnly, modes: Mapping[str, Tuple[str, str]]
) -> List[str]:
    """Why the product owner may not accept a change to the files `changed`, one problem per refused path. `read(path)`
    is the file's text at the base and at the head, None where it is absent; `modes[path]` is git's mode of it at each."""
    problems = []
    for path in sorted(changed):
        why = _problem(path, modes[path], read, version_only)
        if why:
            shown = path if path.isprintable() else repr(path)
            problems.append(f"{shown}: {why}")
    return problems

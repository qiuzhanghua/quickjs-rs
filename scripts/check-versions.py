#!/usr/bin/env python3
"""Every internal dependency must name the version this tree is about to publish.

`Cargo.toml` says, in a comment nobody reads until it has already cost something:

    version 是**精确版本**，每次发布都必须和上面 `workspace.package.version` 一起改，
    patch 发布也一样。

That comment was written after 0.7.0 failed for exactly this reason, and then the same
thing happened again twice without anyone noticing until `scripts/publish.sh --upload`:

  * `crates/quickjs-capi/Cargo.toml` still said `version = "0.16.1"` for its `engine` and
    `js-gc` dependencies through the 0.16.2 release. `^0.16.1` is satisfied by the
    *already published* 0.16.2, so the preflight's `dependency_not_published` exemption
    did not fire — cargo resolved the dependency to the registry copy, which lacks the
    fields this tree had just added, and the tarball failed to compile with
    `no field named descriptor_fields`.
  * That failure reads like a real compile error in a crate whose own source is fine,
    which is the expensive part: the search starts in the wrong file.

The check is mechanical, so it is a check and not a note: for every crate in the
workspace, every `path = "../x"` dependency must also carry `version = "<workspace
version>"`. `scripts/publish.sh` cannot be the gate because it needs the network; this
runs in `check.sh` in milliseconds.
"""

import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent


def workspace_version():
    text = (REPO / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^\[workspace\.package\][^\[]*?^version\s*=\s*"([^"]+)"',
                      text, re.M | re.S)
    if match is None:
        raise SystemExit("check-versions: no [workspace.package] version found")
    return match.group(1)


def dependency_tables(text):
    """Every `[dependencies]`-shaped table body, section by section."""
    for match in re.finditer(r'^\[([^\]]+)\]\s*$', text, re.M):
        name = match.group(1)
        if not name.endswith("dependencies"):
            continue
        start = match.end()
        end = text.find("\n[", start)
        yield name, text[start:] if end < 0 else text[start:end]


def main():
    version = workspace_version()
    problems = []
    checked = 0
    for manifest in sorted(REPO.glob("crates/*/Cargo.toml")):
        text = manifest.read_text(encoding="utf-8")
        # `publish = false` crates never enter a tarball, so their path dependencies need
        # no version — requiring one would be asking for a pin nothing reads.
        if re.search(r'^\s*publish\s*=\s*false', text, re.M):
            continue
        for table, body in dependency_tables(text):
            for entry in re.finditer(r'^([A-Za-z0-9_-]+)\s*=\s*\{([^}]*)\}', body, re.M):
                alias, fields = entry.group(1), entry.group(2)
                if "path" not in fields:
                    continue
                checked += 1
                pinned = re.search(r'version\s*=\s*"([^"]+)"', fields)
                where = f"{manifest.relative_to(REPO)} [{table}] {alias}"
                if pinned is None:
                    # A path dependency with no version is not published at all, which is
                    # legal for a dev-dependency and wrong for one that ships.
                    if "dev-dependencies" not in table:
                        problems.append(f"{where}: path dependency has no version")
                    continue
                if pinned.group(1) != version:
                    problems.append(
                        f"{where}: version is {pinned.group(1)}, "
                        f"workspace is {version}"
                    )
    print(f"check-versions: workspace {version}, {checked} internal dependencies")
    if problems:
        for problem in problems:
            print(f"  FAIL {problem}")
        print(
            "\n  A stale pin is not cosmetic: `^0.16.1` is satisfied by the already\n"
            "  published 0.16.2, so `cargo publish` verifies the tarball against the\n"
            "  registry copy instead of this tree and fails inside the wrong crate."
        )
        return 1
    print("  every internal dependency names the workspace version")
    return 0


if __name__ == "__main__":
    sys.exit(main())

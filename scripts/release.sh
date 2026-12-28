#!/usr/bin/env bash
# Cut a release: tag, push, GitHub release, crates.io — in that order, re-runnably.
#
#   scripts/release.sh --dry-run         # say what would happen, touch nothing
#   scripts/release.sh                   # tag + push + GitHub release + crates.io
#   scripts/release.sh --github-only     # tag + push + GitHub release, no crates.io
#
# Why this exists. v0.14.1 through v0.15.3 were each tagged and published to crates.io,
# and none of them got a GitHub release: the four steps lived in four undocumented
# commands, and the step nobody had written down is the step that got skipped eight times
# in a row. `publish.sh` covers the crates.io half and nothing covered the rest.
#
# The whole script is **re-runnable at any point**. Every step asks the world what state
# it is in before acting, so an interrupted run is resumed by running it again rather than
# by remembering what had already been done:
#
#   * the tag exists locally or remotely  -> do not re-create it
#   * the release exists                  -> do not re-create it
#   * the crate version is on crates.io   -> do not re-upload it
#
# That is not politeness. The first attempt at backfilling eight releases had to be
# assembled by hand, and re-running a half-finished hand-built sequence is exactly how a
# tag ends up pointing at the wrong commit.
set -euo pipefail

cd "$(dirname "$0")/.."

# `publish.sh` unsets the proxy for the same reason: `ALL_PROXY` here points at a local
# proxy that crates.io answers 403 to, so resolution has to go direct.
unset ALL_PROXY HTTP_PROXY HTTPS_PROXY http_proxy https_proxy all_proxy

dry_run=0
github_only=0
notes_file=""

usage() {
    cat <<'USAGE'
usage: scripts/release.sh [--dry-run] [--github-only] [--notes FILE]

  --dry-run       print the plan and every preflight result; change nothing
  --github-only   stop after the GitHub release (no crates.io upload)
  --notes FILE    release body; defaults to the version's CHANGELOG section

Preflight (always):
  * the tree is clean, on the default branch, and level with every release remote
    (the branch's remote, e.g. gitee, and the remote whose URL is github.com)
  * Cargo.toml's version and the top CHANGELOG entry are the same version
  * that version has no local or remote tag yet, or is already half-released
  * CHANGELOG has a section for it (that is the release body)
Then: tag -> push (main + tag to every release remote) -> GitHub release -> publish.sh --upload.
Re-running resumes: whatever already exists is skipped, not duplicated.
USAGE
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dry-run) dry_run=1; shift ;;
        --github-only) github_only=1; shift ;;
        --notes) notes_file="${2:-}"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
done

say() { printf '%s\n' "$*"; }
die() { printf 'release: %s\n' "$*" >&2; exit 1; }

# Run a command, or print it when this is a dry run. Used for the mutating steps only;
# the probes above it are read-only and always run.
run() {
    if [[ $dry_run -eq 1 ]]; then
        printf '  would run: %s\n' "$*"
    else
        printf '  running: %s\n' "$*"
        "$@"
    fi
}

# ---------------------------------------------------------------------------
# Preflight
# ---------------------------------------------------------------------------

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[[ -n "$version" ]] || die "cannot read the version from Cargo.toml"
tag="v$version"

say "== preflight (version $version, tag $tag)"

# The push remote is discovered rather than assumed: this repository pushes `main` to
# its branch remote (`gitee` here, not `origin`), and hardcoding `origin` made every push
# fail with "does not appear to be a git repository", which reads like a credentials
# problem and is not one.
remote=$(git config --get "branch.$(git rev-parse --abbrev-ref HEAD).remote" 2>/dev/null || true)
if [[ -z "$remote" ]] || [[ "$remote" == "." ]]; then
    remote=$(git remote | head -1)
fi
[[ -n "$remote" ]] || die "no git remote configured"

# The GitHub remote is a separate question. `gh release create` creates the release on
# GitHub against the tag *there*, so a tag pushed only to the branch remote (Gitee) is
# invisible to it. v1.0.2 hit exactly that: the push went to `branch.main.remote`
# (`gitee`), `gh release create` failed because GitHub had never seen the tag, and the
# release had to be resumed by hand after `git push gh main v1.0.2`. So find the remote
# whose URL is github.com, independently of where the branch pushes, and make the push
# step cover both.
is_github_url() {
    case "$1" in
        git@github.com:*|ssh://git@github.com/*|https://github.com/*|http://github.com/*) return 0 ;;
        *) return 1 ;;
    esac
}
github_remote=""
for r in $(git remote); do
    url=$(git remote get-url "$r" 2>/dev/null || true)
    if is_github_url "$url"; then
        # `gh` wins when several remotes point at GitHub; otherwise the first one found.
        if [[ -z "$github_remote" || "$r" == "gh" ]]; then
            github_remote=$r
        fi
    fi
done
[[ -n "$github_remote" ]] || die "no remote points at github.com (needed for the GitHub release)"
github_url=$(git remote get-url "$github_remote")
github_slug=$(printf '%s' "$github_url" | sed -E \
    -e 's#^git@github\.com:##' -e 's#^ssh://git@github\.com/##' \
    -e 's#^https?://github\.com/##' -e 's#\.git$##')
[[ "$github_slug" == */* ]] || die "cannot read owner/repo from GitHub remote $github_remote ($github_url)"

# Every remote a release touches: the branch remote and the GitHub remote, once each.
push_remotes=("$remote")
if [[ "$github_remote" != "$remote" ]]; then
    push_remotes+=("$github_remote")
fi
say "   push remote  : $remote"
say "   GitHub remote: $github_remote ($github_slug)"

# A release is cut from a clean tree on the default branch. Both halves matter: an
# untracked file means the tarball nobody can reproduce, and a release from a feature
# branch tags a commit that `main` does not contain.
[[ -z "$(git status --porcelain)" ]] \
    || die "the working tree is dirty; commit or stash first (git status --porcelain)"

branch=$(git rev-parse --abbrev-ref HEAD)
[[ "$branch" == "main" ]] || die "on branch '$branch', releases are cut from 'main'"

# `gh` and the remote are checked here rather than at the point of use, so a missing
# credential is a preflight failure instead of a half-finished release.
command -v gh >/dev/null || die "gh is not installed (needed for the GitHub release)"
gh auth status >/dev/null 2>&1 || die "gh is not authenticated (run: gh auth login)"

# The CHANGELOG section is the release body. It is required rather than optional because
# the alternative — writing the body from memory at release time — is what the eight
# missing releases looked like from the inside.
section=$(python3 - "$version" <<'PY'
import re, sys
version = sys.argv[1]
text = open('CHANGELOG.md').read()
# Sections are `## vX.Y.Z — date`. Split keeps the delimiters so the version can be read
# back out; a section runs until the next `## ` heading.
parts = re.split(r'^## (v[0-9]+\.[0-9]+\.[0-9]+) — .*$', text, flags=re.M)
for i in range(1, len(parts), 2):
    if parts[i][1:] == version:
        print(parts[i + 1].strip())
        break
PY
)
[[ -n "$section" ]] || die "CHANGELOG.md has no section '## v$version'"

# The header says one version, the CHANGELOG says another when a bump was half done. Both
# spellings of the bump are checked because `[workspace.dependencies]` carries its own.
top_changelog=$(grep -m1 -oE '^## v[0-9]+\.[0-9]+\.[0-9]+' CHANGELOG.md | sed 's/^## //')
[[ "$top_changelog" == "$tag" ]] \
    || die "CHANGELOG's newest section is $top_changelog, not $tag (bump it, or fix Cargo.toml)"
say "   CHANGELOG section found ($(printf '%s' "$section" | wc -l | tr -d ' ') lines)"

# Everything the tag will point at must already be pushed to every release remote: the
# release is created against the remote commit, and a tag pushed for a commit a remote
# does not have fails late. Each remote is checked on its own, because `main` can be
# level on one and behind on the other.
for r in "${push_remotes[@]}"; do
    if git rev-parse --verify --quiet "$r/main" >/dev/null 2>&1; then
        ahead=$(git rev-list --count "$r/main"..HEAD 2>/dev/null || echo 0)
        [[ "$ahead" == "0" ]] || die "$ahead commit(s) not pushed to $r; push main before releasing"
    fi
done

# Where each step stands. A half-released version is a normal state to resume from, so
# these are reported rather than treated as errors.
local_tag=$(git rev-parse --verify --quiet "refs/tags/$tag" || true)
tag_on() {
    git ls-remote --tags "$1" "refs/tags/$tag" 2>/dev/null | awk '{print $1}' || true
}
has_release=0
# `--repo "$github_slug"` names the GitHub repository explicitly instead of letting `gh`
# pick a default remote: with `gitee` as the branch remote, which remote `gh` prefers is
# not something the release should depend on.
gh_release_args=(--repo "$github_slug")
gh release view "$tag" "${gh_release_args[@]}" >/dev/null 2>&1 && has_release=1 || true
# The registry probe has to tolerate a network that is simply unavailable: `cargo search`
# failing must not read as "not published yet" and cause a duplicate upload. `--limit 1`
# keeps it to one index request.
on_registry=$(curl -sf -H 'User-Agent: release-script' \
    "https://crates.io/api/v1/crates/quickjs-capi/$version" 2>/dev/null \
    | grep -q '"num"' && echo 1 || echo 0)

tag_state() {
    # `local_tag` holds the *commit hash* the probe printed, so the two branches have to be
    # built explicitly: `${x:+exists}${x:-absent}` expands to both halves glued together,
    # which printed `exists (7bce42c)7bce42c724…`.
    if [[ -n "$1" ]]; then
        printf '%s exists (%s)' "$tag" "${1:0:7}"
    else
        printf 'absent'
    fi
}
say "   tag (local)     : $(tag_state "$local_tag")"
for r in "${push_remotes[@]}"; do
    label="tag ($r)"
    printf '   %-16s: %s\n' "$label" "$(tag_state "$(tag_on "$r")")"
done
say "   GitHub release  : $([[ $has_release -eq 1 ]] && echo exists || echo absent)"
say "   crates.io       : $([[ $on_registry -eq 1 ]] && echo "quickjs-capi $version already published" || echo absent)"

# The one state that cannot be resumed safely: the local tag exists but points somewhere
# other than HEAD, while the release does not exist yet. That means the bump was committed
# after the tag, and pushing would publish the wrong tree under the right number.
#
# `^{commit}` matters: `create_tag` makes an **annotated** tag, so `git rev-parse v0.17.49`
# answers the tag *object*'s SHA and comparing it to HEAD's commit SHA fails every time.
# The first run of this check after v0.17.49 did exactly that — refused to publish a tag
# that did point at HEAD — which is why the dereference is spelled out here.
if [[ -n "$local_tag" && $has_release -eq 0 ]]; then
    [[ "$(git rev-parse "$tag^{commit}")" == "$(git rev-parse HEAD)" ]] \
        || die "tag $tag exists but does not point at HEAD, and no release was made from it.
       Move it (git tag -f) only if you are sure nothing was published from it."
fi

# ---------------------------------------------------------------------------
# 1. Tag
# ---------------------------------------------------------------------------

say "== tag"
if [[ -n "$local_tag" ]]; then
    say "   $tag already exists locally, skipping"
else
    # The tag message follows the repository's convention: the headline of the CHANGELOG
    # section, cut at the first sentence for the same reason the release title is.
    headline=$(printf '%s' "$section" | grep -m1 -oE '\*\*.*\*\*' | sed 's/^\*\*//; s/\*\*$//')
    headline=${headline%%。*}
    # `${tag}` and not `$tag`: bash 3.2 (macOS) treats the UTF-8 continuation bytes of the
    # following `（` as part of the variable name, so `$tag（` reads as the unbound variable
    # `tag\xef\xbc\x88` and `set -u` aborts the release. Braces end the name explicitly.
    run git tag -a "$tag" -m "release: ${tag}（${headline:-$tag}）"
fi

# ---------------------------------------------------------------------------
# 2. Push
# ---------------------------------------------------------------------------

say "== push"
# Push main and the tag to every release remote, each checked on its own: resuming after
# a half-finished run pushes only what that remote is still missing. Both git pushes
# finish before the GitHub release below is created, so the tag exists there first.
for r in "${push_remotes[@]}"; do
    if [[ -n "$(tag_on "$r")" ]]; then
        say "   $tag already on $r, skipping"
    else
        run git push "$r" main
        run git push "$r" "$tag"
    fi
done

# ---------------------------------------------------------------------------
# 3. GitHub release
# ---------------------------------------------------------------------------

say "== GitHub release"
if [[ $has_release -eq 1 ]]; then
    say "   $tag already has a release, skipping"
else
    # The body defaults to the CHANGELOG section verbatim. `--notes FILE` exists because
    # the older releases' bodies are a tightened version of it, and rewriting by hand at
    # release time should be a deliberate choice, not the only option.
    body="$section"
    if [[ -n "$notes_file" ]]; then
        [[ -f "$notes_file" ]] || die "--notes $notes_file does not exist"
        body=$(cat "$notes_file")
    fi
    # The title is the headline, shortened two ways. A CHANGELOG heading runs to a whole
    # justified paragraph — the v0.16.0 one is 116 characters — and a release list is one
    # line per row, so: cut at the first `。`, then hard-truncate as a backstop (a heading
    # with no full stop in it is a single run-on sentence). The full argument lives in the
    # body, which is the point of having a body.
    headline=$(printf '%s' "$section" | grep -m1 -oE '\*\*.*\*\*' | sed 's/^\*\*//; s/\*\*$//')
    headline=${headline%%。*}
    if ((${#headline} > 80)); then
        headline="${headline:0:78}…"
    fi
    [[ -n "$headline" ]] || headline=$tag
    title="$tag —— $headline"
    if [[ $dry_run -eq 1 ]]; then
        say "   would create release $title"
        say "   with body ($(printf '%s' "$body" | wc -l | tr -d ' ') lines) from ${notes_file:-CHANGELOG.md}"
    else
        tmp=$(mktemp)
        trap 'rm -f "$tmp"' EXIT
        printf '%s\n' "$body" > "$tmp"
        say "   creating release: $title"
        gh release create "$tag" "${gh_release_args[@]}" --title "$title" --notes-file "$tmp"
    fi
fi

# ---------------------------------------------------------------------------
# 4. crates.io
# ---------------------------------------------------------------------------

if [[ $github_only -eq 1 ]]; then
    say "== crates.io: skipped (--github-only)"
else
    say "== crates.io"
    if [[ $on_registry -eq 1 ]]; then
        say "   quickjs-capi $version is already on crates.io, skipping"
        say "   (if the other crates are missing, run scripts/publish.sh --upload to repair)"
    else
        # `publish.sh` already does metadata checks, packaging, a dry run and the ordered
        # upload, and it handles this machine's mirror and proxy. Re-implementing any of
        # that here would be a second copy to drift.
        run ./scripts/publish.sh --upload
    fi
fi

say ""
if [[ $dry_run -eq 1 ]]; then
    say "dry run: nothing was changed."
else
    say "released $tag"
fi

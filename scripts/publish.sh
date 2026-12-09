#!/usr/bin/env bash
# Publish preflight: check every crate is packageable, and in what order.
#
# `cargo publish` verifies a crate by building it from the tarball, which means its
# path dependencies must already be on the registry. For a first release that is only
# true in dependency order, so this script both checks the metadata and prints the
# order — the order is not advisory, publishing out of it fails.
#
# Usage:
#   scripts/publish.sh              # preflight only (no upload)
#   scripts/publish.sh --upload     # preflight, then publish each crate for real
#
# Two things about this machine's setup, both of which have to be handled explicitly:
#
#  * `ALL_PROXY` points at a local proxy that crates.io answers 403 to, so it is
#    unset below; the network is reached directly.
#  * `~/.cargo/config.toml` replaces the `crates-io` source with a mirror. cargo
#    refuses to publish through a replaced source, so every upload names
#    `--registry crates-io` — which targets the real registry, not the mirror.
#
# That second point was only half handled for a long time. `--registry crates-io` names
# the real registry for the *upload*, but dependency resolution still reads the index
# named by `[source.crates-io]`, which is the mirror. Publishing 0.7.0 failed exactly
# there: `quickjs-compile` wants `quickjs-parse = "^0.7"`, crates.io had it (published a
# minute earlier), the mirror did not, and cargo reported "candidate versions found
# which didn't match: 0.6.1, 0.6.0, …". The mirror lags by design; the registry the
# crate has to satisfy does not. So the dry-run and the upload both run under a
# CARGO_HOME with no source replacement — see `clean_cargo_home` below.
set -euo pipefail

cd "$(dirname "$0")/.."

# Dependency order. `quickjs-cli` and `quickjs-conformance` are `publish = false`:
# the CLI would fight the C `qjs` for the same command name, and the conformance
# harness is a dev-dependency that is stripped from every published manifest.
# `quickjs-regexp` comes before `quickjs-compile` and `quickjs-pure`: both depend on it,
# and `cargo publish` builds each crate from its tarball, so a dependency must already be
# on the registry. Leaving it out of this list is not a cosmetic omission — the preflight
# still passes (it tolerates "not published yet") while the upload fails on
# `quickjs-compile`.
# `quickjs-intl` comes **before** `quickjs-pure`, because `quickjs-pure`'s manifest declares
# it as an optional dependency. That it is optional and unused makes no difference to
# `cargo publish`: the dependency is in the published manifest, so the registry has to be able
# to resolve it before `quickjs-pure` can be packaged. Getting this backwards fails with
# "no matching package named `quickjs-intl`", *after* the earlier crates in the list have
# already been uploaded — which is what v0.19.0 hit.
# `quickjs-capi` is last because it depends on both `quickjs-pure` and `quickjs-gc` — and
# because it is the crate a consumer wants: publishing it before its engine would advertise a
# `libquickjs` whose dependencies are not on the registry yet.
ORDER=(quickjs-gc quickjs-parse quickjs-regexp quickjs-compile quickjs-intl quickjs-pure quickjs-capi)

# Whether a cargo failure is the "my dependency is not on the registry yet" case,
# which is *expected* on a first release of a version and must not be reported as a
# failure.
#
# Two spellings, because cargo's wording changed: older versions say "no matching
# package named", current ones say "failed to select a version for the requirement".
# Matching only the old text made every preflight red from the moment a crate gained a
# dependency its published version did not have — the check existed, it just could not
# recognise the state it was built to tolerate.
dependency_not_published() {
    grep -qE "no matching package named|failed to select a version for the requirement"
}

# Whether the crate version being packaged is *already* on the registry.
#
# That state makes the dry-run fail for a reason that has nothing to do with the metadata:
# cargo verifies the tarball against the dependencies *as published*, so a tree that added
# a `pub` item another crate now uses cannot re-verify its own already-released version.
# The failure then reads like `no is_module_source in the root`, which sends the reader
# looking for a typo instead of at `workspace.package.version`.
#
# Takes the text on stdin *or* as a file name, because the two call sites differ: the
# preflight passes `/tmp/preflight.log`, and the upload loop already has the log in a
# variable and pipes it. It used to require `$1`, which under `set -u` made the upload
# loop die with "unbound variable" *after* the first crates were already published —
# the worst possible moment for a script bug, since the recovery is another manual run.
already_released() {
    if [ "$#" -gt 0 ]; then
        grep -qE "already exists on crates\.io index" "$1"
    else
        grep -qE "already exists on crates\.io index"
    fi
}

# A CARGO_HOME whose `config.toml` has no `[source.crates-io]` replacement, so cargo
# resolves dependencies against the real index.
#
# Two refinements, both of which cost time to learn:
#
#  * **Use the caller's `CARGO_HOME` when it is already clean.** An interactive zsh here
#    exports one (`$CARGO_HOME` -> a cargo home with the registry warm), and rebuilding a
#    scratch home made every run re-download the whole index. Only a home that actually
#    replaces `crates-io` needs the copy.
#  * **Cache the copy under `target/` instead of `mktemp -d`.** The point of a clean home
#    is to avoid the *mirror's* index, which lags behind a crate published a minute ago;
#    it is not to start from an empty cache every time. A stable directory keeps
#    credentials and the real index between runs, so a second run is fast, while still
#    being a directory nothing else writes to.
#
# **It answers two lines: the home to use, then either `scratch` or `caller`.**
#
# That second line is not decoration. This function has two return paths — the caller's
# own `CARGO_HOME` when it is already clean, and a copy under `target/` when it is not —
# and the cleanup trap used to `rm -rf` whichever came back. On a machine whose
# `CARGO_HOME` is the real toolchain directory (`/home/q/cot/repo/cargo` here, because
# `cargo install` had been pointed at it), the "already clean" path handed the toolchain
# itself to `rm -rf`, and running `./scripts/publish.sh` **deleted cargo and rustc**. The
# preflight had already printed every crate's metadata correctly; the damage happened at
# `EXIT`, after the interesting-looking output.
#
# So the trap no longer decides what to delete. `clean_cargo_home` says whether the
# directory is its own, and only its own is removed.
clean_cargo_home() {
    home="${CARGO_HOME:-$HOME/.cargo}"
    if [[ ! -f "$home/config.toml" ]] || ! grep -q '^\[source\.crates-io\]' "$home/config.toml"; then
        printf '%s\ncaller\n' "$home"
        return
    fi
    scratch="$PWD/target/publish-home"
    mkdir -p "$scratch"
    if [[ -f "$home/credentials.toml" ]]; then
        cp "$home/credentials.toml" "$scratch/credentials.toml"
    fi
    # Everything except the `[source.crates-io]` section: its single `replace-with`
    # key, plus whatever else a future cargo puts there. A leftover `[source.mirror]`
    # is harmless, because nothing points at it any more.
    awk '/^\[/ { skip = ($0 ~ /^\[source\.crates-io\]/) } !skip' \
        "$home/config.toml" > "$scratch/config.toml"
    printf '%s\nscratch\n' "$scratch"
}

upload=0
dirty=()
for arg in "$@"; do
    case "$arg" in
        --upload) upload=1 ;;
        # A release is packaged from a clean tree, because the tarball records the
        # commit it came from. This exists for checking the script itself.
        --allow-dirty) dirty=(--allow-dirty) ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

# The proxy this machine sets up is not a route to crates.io, and cargo would spend a
# minute timing out against it. Publishing goes direct.
unset ALL_PROXY HTTP_PROXY HTTPS_PROXY http_proxy https_proxy all_proxy

echo "== metadata"
for crate in "${ORDER[@]}"; do
    manifest="crates/$crate/Cargo.toml"
    name=$(sed -n 's/^name = "\(.*\)"/\1/p' "$manifest" | head -1)
    for field in description license repository readme; do
        if ! grep -qE "^$field" "$manifest"; then
            echo "  $crate: missing $field" >&2
            exit 1
        fi
    done
    if ! [[ -f "crates/$crate/README.md" ]]; then
        echo "  $crate: no crate-specific README.md" >&2
        exit 1
    fi
    if ! [[ -f "crates/$crate/LICENSE" ]]; then
        echo "  $crate: no LICENSE" >&2
        exit 1
    fi
    # A path *dependency* without a version is rejected at upload time, so catch it here.
    # Scoped to `[dependencies]`-like sections and stopping at `[dev-dependencies]`:
    # a dev-dependency may name a path alone, because cargo strips dev-dependencies from
    # the published manifest, so `quickjs-conformance` is legitimately versionless.
    #
    # Twice rewritten. First it was `grep -q … | grep -v …`, which could never fire: `-q`
    # prints nothing, so the second `grep` never saw a line. Then it was one `sed -nE`
    # script with a newline inside it, which GNU sed accepts and BSD sed rejects with
    # "extra characters at the end of p command" — the failure went to stderr, the pipe's
    # status came from `grep`, and the check silently stopped running on macOS. `awk` has
    # no such dialect split: `^\[dev-dependencies\]` ends the scan, and END reports
    # whether anything offending was seen.
    if awk '/^\[dev-dependencies\]/ { exit }
            /^[[:space:]]*quickjs-[a-z]+ = \{ path/ && !/version/ { bad = 1 }
            END { exit(bad ? 0 : 1) }' "$manifest"; then
        echo "  $crate: a path dependency has no version" >&2
        exit 1
    fi
    printf '  %-18s %s\n' "$crate" "$version"
done

# From here on cargo must see crates.io itself, not the mirror. The cleanup trap lives
# here and not inside the function: a command substitution runs in a subshell, so a trap
# set there would be discarded with it and the directory would leak.
#
# The trap removes only a directory `clean_cargo_home` created itself. It used to remove
# whatever the function returned, which deleted the toolchain on a machine whose
# `CARGO_HOME` pointed at it — see the note on `clean_cargo_home`.
read -r PUBLISH_HOME PUBLISH_HOME_ORIGIN <<<"$(clean_cargo_home)"
if [[ "$PUBLISH_HOME_ORIGIN" == "scratch" ]]; then
    trap 'rm -rf "$PUBLISH_HOME"' EXIT
fi
# Defence in depth: even a `scratch` answer is refused if it is not under this repo's
# `target/`. A wrong answer here costs a toolchain, and the check is one string compare.
case "$PUBLISH_HOME" in
    "$PWD"/target/publish-home) ;;
    *)
        if [[ "$PUBLISH_HOME_ORIGIN" == "scratch" ]]; then
            echo "refusing to use a scratch CARGO_HOME outside target/: $PUBLISH_HOME" >&2
            exit 1
        fi
        ;;
esac
CARGO_HOME=$PUBLISH_HOME
export CARGO_HOME

echo "== package"
for crate in "${ORDER[@]}"; do
    # `--no-verify` here: verification builds the tarball, which needs the earlier
    # crates to be on the registry already. The dry-run below does verify, in order.
    if ! package_log=$(cargo package --no-verify ${dirty[@]+"${dirty[@]}"} -p "$crate" 2>&1); then
        # Before the first release every crate but the first fails here, because its
        # path dependency has no published version to resolve against yet.
        if printf '%s' "$package_log" | dependency_not_published; then
            printf '  %-18s skipped (a dependency is not published yet)\n' "$crate"
            continue
        fi
        echo "$package_log" >&2
        exit 1
    fi
    tarball=$(ls -t "target/package/$crate"-*.crate | head -1)
    files=$(tar tzf "$tarball" | wc -l | tr -d ' ')
    printf '  %-18s %s (%s files)\n' "$crate" "$(basename "$tarball")" "$files"
    for required in README.md LICENSE; do
        # The listing is captured before grepping: `tar tzf … | grep -q` makes `grep`
        # exit as soon as it matches, `tar` then dies of SIGPIPE (141), and `pipefail`
        # turns that into "the file is missing" — a false alarm on every single crate.
        listing=$(tar tzf "$tarball")
        if ! printf '%s\n' "$listing" | grep -q "/$required$"; then
            echo "  $crate: $required is not in the tarball" >&2
            exit 1
        fi
    done
done



echo "== dry-run (this is what a real publish verifies)"
for crate in "${ORDER[@]}"; do
    printf '  %-18s ' "$crate"
    if cargo publish --dry-run ${dirty[@]+"${dirty[@]}"} -p "$crate" --registry crates-io >/tmp/preflight.log 2>&1; then
        echo "ok"
    else
        # Before the first release, every crate but the first fails here for the same
        # reason: its dependencies are not on the registry yet. That is expected.
        if dependency_not_published < /tmp/preflight.log; then
            echo "skipped (a dependency is not published yet)"
        elif already_released /tmp/preflight.log; then
            # See `already_released`: this is a version bump that has not happened, not a
            # broken manifest, and saying so is the difference between a 10-second fix and
            # an afternoon.
            echo "FAILED (version $version is already published)"
            cat >&2 <<MESSAGE
  $crate@$version is already on crates.io, so cargo verified it against the
  dependencies *as published* — which do not have this tree's newer API yet.
  Bump \`[workspace.package].version\` (and the five \`version = "…"\` entries in
  \`[workspace.dependencies]\`) when cutting the release, then run this again.
MESSAGE
            tail -12 /tmp/preflight.log >&2
            exit 1
        else
            echo "FAILED"
            tail -20 /tmp/preflight.log >&2
            exit 1
        fi
    fi
done

if [[ $upload -eq 0 ]]; then
    echo
    echo "Preflight passed. Re-run with --upload to publish, in this order:"
    printf '  %s\n' "${ORDER[@]}"
    exit 0
fi

if [[ -z "${CARGO_REGISTRY_TOKEN:-}" ]] && ! [[ -f "${CARGO_HOME:-$HOME/.cargo}/credentials.toml" ]]; then
    echo "No crates.io token: set CARGO_REGISTRY_TOKEN or run 'cargo login'." >&2
    exit 1
fi

echo "== publish"
for crate in "${ORDER[@]}"; do
    echo "  $crate"
    # A run that dies partway — a 503 from the registry is the usual way — leaves the
    # first few crates published and the rest not. Re-running has to finish the job
    # rather than stop at "already exists", or the only way forward is publishing by
    # hand in dependency order.
    if publish_log=$(cargo publish -p "$crate" --registry crates-io 2>&1); then
        printf '%s\n' "$publish_log" | tail -1
    elif printf '%s' "$publish_log" | already_released; then
        echo "    already on crates.io at $version — skipping"
    else
        printf '%s\n' "$publish_log" >&2
        exit 1
    fi
    # crates.io needs a moment before the next crate can resolve this one.
    sleep 20
done

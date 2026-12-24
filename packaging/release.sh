#!/bin/sh
# One version of factorium (docs/adr/0004): this repo builds it;
# sunfmin/homebrew-tap's release workflow signs, notarizes and publishes it.
# factorium.toml's `[cut]` runs `cut` as its step, in a tree at the base's tip,
# then `publish` as its `wait`, off the heavy queue; then factorium tags what
# they left at HEAD and `brew upgrade`s the formula.
#
#   release.sh build <vX.Y.Z> <outdir>
#                             build aarch64 and x86_64 at the version
#                             Cargo.toml says (it must be the tag's), check
#                             `factorium --version` says it, `lipo -create`
#                             them: <outdir> holds the universal `factorium`
#                             and the formula `factorium.rb`, its url and
#                             sha256 left as @URL@ and @SHA256@ for the tap
#                             to fill in. Signs nothing, needs no secret.
#                             The formula's desc is crates/factorium's
#                             Cargo.toml description, refused when empty,
#                             over 80 characters, starting with the tool's
#                             name, saying "binary" or "parses a command", or
#                             ending with a period; the formula says
#                             "# audience: agent" and "# agent-when: <the
#                             skill's description>" when
#                             skills/factorium/SKILL.md is here, refused when
#                             that description does not begin "Use when".
#   release.sh cut <vX.Y.Z>   set the version in Cargo.toml, commit it and
#                             build: all of a cut that uses this host
#   release.sh publish <vX.Y.Z>
#                             push the tag on HEAD, what `cut` left, to
#                             origin, run the tap's release.yml on it and wait
#                             for that run, a failing read by `gh` asked
#                             again. A run with a job GitHub never gave a
#                             runner, and none that ran and failed, is
#                             dispatched again on the same tag, until
#                             RELEASE_WAIT_LIMIT seconds from publish's start
#                             (default 3000); any other red run fails at once.
#                             Past the limit a run without a runner is
#                             cancelled, and publish fails; one that has a
#                             runner is waited for until it ends, or until
#                             `[cut]`'s limit ends publish. Prints each red
#                             run's annotations, and names the runs that got
#                             no runner when it gives up: exit 75 when only
#                             that kept it from a green one, for factorium to
#                             cut again, else 1. It takes its tag
#                             back as it ends, but on TERM leaves the tag and
#                             the run that goes on; with no run yet, or a
#                             red one, it takes the tag back then too
#   release.sh dry            what the gate runs: build at the version
#                             Cargo.toml says, check the formula, publish
#                             nothing
#
# DIST names another directory than dist/.
set -eu
cd "$(dirname "$0")/.."
PATH="$PATH:$HOME/.cargo/bin"
case "$(command -v cargo 2>/dev/null || true)" in
/opt/homebrew/* | /usr/local/* | /usr/bin/*)
    if rustup_bin=$(command -v rustup 2>/dev/null); then
        rustup_dir=$(dirname "$rustup_bin")
        [ -x "$rustup_dir/cargo" ] && PATH="$rustup_dir:$PATH"
    fi
    ;;
esac
export PATH

REPO=https://github.com/sunfmin/factorium
TAP=sunfmin/homebrew-tap
TARGETS="aarch64-apple-darwin x86_64-apple-darwin"
DIST=${DIST:-dist}

usage() {
    echo "usage: release.sh build <vX.Y.Z> <outdir> | cut <vX.Y.Z> | publish <vX.Y.Z> | dry" >&2
    exit 2
}

# check_tag <tag>: a version tag vX.Y.Z, or usage.
check_tag() {
    case "$1" in
    v*[!0-9.]* | v*..* | v.* | v*.) usage ;;
    v[0-9]*.[0-9]*.[0-9]*) ;;
    *) usage ;;
    esac
    case "$1" in v*.*.*.*) usage ;; esac
}

# cargo_version: the version Cargo.toml (and so the binary) says.
cargo_version() {
    cargo pkgid -p factorium | sed 's/.*[#@]//'
}

# formula_desc: crates/factorium's Cargo.toml description, the formula's desc,
# or the reason it is refused, and exit.
formula_desc() {
    d=$(sed -n 's/^description = "\(.*\)"$/\1/p' crates/factorium/Cargo.toml)
    why=
    lower=$(printf '%s' "$d" | tr '[:upper:]' '[:lower:]')
    case "$lower" in
    "") why="is empty" ;;
    factorium*) why="starts with the tool's name" ;;
    *binary* | *"parses a command"*) why="says what the program is, not what it does" ;;
    *.) why="ends with a period" ;;
    esac
    [ -n "$why" ] || [ ${#d} -le 80 ] || why="is ${#d} characters, over 80"
    [ -z "$why" ] || {
        echo "release: the desc '$d' (crates/factorium/Cargo.toml's description) $why" >&2
        exit 1
    }
    printf '%s\n' "$d"
}

# agent_lines: the formula's first lines inside its class when the repo holds
# the skill, a tool made for agents: "# audience: agent", then "# agent-when:"
# with the skill's description, its one home; or the reason it is refused, and
# exit. Nothing without the skill.
agent_lines() {
    skill=skills/factorium/SKILL.md
    [ -f "$skill" ] || return 0
    when=$(sed -n 's/^description: *//p' "$skill" | head -n1)
    case "$when" in
    "Use when"*) ;;
    *)
        echo "release: the description '$when' ($skill's) does not begin 'Use when'" >&2
        exit 1
        ;;
    esac
    printf '\n  # audience: agent\n  # agent-when: %s' "$when"
}

# build <version> <outdir>: the universal binary and the formula in <outdir>.
build() {
    desc=$(formula_desc)
    audience=$(agent_lines)
    said=$(cargo_version)
    [ "$said" = "$1" ] || {
        echo "release: Cargo.toml says $said, not $1" >&2
        exit 1
    }
    rustup target add $TARGETS >/dev/null 2>&1 || true
    slices=
    for target in $TARGETS; do
        cargo build --release --locked --quiet -p factorium --target "$target"
        slices="$slices target/$target/release/factorium"
    done
    rm -rf "$2"
    mkdir -p "$2"
    # shellcheck disable=SC2086 # the slices are paths without spaces
    lipo -create -output "$2/factorium" $slices
    archs=$(lipo -archs "$2/factorium")
    [ "$archs" = "x86_64 arm64" ] || {
        echo "release: $2/factorium holds '$archs', not 'x86_64 arm64'" >&2
        exit 1
    }
    said=$("$2/factorium" --version)
    [ "$said" = "factorium $1" ] || {
        echo "release: $2/factorium --version says '$said', not 'factorium $1'" >&2
        exit 1
    }
    cat >"$2/factorium.rb" <<FORMULA
class Factorium < Formula$audience
  desc "$desc"
  homepage "$REPO"
  url "@URL@"
  sha256 "@SHA256@"
  version "$1"

  depends_on :macos
  on_arm do
    depends_on "sunfmin/tap/factorium-rex"
  end

  def install
    bin.install "factorium"
  end

  def caveats
    <<~EOS
      factorium starts its sessions through Rex Server (factorium-rex):
        macOS desktop: brew install --cask rex-app
        headless host: rex server install
      To use Orca instead:
        brew install sunfmin/tap/factorium-orca
        brew install --cask stablyai/orca/orca
      Engine accounts are stablehand's:
        brew install sunfmin/tap/stablehand
    EOS
  end

  test do
    assert_equal "factorium #{version}", shell_output("#{bin}/factorium --version").strip
  end
end
FORMULA
    ruby -c "$2/factorium.rb" >/dev/null
}

# push_tag: origin has $tag on HEAD. factorium's own tag step tags HEAD after
# the cut with a tag of its own making, so a tag pushed here is taken away again
# when publish ends by itself, however it ends.
push_tag() {
    head=$(git rev-parse HEAD)
    # An annotated tag's peeled line (^{}) comes after it: the last line is the commit.
    there=$(git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}" | tail -n1 | cut -f1)
    if [ -z "$there" ]; then
        trap terminated TERM
        git push --quiet origin "$head:refs/tags/$tag"
        trap give_back EXIT
    elif [ "$there" != "$head" ]; then
        echo "release: origin's $tag is on $there, not HEAD ($head)" >&2
        exit 1
    fi
}

# What the tag on origin has: `none` (no run yet, or only red or cancelled
# ones: nothing will publish it), one `asked` for that GitHub has not answered
# (it may have made the run all the same), one that is `out`, or ended `green`.
release=none

# untag: takes the tag off origin, in one call: TERM leaves 2 s for it.
untag() {
    gh api -X DELETE "repos/${REPO#https://github.com/}/git/refs/tags/$tag" >/dev/null ||
        echo "release: could not take $tag off origin" >&2
}

# give_back: publish's end by itself, once it pushed the tag. A run still out,
# or made by a dispatch that failed, is cancelled first: without the tag it
# could only fail.
give_back() {
    if [ "$release" = asked ] || [ "$release" = out ]; then
        release=none
        [ -n "$run" ] || run=$(latest_run) || run=
        if [ -n "$run" ] && [ "$run" != "$before" ]; then
            echo "release: cancelling run $run of factorium $tag" >&2
            gh run cancel "$run" -R "$TAP" >&2 || true
        fi
    fi
    untag
}

# terminated: TERM, 2 s before KILL, from [cut]'s limit or a daemon that stops.
# With its run the tag stays, and factorium waits for the version; with none, it
# would wait for nothing, so the tag goes. One only asked for counts as none:
# 2 s do not hold a look for it.
terminated() {
    trap - EXIT
    case "$release" in none | asked) untag ;; esac
    exit 143
}

# latest_run: the id of the newest run of the tap's release.yml on
# factorium $tag, or nothing.
latest_run() {
    gh run list -R "$TAP" --workflow release.yml --event workflow_dispatch --limit 50 \
        --json databaseId,displayTitle \
        --jq "[.[] | select(.displayTitle == \"factorium $tag\") | .databaseId] | max // empty"
}

# run_jobs <run>: the run's jobs, a line each: its id and how it went: `skipped`,
# `unstarted` (GitHub gave it no runner, and it ran no step), `running`, else
# the conclusion of a job that ran. A read that fails says nothing: `gh api`
# prints an HTTP error's body on stdout.
run_jobs() {
    jobs=$(gh api "repos/$TAP/actions/runs/$1/jobs" \
        --jq '.jobs[] | "\(.id) \(if .conclusion != "skipped" and (.runner_id // 0) == 0 and .steps == []
            then "unstarted" else .conclusion // "running" end)"') || return 1
    echo "$jobs"
}

# annotations <jobs>: what GitHub says of each job: the only reason there is
# for a job that never ran, which has no log.
annotations() {
    echo "$1" | while read -r job _; do
        [ -z "$job" ] || gh api "repos/$TAP/check-runs/$job/annotations" \
            --jq '.[] | "release: " + .annotation_level + ": " + .message' </dev/null || true
    done
}

# had_runner <jobs>: one of them had a runner, or ran a step.
had_runner() {
    printf '%s' "$1" | grep -Eqv ' (unstarted|skipped)$'
}

# lacked_runner <jobs>: a job never had a runner, and none that ran failed: one
# that ran is green, or was cancelled with its run's others.
lacked_runner() {
    echo "$1" | grep -q ' unstarted$' &&
        ! echo "$1" | grep -Eqv ' (unstarted|skipped|success|cancelled)$'
}

# awaits_runner <jobs>: a job waits for a runner, and none has had one.
awaits_runner() {
    echo "$1" | grep -q ' unstarted$' && ! had_runner "$1"
}

# in_time: the limit on waiting for a runner is not up.
in_time() {
    [ $(($(date +%s) - started)) -lt "$limit" ]
}

# dispatch: runs the tap's release.yml on $tag; $run is its run, the newest
# that is not $before.
dispatch() {
    release=asked run=''
    gh workflow run release.yml -R "$TAP" -f repo=factorium -f "tag=$tag" || {
        echo "release: could not dispatch release.yml on factorium $tag$lost" >&2
        exit 1
    }
    release=out
    while :; do
        found=$(latest_run) || found=
        [ -n "$found" ] && [ "$found" != "$before" ] && run=$found && break
        in_time || {
            echo "release: no release.yml run of factorium $tag in $TAP after ${limit}s$lost" >&2
            exit 1
        }
        sleep 5
    done
    echo "release: waiting for https://github.com/$TAP/actions/runs/$run"
}

case "${1:-}" in
build)
    [ $# -eq 3 ] || usage
    check_tag "$2"
    build "${2#v}" "$3"
    echo "release: built factorium ${2#v}, universal, in $3"
    exit 0
    ;;
dry)
    [ $# -eq 1 ] || usage
    build "$(cargo_version)" "$DIST"
    echo "release: dry ok (factorium $(cargo_version), universal, $DIST)"
    exit 0
    ;;
cut | publish) [ $# -eq 2 ] || usage ;;
*) usage ;;
esac
check_tag "$2"
tag=$2
version=${tag#v}

if [ "$1" = cut ]; then
    # The version, in Cargo.toml and Cargo.lock, committed: the tag goes on it,
    # and the tap's build at the tag reads it there.
    sed -i.bak "s/^version = \".*\"\$/version = \"$version\"/" Cargo.toml
    rm Cargo.toml.bak
    cargo update --quiet --workspace
    if ! git diff --quiet; then
        git commit --quiet -am "factorium $version"
    fi
    # Built here first: a tag goes out only on a commit that builds at its version.
    build "$version" "$DIST"
    echo "release: factorium $tag is committed and built"
    exit 0
fi

# EX_TEMPFAIL: the release host had no room, so factorium cuts again by itself
# and tells nobody until its `cut_room_bound` (docs/adr/0084): nothing that
# someone must mend, or that someone did, may exit so.
NO_ROOM=75
started=$(date +%s)
# How long publish waits for a runner. GitHub fails a run it gives none after
# 900s (at most 1041s from dispatch to its end, but for two of 42, 1063s and
# 1271s, 2026-12), and gave one after at most 605s: this holds two lost runs and
# the third's wait. A run that has its runner is not held to it (at most 780s
# more, its mirror among them): [cut]'s limit in factorium.toml leaves 1500s.
limit=${RELEASE_WAIT_LIMIT:-3000}
# What a wait that gives up adds to its reason: the runs a job of which got no runner.
lost=

before=$(latest_run)
push_tag
# A failing read by `gh` (GitHub answers HTTP 500 at times) is asked again: the
# run it asks about goes on regardless.
dispatch
while :; do
    state=$(gh run view "$run" -R "$TAP" --json status,conclusion --jq '.status + " " + .conclusion') ||
        state="unknown (gh run view failed)"
    case "$state" in
    "completed success") release=green && break ;;
    completed*)
        release=none code=1
        until jobs=$(run_jobs "$run"); do
            in_time || break
            sleep 5
        done
        annotations "$jobs" >&2
        # Only a failure: a run cancelled in the queue was stopped by someone.
        if [ "$state" = "completed failure" ] && lacked_runner "$jobs"; then
            lost="${lost:-; GitHub gave no runner to run} $run"
            if in_time; then
                echo "release: run $run of factorium $tag had a job that got no runner: dispatching it again" >&2
                before=$run
                dispatch
                continue
            fi
            code=$NO_ROOM
        fi
        echo "release: run $run of factorium $tag ended '$state'$lost" >&2
        gh run view "$run" -R "$TAP" --log-failed >&2 || true
        exit "$code"
        ;;
    esac
    # Past the limit only a run known to have no runner is given up: one being
    # built is near its end, and a try anew would queue again.
    if ! in_time && jobs=$(run_jobs "$run") && ! had_runner "$jobs"; then
        echo "release: run $run of factorium $tag still '$state' after ${limit}s: gh run view $run -R $TAP$lost" >&2
        # `waiting` is for someone's approval, `pending` for another run.
        case "$state" in
        queued* | in_progress*) ! awaits_runner "$jobs" || exit "$NO_ROOM" ;;
        esac
        exit 1
    fi
    sleep 15
done
echo "release: factorium $tag is published ($(($(date +%s) - started))s)"

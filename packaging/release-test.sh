#!/bin/sh
# Checks a cut without building or publishing (gate.sh runs it): factorium.toml's
# `[cut]` steps, then its `wait`, as factorium runs them. cargo, lipo, rustup,
# sleep, date and gh are faked, origin is a bare repo here.
# The step commits the version and builds, and touches neither origin nor GitHub.
# The wait dispatches the tap's workflow, waits for that run through failing
# `gh` calls, dispatches it again when GitHub never gave a job of it a runner, and fails
# with its annotations and log when it fails otherwise. It exits 75 when all it
# lacked was a runner, else 1. A tag it pushed is gone from origin when it ends by
# itself, after a run it left without a runner, or one GitHub made though its
# dispatch failed, is cancelled, and a tag origin already had on HEAD stays. Ended by TERM, it
# leaves the tag and its run, or neither.
# `release-test.sh lost` checks only the lost run's dispatch again, `term` only
# TERM, and `building` only a run being built as the limit passes (cargo's tests
# in crates/factorium/tests/scenarios/release.rs).
set -eu
case "${1-}" in "" | lost | term | building) ;; *) echo "release-test: no case '$1'" >&2; exit 2 ;; esac
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT
mkdir -p "$t/bin" "$t/repo/packaging"
cp "$here/release.sh" "$t/repo/packaging/"
printf '[workspace.package]\nversion = "0.1.0"\n' >"$t/repo/Cargo.toml"
mkdir -p "$t/repo/crates/factorium" "$t/repo/skills/factorium"
desc="Runs coding agents unattended on one machine, from filed issue to landed change"
printf '[package]\nname = "factorium"\ndescription = "%s"\n' "$desc" >"$t/repo/crates/factorium/Cargo.toml"
when="Use when a task hands work to coding agents"
printf -- '---\nname: factorium\ndescription: %s\n---\n' "$when" >"$t/repo/skills/factorium/SKILL.md"
# cargo: pkgid reads Cargo.toml's version; build leaves a binary that says it.
cat >"$t/bin/cargo" <<'EOF'
#!/bin/sh
v=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
case "$1" in
pkgid) echo "path+file:///x#factorium@$v" ;;
build)
    echo build >>"$FAKE_GH.calls"
    for a; do case "$prev" in --target) target=$a ;; esac; prev=$a; done
    mkdir -p "target/$target/release"
    printf '#!/bin/sh\necho "factorium %s"\n' "$v" >"target/$target/release/factorium"
    chmod +x "target/$target/release/factorium"
    ;;
esac
EOF
cat >"$t/bin/lipo" <<'EOF'
#!/bin/sh
case "$1" in -archs) echo "x86_64 arm64" ;; -create) cp "$4" "$3" ;; esac
EOF
printf '#!/bin/sh\n' >"$t/bin/rustup"
# Time is $FAKE_GH.clock: `date +%s` reads it and `sleep` moves it, four times as
# far as asked, so a cut waits its real limit in few polls and no time.
cat >"$t/bin/sleep" <<'EOF'
#!/bin/sh
echo $(($(cat "$FAKE_GH.clock") + 4 * $1)) >"$FAKE_GH.clock"
[ "$TERM_AT" != sleep ] || term
EOF
cat >"$t/bin/term" <<'EOF'
#!/bin/sh
echo TERM >>"$FAKE_GH.calls"
# To the script and to what runs `term`: factorium sends it to the whole session.
kill -TERM "$(cat "$FAKE_GH.pid")" "$PPID"
EOF
printf '#!/bin/sh\ncat "$FAKE_GH.clock"\n' >"$t/bin/date"
# gh: answers as GitHub does, --jq applied by jq. `workflow run` makes run
# <n+1>, which goes as the next word of $RUNS says, the last one again for
# every run after it:
#   ok       its step runs, and it ends green 413s after its dispatch
#   red      its step fails, 60s after
#   lost     GitHub gives it no runner, and fails it 1024s after
#   partly   as lost, but one job alone: another ran green, a third was skipped
#   mixed    as partly, but the job that ran failed
#   skipped  it fails with no job but a skipped one
#   stopped  someone cancels it in the queue, 60s after
#   nojobs   it fails at once, with no job
#   slow     it has a runner, and ends green 1200s after
#   queued   it never has a runner, nor ends
#   approval it waits for someone to approve it, and never has a runner
#   unanswered  as queued, and `workflow run` fails, its answer lost
# The first $VIEW_FAILS reads of a run's state, and the first $JOBS_FAILS of
# its jobs, fail with the error's body on stdout, as `gh api` does. `run cancel`
# is recorded with what origin's tag is on then; a DELETE of the tag takes it
# off origin. $TERM_AT is when the wait is sent TERM: as its tag is `pushed`, as
# its run is `dispatched`, at its first `sleep`, or as the log of its `red` run is read.
cat >"$t/bin/gh" <<'EOF'
#!/bin/sh
s=$FAKE_GH
jq=. prev=
for a; do case "$prev" in --jq) jq=$a ;; esac; prev=$a; done
# of <run>: its kind, and its status and conclusion now.
of() {
    read -r kind at <"$s.run$1"
    case $kind in
    ok) takes=413 conclusion=success ;;
    slow) takes=1200 conclusion=success ;;
    red) takes=60 conclusion=failure ;;
    lost | partly | mixed | skipped) takes=1024 conclusion=failure ;;
    stopped) takes=60 conclusion=cancelled ;;
    nojobs) takes=0 conclusion=failure ;;
    queued | approval | unanswered) takes=999999 ;;
    esac
    status=completed
    [ $(($(cat "$s.clock") - at)) -ge "$takes" ] || {
        status=queued conclusion=
        [ "$kind" != approval ] || status=waiting
    }
}
# fails <what> <times>: this read of <what> is one of its first <times>.
fails() {
    echo x >>"$s.$1"
    [ "$(wc -l <"$s.$1")" -le "$2" ] || return 1
    echo "gh: Server Error (HTTP 500)" >&2
}
# job (<id> <conclusion> <runner>)...: run $r's jobs; one with a runner ran a
# step, and one whose run goes on has no conclusion yet.
job() {
    while [ $# -gt 0 ]; do
        [ "$status" = completed ] && ended="\"$2\"" || ended=null
        case "$3" in 0 | null) steps= ;; *) steps='{"name": "Build"}' ;; esac
        echo "{\"id\": $1$r, \"conclusion\": $ended, \"runner_id\": $3, \"steps\": [$steps]}"
        shift 3
    done | jq -s '{jobs: .}'
}
case "$1 $2" in
"workflow run")
    echo "$*" >>"$s.calls"
    n=$(( $(cat "$s.n") + 1 ))
    echo "$n" >"$s.n"
    read -r kind rest <"$s.plan"
    [ -z "$rest" ] || echo "$rest" >"$s.plan"
    echo "$kind $(cat "$s.clock")" >"$s.run$n"
    [ "$TERM_AT" != dispatched ] || term
    [ "$kind" != unanswered ] || {
        echo "HTTP 502: Server Error" >&2
        exit 1
    }
    ;;
"run list") n=$(cat "$s.n"); [ "$n" = 0 ] || echo "$n" ;;
"run view")
    case "$*" in
    *--log-failed*)
        echo "the run's failed log"
        [ "$TERM_AT" != red ] || term
        exit
        ;;
    esac
    ! fails views "$VIEW_FAILS" || exit 1
    of "$3"
    echo "{\"status\": \"$status\", \"conclusion\": \"$conclusion\"}" | jq -r "$jq"
    ;;
"run cancel") echo "cancel $3 tag=$(git ls-remote "$FAKE_ORIGIN" refs/tags/v1.2.3 | cut -f1)" >>"$s.calls" ;;
"api -X")
    [ "$3 $4" = "DELETE repos/sunfmin/factorium/git/refs/tags/v1.2.3" ] || exit 1
    git -C "$FAKE_ORIGIN" update-ref -d refs/tags/v1.2.3
    echo "tag gone" >>"$s.calls"
    ;;
"api repos/sunfmin/homebrew-tap/actions/runs/"*/jobs)
    if fails jobs "$JOBS_FAILS"; then
        echo '{"message": "Server Error", "status": "500"}'
        exit 1
    fi
    r=${2%/jobs} r=${r##*/}
    of "$r"
    case $kind in
    nojobs) echo '{"jobs": []}' ;;
    lost | stopped | queued | approval) job 90 cancelled 0 ;;
    partly) job 80 success 7 81 skipped null 90 cancelled 0 ;;
    mixed) job 80 failure 7 81 skipped null 90 cancelled 0 ;;
    skipped) job 81 skipped null ;;
    *) job 90 "$conclusion" 7 ;;
    esac | jq -r "$jq"
    ;;
"api repos/sunfmin/homebrew-tap/check-runs/90"*/annotations)
    r=${2%/annotations}
    of "${r##*/90}"
    echo "[{\"annotation_level\": \"failure\", \"message\": \"why it was $kind\"}]" | jq -r "$jq"
    ;;
"api repos/sunfmin/homebrew-tap/check-runs/8"*/annotations) echo '[]' | jq -r "$jq" ;;
*) echo "the fake gh has no: $*" >&2; exit 1 ;;
esac
EOF
chmod +x "$t/bin/"*
git init -q --bare "$t/origin.git"
cat >"$t/origin.git/hooks/post-receive" <<'EOF'
#!/bin/sh
while read -r _ new _; do
    case "$new" in *[!0]*) echo "tag pushed" ;; *) echo "tag gone" ;; esac >>"$FAKE_GH.calls"
done
[ "$TERM_AT" != pushed ] || term
EOF
chmod +x "$t/origin.git/hooks/post-receive"
cd "$t/repo"
git init -q && git config user.email t@t && git config user.name t
printf 'dist/\ntarget/\n' >.gitignore
git add . && git commit -q -m one
git remote add origin "$t/origin.git"

# declared <key>: the command [cut]'s `steps` (its one) or `wait` is in factorium.toml.
declared() {
    sed -n '/^\[cut\]/,/^\[idle\]/s/^'"$1"' = \[*"\([^"]*\)"\]*$/\1/p' "$here/../factorium.toml"
}
# run_as_declared <key>: that command, as factorium runs it; its sh is the
# script by then, the pid TERM goes to.
run_as_declared() {
    PATH="$t/bin:$PATH" FACTORIUM_VERSION=v1.2.3 \
        sh -c "echo \$\$ >'$t/gh.pid'; exec $(declared "$1")" >>"$t/out" 2>&1
}
# run_cut <how its runs go> [<HTTP 500s on their state>] [<on their jobs>]
# [<when TERM comes>]: the step, then the wait, at release.sh's own limit.
run_cut() {
    rm -f "$t/gh.views" "$t/gh.jobs" "$t/gh.calls" "$t/out"
    echo "$1" >"$t/gh.plan"
    echo 1000 >"$t/gh.clock"
    export VIEW_FAILS="${2:-0}" JOBS_FAILS="${3:-0}" TERM_AT="${4:-}"
    run_as_declared steps || fail "the step fails"
    [ "$(sort -u "$t/gh.calls")" = build ] || fail "the step did more than build: '$(cat "$t/gh.calls")'"
    run_as_declared wait
}
# exits <code> <how its runs go>: the cut ends with that code: 75 has factorium
# cut again by itself, telling nobody for a day; 1 says something is wrong.
exits() {
    got=0
    run_cut "$2" || got=$?
    [ "$got" -eq "$1" ] || fail "a cut whose runs go '$2' exits $got, not $1"
}
# called <n> <pattern> <what>: the cut made <n> calls that match.
called() {
    found=$(grep -Ec "$2" "$t/gh.calls") || true
    [ "$found" -eq "$1" ] || fail "$3: $found, not $1"
}
fail() { echo "release-test: $*" >&2; cat "$t/out" >&2; exit 1; }
# cancelled_first <what>: the cut ended by cancelling its newest run, <what>,
# while its tag was there, then taking the tag away.
cancelled_first() {
    [ "$(tail -n2 "$t/gh.calls" | sed 's/tag=[0-9a-f]\{40\}$/tagged/')" = "cancel $(cat "$t/gh.n") tagged
tag gone" ] || fail "$1 was not cancelled before the tag went: '$(cat "$t/gh.calls")'"
}
tagged() { git ls-remote "$t/origin.git" refs/tags/v1.2.3 | cut -f1; }
# A run GitHub never gave a runner is dispatched again on the same tag and
# build, though the first reads of its jobs answer an error's body.
lost() {
    for jobs_fail in 0 2; do
        run_cut "lost ok" 0 "$jobs_fail" || fail "a lost run, then a green one, fail the cut ($jobs_fail failed reads of the jobs)"
        called 2 '^workflow run .* -f tag=v1.2.3$' "dispatches after a lost run"
        called 2 '^build$' "slices built"
        called 1 '^tag pushed$' "pushes of the tag"
        called 0 '^cancel' "cancels of runs that had ended"
        grep -q "why it was lost" "$t/out" || fail "the cut does not say why it dispatched again"
        [ -z "$(tagged)" ] || fail "the tag of a cut that dispatched again is still on origin"
    done
    # So is one with a job that got no runner beside jobs that ran green.
    run_cut "partly ok" || fail "a run one job of which got no runner, then a green one, fail the cut"
    called 2 '^workflow run .* -f tag=v1.2.3$' "dispatches after a run one job of which got no runner"
    grep -q "why it was partly" "$t/out" || fail "the cut does not say why it dispatched again"
    [ -z "$(tagged)" ] || fail "the tag of a cut that dispatched again is still on origin"
}

# TERM, which a wait past [cut]'s limit or of a daemon that stops gets 2 s before
# KILL: one whose run is out leaves it and the tag, with no call more; one that
# has no run yet, or whose run ended red, takes the tag back, in one call.
term() {
    for at in pushed dispatched sleep red; do
        goes=queued
        [ "$at" != red ] || goes=red
        ! run_cut "$goes" 0 0 "$at" || fail "a wait ended by TERM ($at) passes"
        after=$(sed '1,/^TERM$/d' "$t/gh.calls")
        case "$at" in
        sleep)
            [ -z "$after" ] || fail "TERM while the run is out did: '$after'"
            [ -n "$(tagged)" ] || fail "TERM while the run is out took its tag"
            git push -q origin :refs/tags/v1.2.3
            ;;
        *)
            [ "$after" = "tag gone" ] || fail "TERM with no run out ($at) did: '$after'"
            [ -z "$(tagged)" ] || fail "TERM with no run out ($at) left its tag"
            ;;
        esac
    done
}

# Two lost runs and a green one are within the limit; and a run that has a
# runner as the limit passes is waited for, not cancelled.
building() {
    run_cut "lost lost ok" || fail "two lost runs, then a green one, fail the cut"
    run_cut "lost lost slow" || fail "a run being built as the limit passes fails the cut"
    [ $(($(cat "$t/gh.clock") - 1000)) -gt 3000 ] || fail "the slow run ended before the limit: it proves nothing"
    called 3 '^workflow run' "dispatches of two lost runs and a slow one"
    called 0 '^cancel' "cancels of a run being built"
}

export FAKE_GH="$t/gh" FAKE_ORIGIN="$t/origin.git"
echo 0 >"$t/gh.n"
if [ -n "${1-}" ]; then
    "$1"
    echo "release-test $1: ok"
    exit
fi
run_cut ok || fail "a run that succeeds fails the cut"
grep -qx "workflow run release.yml -R sunfmin/homebrew-tap -f repo=factorium -f tag=v1.2.3" "$t/gh.calls" \
    || fail "the cut ran '$(cat "$t/gh.calls")'"
[ "$(git log -1 --format=%s)" = "factorium 1.2.3" ] || fail "the cut did not commit the version"
grep -q '^version = "1.2.3"$' Cargo.toml || fail "Cargo.toml does not say 1.2.3"
grep -q 'url "@URL@"' dist/factorium.rb && grep -q 'sha256 "@SHA256@"' dist/factorium.rb \
    || fail "the formula has no @URL@ and @SHA256@ for the tap"
! grep -q 'depends_on arch' dist/factorium.rb || fail "the formula still holds to one arch"
awk '/^[[:space:]]*on_arm do$/,/^[[:space:]]*end$/' dist/factorium.rb \
    | grep -q 'depends_on "sunfmin/tap/factorium-rex"' \
    || fail "the formula does not depend on sunfmin/tap/factorium-rex inside on_arm"
caveats=$(awk '/^[[:space:]]*def caveats$/,/^[[:space:]]*end$/' dist/factorium.rb)
printf '%s\n' "$caveats" | grep -q 'brew install --cask rex-app' \
    || fail "caveats do not mention brew install --cask rex-app"
printf '%s\n' "$caveats" | grep -q 'rex server install' \
    || fail "caveats do not mention rex server install"
! printf '%s\n' "$caveats" | grep -q 'starts its sessions through Orca' \
    || fail "caveats still present Orca as the default session backend"
[ -z "$(tagged)" ] || fail "the tag the cut pushed is still on origin"
[ -z "$(git tag)" ] || fail "the cut left a tag here: factorium's own tag step would fail"

# A run whose step failed, whatever another job lacked, one someone cancelled in
# the queue, and one with no job, or none but a skipped one, fail the cut at once.
for kind in red mixed stopped nojobs skipped; do
    exits 1 "$kind ok"
    called 1 '^workflow run' "dispatches after a run that is $kind"
    called 0 '^cancel' "cancels of a run that had ended"
    case "$kind" in nojobs | skipped) ;; *) false ;; esac || grep -q "why it was $kind" "$t/out" || fail "the annotations of a run that is $kind are not printed"
    grep -q "the run's failed log" "$t/out" || fail "a failed run's log is not printed"
    [ -z "$(tagged)" ] || fail "the tag of a failed cut is still on origin"
done

lost
term
building

# Runs never given a runner: the cut gives up inside [cut]'s limit, names the
# lost ones, and cancels the one still queued before the tag goes.
exits 75 lost
limit=$(sed -n '/^\[cut\]/,/^\[idle\]/s/^limit = //p' "$here/../factorium.toml")
[ $(($(cat "$t/gh.clock") - 1000)) -lt "$limit" ] || fail "the cut gave up after [cut]'s limit, ${limit}s"
n=$(cat "$t/gh.n")
called 3 '^workflow run' "dispatches inside the limit"
grep -q "run $n of .* still 'queued '.*; GitHub gave no runner to run $((n - 2)) $((n - 1))\$" "$t/out" \
    || fail "the cut does not name the run that got no runner"
cancelled_first "the queued run"

# GitHub answering HTTP 500 while the run goes on ends nothing.
run_cut ok 2 || fail "two HTTP 500s from gh run view fail the cut"
! grep -q '^cancel' "$t/gh.calls" || fail "the cut cancelled a run that succeeded"

# A run still queued at the limit is cancelled while its tag is there, then
# the tag goes.
exits 75 queued
grep -q "still 'queued '" "$t/out" || fail "the cut does not say the run is still queued"
grep -Eq "^cancel [0-9]+ tag=[0-9a-f]{40}$" "$t/gh.calls" \
    || fail "the run was not cancelled before the tag went: '$(cat "$t/gh.calls")'"
[ -z "$(tagged)" ] || fail "the tag of a cut past its limit is still on origin"

# So does one that lacked a runner and ends past the limit, a job of it green.
exits 75 "lost lost partly"
called 0 '^cancel' "cancels of a run that had ended"
[ -z "$(tagged)" ] || fail "the tag of a cut with no runner is still on origin"

# The last run decides: one that ran and failed, before the limit or past it, or
# that someone cancelled, is no want of a runner, whatever the runs before lacked.
for goes in "lost red" "lost mixed" "lost stopped" "lost lost mixed"; do
    exits 1 "$goes"
    called "$(echo "$goes" | wc -w)" '^workflow run' "dispatches up to the last ($goes)"
done
# Nor is one that waits for a person as the limit passes.
exits 1 approval
cancelled_first "the run that waits for approval"

# A dispatch that fails though GitHub made its run, the first or one after a
# lost run, fails the cut, which cancels that run before the tag goes.
for goes in unanswered "lost unanswered"; do
    exits 1 "$goes"
    called "$(echo "$goes" | wc -w)" '^workflow run' "dispatches up to the one that failed ($goes)"
    cancelled_first "the run of a dispatch that failed ($goes)"
done

# factorium's tag step, after the cut: it tags HEAD and pushes the tag. Then a
# cut run again finds it there, and leaves it.
git tag -a v1.2.3 -m v1.2.3
git push -q origin refs/tags/v1.2.3
git tag -d v1.2.3 >/dev/null
run_cut ok || fail "a tag origin has on HEAD fails the cut"
[ -n "$(tagged)" ] || fail "the cut took away a tag it did not push"

git commit -q --allow-empty -m two
if run_cut ok; then fail "a tag origin has on another commit passes the cut"; fi
grep -q "not HEAD" "$t/out" || fail "the cut does not say the tag is on another commit"

# The formula's desc is crates/factorium's description, and it is marked a
# tool for agents while the repo holds its skill, its first lines inside the
# class, then says when, the skill's description.
grep -qx "  desc \"$desc\"" dist/factorium.rb || fail "the formula's desc is not Cargo.toml's description"
[ "$(sed -n 2,3p dist/factorium.rb)" = "  # audience: agent
  # agent-when: $when" ] || fail "the formula does not begin with its agent lines: $(sed -n 2,3p dist/factorium.rb)"
# A skill whose description does not begin "Use when" is refused by the dry run.
sed -i.bak "s/^description: Use when/description: Handy when/" skills/factorium/SKILL.md
if PATH="$t/bin:$PATH" packaging/release.sh dry >"$t/out" 2>&1; then
    fail "the dry run takes a skill description not beginning 'Use when'"
fi
grep -q "does not begin 'Use when'" "$t/out" || fail "the dry run does not say why the skill's description is refused"
mv skills/factorium/SKILL.md.bak skills/factorium/SKILL.md
git rm -q -r skills
PATH="$t/bin:$PATH" packaging/release.sh dry >"$t/out" 2>&1 || fail "a dry run without the skill fails"
! grep -q '# a' dist/factorium.rb || fail "a formula without the skill is marked for agents"
# A desc against the standard is refused by the dry run.
long=$(printf 'Runs %080d' 0)
for bad in "" "The x binary: parses a command" "factorium runs agents" "Runs agents." "$long"; do
    sed -i.bak "s/^description = .*/description = \"$bad\"/" crates/factorium/Cargo.toml
    if PATH="$t/bin:$PATH" packaging/release.sh dry >"$t/out" 2>&1; then
        fail "the dry run takes the desc '$bad'"
    fi
    grep -q "release: the desc '$bad'" "$t/out" || fail "the dry run does not say why '$bad' is refused"
done

# The tap's build at a tag Cargo.toml does not say fails.
if PATH="$t/bin:$PATH" packaging/release.sh build v9.9.9 "$t/o" >"$t/out" 2>&1; then
    fail "a build at a version Cargo.toml does not say passes"
fi
for bad in 1.2.3 v1.2 v1.2.3.4 v1..2 v1.2.x; do
    if PATH="$t/bin:$PATH" packaging/release.sh build "$bad" "$t/o" >"$t/out" 2>&1; then
        fail "build takes the tag '$bad'"
    fi
done
echo "release-test: ok"

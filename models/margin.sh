#!/bin/sh
# `truefit model`, each model held to its recorded states: prints
# truefit's report, and fails as truefit does (a timeout among it), or,
# when every model passed, naming each whose distinct states grew past
# half again its record in models/margin.json, or that has none. A model
# whose states grew is slower on every host, and one past half its limit
# on an idle host times out on a loaded one, as HeavyQueue's did, one
# after another: shrink its bounds (a constant, a constraint, a view)
# before its gate goes red on a timeout. The states, not the seconds, are
# judged: the seconds follow the host's load (line-live took 9.5s at one
# gate and 32.8s at the next, the same 35538 states), the states only the
# model and its bounds. A model past half its limit is named on stderr,
# without failing.
#
#   models/margin.sh [<name>...]
#   models/margin.sh --record [<name>...]
#   models/margin.sh --landing
#   models/margin.sh --names
#
# With no name, every model truefit.toml declares; with names, those (one
# `truefit model <name>` each).
#
# --record writes each passing model's states into models/margin.json,
# keeping the others' records, and refuses a model past half its limit:
# record on an idle host, after shrinking its bounds or deciding that its
# growth is meant. Commit the record with the change that grew the model.
#
# --landing judges the models whose spec or config the landing changes:
# the files a landing's merge (HEAD, a merge) changes from its first
# parent, else those HEAD changes since its merge base with origin/proving.
# It runs no model when the landing changes none, so the fast gate holds a
# model to its record at the landing that grows it, and costs the others
# nothing.
#
# --names runs no model: it fails naming each model truefit.toml declares
# that models/margin.json does not record, so the fast gate holds a new
# model's record at its landing, not the slow gate at the promotion.
set -eu
cd "$(dirname "$0")/.."
record=models/margin.json

recorded=$(cat "$record" 2>/dev/null || echo "{}")

# Each model truefit.toml declares, a line each: its name, spec and config.
declared() {
  awk -F'"' '/^\[/ { if (m) print n, s, c; m = 0 }
    /^\[\[model\]\]/ { m = 1; n = s = c = ""; next }
    m && /^name *=/ { n = $2 } m && /^spec *=/ { s = $2 } m && /^config *=/ { c = $2 }
    END { if (m) print n, s, c }' truefit.toml
}

mode=check
case "${1:-}" in
  --record) mode=record; shift ;;
  --names)
    missing=$(declared | while read -r name _; do echo "$name"; done |
      jq -Rr --argjson rec "$recorded" 'select($rec[.] == null)')
    if [ -n "$missing" ]; then
      printf 'models/margin.sh: declared in truefit.toml, no record in models/margin.json; run models/margin.sh --record <name> on an idle host (shrink its bounds first if it takes past half its limit) and commit models/margin.json:\n%s\n' "$missing" >&2
      exit 1
    fi
    exit 0 ;;
  --landing)
    if git rev-parse -q --verify HEAD^2 >/dev/null; then base=HEAD^1
    else base=$(git merge-base HEAD origin/proving); fi
    changed=$(git diff --name-only "$base" HEAD)
    set --
    for name in $(declared | while read -r name spec config; do
      if printf '%s\n' "$changed" | grep -qxF -e "$spec" -e "${config:-$spec}"; then echo "$name"; fi
    done); do set -- "$@" "$name"; done
    if [ $# = 0 ]; then
      echo "models/margin.sh: the landing changes no model's spec or config; none run" >&2
      exit 0
    fi ;;
esac

# One report per run: `truefit model` reports `models`; one model, `model`.
reports=
run() {
  status=0
  report=$(truefit model "$@") || status=$?
  printf '%s\n' "$report"
  [ "$status" = 0 ] || exit "$status"
  reports="$reports$report"
}
if [ $# = 0 ]; then run; else for name; do run "$name"; done; fi

passed=$(printf '%s' "$reports" | jq -cs '
  [.[] | .models[]?, .model? | select(. != null)
   | select(.result == "passes")
   | {name, states, seconds, limit}]')
slow=$(printf '%s' "$passed" | jq -r '.[]
  | select(.seconds * 2 > .limit)
  | "\(.name): \(.seconds)s of its \(.limit)s"')

if [ "$mode" = record ]; then
  if [ -n "$slow" ]; then
    printf 'models/margin.sh: past half its limit, not recorded; record on an idle host, or shrink its bounds:\n%s\n' "$slow" >&2
    exit 1
  fi
  printf %s "$recorded" | jq -S --argjson passed "$passed" \
    '. + ($passed | map({(.name): .states}) | add // {})' >"$record.tmp"
  mv "$record.tmp" "$record"
  exit 0
fi

if [ -n "$slow" ]; then
  printf 'models/margin.sh: past half its limit at load %s, not failing (its states are judged):\n%s\n' \
    "$(sysctl -n vm.loadavg 2>/dev/null || cat /proc/loadavg 2>/dev/null || echo '?')" "$slow" >&2
fi

grown=$(jq -nr --argjson passed "$passed" --argjson rec "$recorded" '$passed[]
  | if $rec[.name] == null then "\(.name): \(.states) states, none recorded"
    elif .states * 2 > $rec[.name] * 3
    then "\(.name): \(.states) states, past half again its record of \($rec[.name])"
    else empty end')
if [ -n "$grown" ]; then
  printf 'models/margin.sh: states grew past the record; shrink its bounds, or, if the growth is meant, run models/margin.sh --record <name> on an idle host:\n%s\n' "$grown" >&2
  exit 1
fi

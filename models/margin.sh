#!/bin/sh
# `truefit model`, held to half of each model's limit: prints truefit's
# report, and fails as truefit does, or, when every model passed, naming
# each that took over half its limit. A model past half on an idle host
# times out on a loaded one, as HeavyQueue's did, one after another:
# shrink its bounds (a constant, a constraint, a view) then, before its
# gate goes red on a timeout.
#
#   models/margin.sh [<truefit model's arguments>]
set -eu
cd "$(dirname "$0")/.."

status=0
report=$(truefit model "$@") || status=$?
printf '%s\n' "$report"
[ "$status" = 0 ] || exit "$status"

# `truefit model` reports `models`; one model under `--config`, `model`.
over=$(printf '%s' "$report" | jq -r '
  [.models[]?, .model? | select(. != null)][]
  | select(.result == "passes" and .seconds * 2 > .limit)
  | "\(.name): \(.seconds)s of its \(.limit)s"')
if [ -n "$over" ]; then
  printf 'models/margin.sh: past half its limit; shrink its bounds:\n%s\n' "$over" >&2
  exit 1
fi

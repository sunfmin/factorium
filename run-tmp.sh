# Sourced at the start of a gate or idle run. Its children (including
# nextest processes sharing a template) all use the run's directory.
tmp_parent=${TMPDIR:-/tmp}
tmp=$(mktemp -d "${tmp_parent%/}/factorium.XXXXXX") || exit 1
trap 'rm -rf -- "$tmp"' EXIT
export TMPDIR="$tmp"

# gate.sh and checks.sh add their parallel jobs here.
pids=""
abort() {
    for p in $pids; do kill "$p" 2>/dev/null || true; done
    exit 130
}
trap abort HUP INT TERM

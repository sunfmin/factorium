# Sourced at the start of a gate or idle run. All nextest processes
# sharing a template use the run's directory.
tmp_parent=${TMPDIR:-/tmp}
tmp=$(mktemp -d "${tmp_parent%/}/factorium.XXXXXX") || exit 1
trap 'rm -rf -- "$tmp"' EXIT
export TMPDIR="$tmp"

# A shared sccache server keeps the TMPDIR of the client that started it.
# Give that client the outer parent even when checks.sh runs inside gate.sh.
# Cargo's RUSTC_WRAPPER (including an empty one) overrides its config.
if [ "${RUSTC_WRAPPER+x}" = x ]; then
    wrapper=$RUSTC_WRAPPER
elif wrapper=$(cargo -Z unstable-options config get build.rustc-wrapper --format json-value 2>/dev/null); then
    wrapper=$(printf '%s\n' "$wrapper" | jq -r .) || exit 1
fi
case "${wrapper##*/}" in
    sccache|rustc-sccache)
        export FACTORIUM_CACHE_TMPDIR="$tmp_parent" FACTORIUM_CACHE_WRAPPER="$wrapper"
        export RUSTC_WRAPPER="$PWD/cache-rustc.sh"
        ;;
esac

# gate.sh and checks.sh add their parallel jobs here.
pids=""
abort() {
    for p in $pids; do kill "$p" 2>/dev/null || true; done
    exit 130
}
trap abort HUP INT TERM

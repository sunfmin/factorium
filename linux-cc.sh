#!/bin/sh
# The C compiler for x86_64-unknown-linux-gnu off Linux, for checks.sh's Linux
# clippy (docs/adr/0038): zig's cc, at the one version pinned here. cc-rs
# adds `--target=x86_64-unknown-linux-gnu`, a triple zig rejects; it is
# dropped for zig's own `-target`.
set -eu
zig_pin=0.17.1
zig_bin=zig
have=$(zig version 2>/dev/null || true)
if [ "$have" != "$zig_pin" ] && [ -x "${HOME:-}/.local/share/mise/shims/zig" ]; then
    mise_have=$("$HOME/.local/share/mise/shims/zig" version 2>/dev/null || true)
    if [ "$mise_have" = "$zig_pin" ]; then
        zig_bin="$HOME/.local/share/mise/shims/zig"
        have=$mise_have
    fi
fi
if [ "$have" != "$zig_pin" ]; then
    echo "linux-cc.sh: zig $zig_pin is needed on the PATH, found ${have:-none}; install it with: mise use -g zig@$zig_pin" >&2
    exit 1
fi
for a; do
    shift
    case "$a" in --target=*) ;; *) set -- "$@" "$a" ;; esac
done
exec "$zig_bin" cc -target x86_64-linux-gnu "$@"

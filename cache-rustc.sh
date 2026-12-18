#!/bin/sh
# run-tmp.sh gives Cargo's sccache client a durable TMPDIR across run cleanup.
TMPDIR="${FACTORIUM_CACHE_TMPDIR:-/tmp}" exec "$FACTORIUM_CACHE_WRAPPER" "$@"

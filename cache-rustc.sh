#!/bin/sh
# run-tmp.sh leaves the cache's parent in place when it removes the fixtures.
TMPDIR="$FACTORIUM_CACHE_TMPDIR" exec "$FACTORIUM_CACHE_WRAPPER" "$@"

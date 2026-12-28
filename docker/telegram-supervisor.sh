#!/bin/sh
set -eu
# Alpine ash supports pipefail, but some host /bin/sh versions lack it.
if (set -o pipefail) 2>/dev/null; then
    set -o pipefail
fi

# The launcher execs this supervisor with only the two app credentials.
child=
stopping=
finish() {
    status=0
    wait "$child" || status=$?
    if [ "$status" -ne 0 ]; then
        echo 'Telegram Bot API stopped. Check the listener address, writable state and download mounts, and vault app credentials.' >&2
    fi
    exit "$status"
}
stop() {
    stopping=1
    if [ -n "$child" ]; then
        trap '' TERM INT
        if ! kill -TERM "$child"; then
            if kill -0 "$child" 2>/dev/null; then
                echo "Failed to send TERM to Telegram Bot API (PID $child). Waiting for it to exit." >&2
            else
                # The child may have exited before TERM. wait still has its status.
                echo "Failed to send TERM to Telegram Bot API (PID $child). It may have already exited." >&2
            fi
        fi
        finish
    fi
}
trap stop TERM INT
"$@" </dev/null >/dev/null 2>&1 &
child=$!
if [ -n "$stopping" ]; then stop; fi
finish

#!/bin/sh
# The launcher execs this supervisor with only the two app credentials.
child=
stopping=
finish() {
    wait "$child"
    status=$?
    if [ "$status" -ne 0 ]; then
        echo 'Telegram Bot API stopped. Check the listener address, writable state and download mounts, and vault app credentials.' >&2
    fi
    exit "$status"
}
stop() {
    stopping=1
    if [ -n "$child" ]; then
        trap '' TERM INT
        kill -TERM "$child" 2>/dev/null || :
        finish
    fi
}
trap stop TERM INT
"$@" </dev/null >/dev/null 2>&1 &
child=$!
if [ -n "$stopping" ]; then stop; fi
finish

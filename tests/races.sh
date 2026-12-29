#!/bin/sh
# What two copies of the application do at the same moment, on one database:
#
#   ./tests/races.sh sqlite|postgres|mysql|mariadb [words of a scenario ...]
#
# It prepares the example site (e2e/serve.sh prepare), starts two copies of it on 127.0.0.1:8981
# and 8982, runs tests/races.py against both, and stops the two it started. Everything it makes is
# in e2e/.run and in the database otp_e2e, which it empties.
set -eu
unset CDPATH
cd "$(dirname "$0")/.."
database="${1:?usage: ./tests/races.sh sqlite|postgres|mysql|mariadb [words of a scenario ...]}"
shift
for port in 8981 8982; do
    if [ -n "$(lsof -nP -iTCP:$port -sTCP:LISTEN -t 2>/dev/null || true)" ]; then
        echo "Something listens on 127.0.0.1:$port already. This test starts its own copies there: stop that first." >&2
        exit 1
    fi
done
# The test accounts' password: it exists only in the throwaway database.
E2E_PASSWORD=$(sed -n "s/^export const PASSWORD = '\(.*\)';$/\1/p" playwright.config.ts)
export E2E_PASSWORD
E2E_DATABASE="$database" E2E_CROWD=130 ./e2e/serve.sh prepare > target/races-prepare.log 2>&1 || {
    cat target/races-prepare.log >&2
    exit 1
}
pids=
stop() {
    for pid in $pids; do
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    pids=
}
trap stop EXIT
trap 'exit 130' INT TERM
for port in 8981 8982; do
    ./e2e/serve.sh copy "$port" > "target/races-$port.log" 2>&1 &
    pids="$pids $!"
done
# Nothing is asked of a port before the process this script started listens there: whatever else did
# would be sent the test accounts' password.
port=8981
for pid in $pids; do
    tries=0
    until [ "$(lsof -nP -iTCP:$port -sTCP:LISTEN -t 2>/dev/null | sort -u)" = "$pid" ]; do
        tries=$((tries + 1))
        if [ "$tries" -gt 120 ] || ! kill -0 "$pid" 2>/dev/null; then
            echo "The copy on $port didn't start on $database. Its log is target/races-$port.log." >&2
            exit 1
        fi
        sleep 0.5
    done
    port=$((port + 1))
done
status=0
python3 -I tests/races.py "$database" "$@" || status=$?
# An answer that was an error is one the log explains. But for one: the framework counts a sign-in in its cache table,
# where MySQL may end one of two that count the same thing at once. That one is refused, and nobody is let in by it. And
# but for the one line the last round is about.
if grep -hE ' ERROR ' target/races-8981.log target/races-8982.log |
    grep -vE 'Deadlock found.*SQL: insert ignore into `cache`|the address of 1 of its people isn.t noted'; then
    echo "The copies logged the errors above on $database." >&2
    status=1
fi
exit "$status"

#!/bin/sh
# Everything, in one command: ./test-all.sh
# It stops at the first failure and exits with that step's status.
#
# ./test-all.sh --quick runs the part that needs no Docker and no browser, in a few minutes: the
# lock file, format, lint, the Rust tests on SQLite, two copies of the example site racing on
# SQLite, and what the crate would publish. It is the check before a push; the whole script is the
# check before a release.
#
# ./test-all.sh --part <part> runs one of the parts the whole is in, for where a run may take only so
# long: rust, postgres, mysql, mysql80, mariadb and browsers. postgres, mysql and mariadb are the Rust tests and the
# races on that server, mysql80 is the Rust tests on the oldest MySQL, and rust is what else isn't a browser's. It is the
# whole only when every one has passed on one commit, which is what the last line of each names. `parts_of` below says which
# step is in which, and `servers_of` which servers a part asks for. On GitHub each is a job of its own.
#
# The whole script then checks the package and the example site with the oldest Rust that Cargo.toml promises
# (tests/oldest-rust.sh), which has to be installed: without it the script stops and says how.
#
# It runs the Rust tests and the races on PostgreSQL, MySQL and MariaDB, the
# Rust tests on PostgreSQL 11 too, which knows less of what a migration and a change ask, and on
# MySQL 8.0.19 and MariaDB 10.6, the oldest the framework runs on, and the browser tests in Chromium, Firefox and
# WebKit.
#
# What it uses, and what it starts and removes:
# - The servers of tests/databases.yml, the Compose project `otp-tests`: PostgreSQL on 54981 and 11
#   on 54982, MySQL on 33981 and 8.0.19 on 33984, MariaDB on 33982 and 10.6 on 33983, on this machine's own address. They
#   have to be running: this script says how to start them, and never starts, stops or removes one. On them it makes and drops
#   only its own databases: otp_tests, otp_e2e, and the copies of the first that the framework makes
#   for tests running at once.
# - The example site on 127.0.0.1:8981 and 8982, which tests/races.sh and the browser tests start
#   and stop.
# - One run at a time: a second one would drop the first one's databases under it.
set -eu
# A shell that sets this would send `cd` to another folder of the same name.
unset CDPATH
# Nothing a shell exported under these names plays a part.
unset E2E_DATABASE E2E_DATABASE_URL E2E_CROWD OTP_TEST_DATABASE_URL
cd "$(dirname "$0")"
# Every script is read to its end before anything runs. On a Mac, sh ends with 0 when a mistake in the writing stops a
# script that has set a trap, and that would look like a run that passed.
for script in test-all.sh tests/*.sh; do sh -n "$script"; done
# Each of them is run with --part, and together they are the whole.
PARTS='rust postgres mysql mysql80 mariadb browsers'
usage() {
    echo "usage: ./test-all.sh [--quick | --part $(printf '%s' "$PARTS" | tr ' ' '|')]" >&2
    exit 2
}
quick=
part=
case "${1:-}" in
    '') ;;
    --quick) quick=1 ;;
    --part)
        [ "$#" -eq 2 ] || usage
        for known in $PARTS; do
            if [ "$2" = "$known" ]; then part=$2; fi
        done
        [ -n "$part" ] || usage
        ;;
    *) usage ;;
esac

# The parts a step is run in, by its name. A step that isn't here would be missed by every part, so
# it stops the script, whichever way it is run: tests/parts.sh.
parts_of() {
    case "$1" in
        "The start script takes a server's name and no address" | \
            "The lock file holds one version of the framework") echo "$PARTS" ;;
        "The servers: PostgreSQL, MySQL and MariaDB") echo "rust postgres mysql mysql80 mariadb" ;;
        "Rust tests on postgres" | "Two copies at the same moment, on postgres") echo postgres ;;
        "Rust tests on mysql" | "Two copies at the same moment, on mysql") echo mysql ;;
        "Rust tests on mariadb" | "Two copies at the same moment, on mariadb") echo mariadb ;;
        "Rust tests on MySQL 8.0.19") echo mysql80 ;;
        # On SQLite, and on the servers that have no part of their own.
        "Rust: format, lint" | \
            "The oldest Rust that Cargo.toml promises" | \
            "Rust tests on "* | \
            "Two copies at the same moment, on "* | \
            "What the crate would publish") echo rust ;;
        "Browser tests in Chromium, Firefox and WebKit") echo browsers ;;
    esac
}
# The servers of tests/databases.yml that a part asks for. The whole asks for all of them.
servers_of() {
    case "$1" in
        rust) echo "postgres11 mariadb106" ;;
        postgres | mysql | mysql80 | mariadb) echo "$1" ;;
        # The browser tests run on SQLite.
        browsers) ;;
        '') echo "postgres postgres11 mysql mysql80 mariadb mariadb106" ;;
    esac
}
in_a_part() {
    if [ -z "$(parts_of "$1")" ]; then
        echo "The step \"$1\" is in no part, so ./test-all.sh --part would never run it. Say in parts_of, in test-all.sh, which part runs it." >&2
        exit 1
    fi
}
# Begins a step. What it runs stands behind `here`, which says whether the step is run this time.
step() {
    in_a_part "$1"
    now=
    for its in $(parts_of "$1"); do
        if [ "${part:-$its}" = "$its" ]; then now=1; fi
    done
    if [ -n "$now" ]; then printf '\n== %s\n' "$1"; fi
}
here() { [ -n "$now" ]; }

# Asked of every step before the first, and not of the last one after most of an hour.
sed -n 's/^ *step "\(.*\)"$/\1/p' test-all.sh | while IFS= read -r name; do in_a_part "$name"; done

# What is tested, for a part's word: the commit it began on.
commit=$(git rev-parse --short HEAD 2>/dev/null || echo unknown)
if [ -n "$(git status --porcelain 2>/dev/null)" ]; then commit="$commit and what isn't committed"; fi

step "The start script takes a server's name and no address"
for asked in 'postgres://postgres@127.0.0.1:54981/otp_e2e' 'sqlite ' 'POSTGRES' '/otp_e2e'; do
    if said=$(E2E_DATABASE="$asked" ./e2e/serve.sh prepare 2>&1); then
        echo "e2e/serve.sh ran with E2E_DATABASE=$asked" >&2
        exit 1
    fi
    case "$said" in
        "E2E_DATABASE is one of sqlite, postgres, mysql or mariadb"*) ;;
        *)
            echo "e2e/serve.sh was not stopped by its own rule for E2E_DATABASE=$asked: $said" >&2
            exit 1
            ;;
    esac
done

step "The lock file holds one version of the framework"
# Spatie's crates take any Laravel Rust from 0.3 up, and the admin takes 0.7. A lock file can hold
# another one beside 0.7, and nothing compiles then.
versions=$(awk '/^name = "laravel-rust"$/ { getline; print }' Cargo.lock)
if [ "$versions" != 'version = "0.7.0"' ]; then
    echo "Cargo.lock holds these versions of laravel-rust: $versions" >&2
    echo "It has to hold 0.7.0 and no other: cargo update -p laravel-rust@<the other> --precise 0.7.0" >&2
    exit 1
fi
./tests/parts.sh

step "Rust: format, lint"
if here; then
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
fi

# Where the tests write down what they leave out on a database: `left_out` in tests/common/mod.rs.
mkdir -p target
OTP_TEST_LEFT_OUT=$PWD/target/left-out
export OTP_TEST_LEFT_OUT
: >"$OTP_TEST_LEFT_OUT"
# It is said in a run's last lines, and fails nothing.
say_left_out() {
    [ -s "$OTP_TEST_LEFT_OUT" ] || return 0
    printf '\nTests that passed left something out, %s times:\n' "$(grep -c '' "$OTP_TEST_LEFT_OUT")"
    sort "$OTP_TEST_LEFT_OUT"
}

step "Rust tests on SQLite"
if here; then cargo test --workspace --locked; fi

step "Two copies at the same moment, on SQLite"
if here; then ./tests/races.sh sqlite; fi

# The crate as it would be published.
packed_crate() {
    step "What the crate would publish"
    here || return 0
    # `--offline`: the list needs nothing from a registry, and asking one would tell it this crate's
    # name before it is published.
    packed=$(cargo package --list --allow-dirty --offline)
    # Only what git keeps is published. Cargo writes the first three itself.
    while IFS= read -r file; do
        case "$file" in .cargo_vcs_info.json | Cargo.toml.orig | Cargo.lock) continue ;; esac
        if ! git ls-files --error-unmatch -- "$file" >/dev/null 2>&1; then
            echo "The crate would publish $file, which git doesn't keep." >&2
            exit 1
        fi
    done <<LIST
$packed
LIST
    # Everything the build reads goes out: the sources, and the migration the crate carries.
    git ls-files -- src database/migrations build.rs | while IFS= read -r file; do
        if ! printf '%s\n' "$packed" | grep -qxF -- "$file"; then
            echo "The crate would be published without $file." >&2
            exit 1
        fi
    done
    # Cargo packs and builds the crate alone only once the admin it names is on a registry at the
    # version it names. Until then the two checks above stand for it.
}
packed_crate

if [ -n "$quick" ]; then
    say_left_out
    printf '\nQuick: the three database servers and the browser tests were not run.\n'
    exit 0
fi

step "The oldest Rust that Cargo.toml promises"
# Before the long part: a machine that doesn't have it is told so at once.
if here; then ./tests/oldest-rust.sh; fi

servers=$(servers_of "$part")

step "The servers: PostgreSQL, MySQL and MariaDB"
if here && ! docker info >/dev/null 2>&1; then
    echo "Docker isn't running, and the rest needs it. Start Docker and run this again." >&2
    exit 1
fi
# Where a server listens in its container, and where on this machine: tests/databases.yml.
ports_of() {
    case "$1" in
        postgres) echo "5432 54981" ;;
        postgres11) echo "5432 54982" ;;
        mysql) echo "3306 33981" ;;
        mysql80) echo "3306 33984" ;;
        mariadb) echo "3306 33982" ;;
        mariadb106) echo "3306 33983" ;;
    esac
}
for server in $servers; do
    set -- "$server" $(ports_of "$server")
    state=$(docker inspect --format '{{.State.Status}} {{if .State.Health}}{{.State.Health.Status}}{{end}}' "otp-tests-$1-1" 2>/dev/null || true)
    if [ "$state" != "running healthy" ]; then
        echo "The test database otp-tests-$1-1 isn't running and healthy (it is: ${state:-not there})." >&2
        echo "Start them with:  docker compose -p otp-tests -f tests/databases.yml up -d --wait $servers" >&2
        echo "and remove them when you are done with:  docker compose -p otp-tests -f tests/databases.yml down --volumes" >&2
        exit 1
    fi
    # The tests reach the servers by their ports, and this script by their containers' names.
    listens=$(docker port "otp-tests-$1-1" "$2" 2>/dev/null || true)
    if [ "$listens" != "127.0.0.1:$3" ]; then
        echo "otp-tests-$1-1 listens on '$listens' and not on 127.0.0.1:$3: it wasn't made from tests/databases.yml." >&2
        exit 1
    fi
done
postgres() { docker exec otp-tests-postgres-1 psql -U postgres "$@"; }
postgres11() { docker exec otp-tests-postgres11-1 psql -U postgres "$@"; }
mysql() { docker exec otp-tests-mysql-1 mysql -uroot "$@"; }
mysql80() { docker exec otp-tests-mysql80-1 mysql -uroot "$@"; }
mariadb() { docker exec otp-tests-mariadb-1 mariadb -uroot "$@"; }
mariadb106() { docker exec otp-tests-mariadb106-1 mariadb -uroot "$@"; }
# The copies of the tests' database that the framework makes, by the names it gives them.
drop_copies() {
    for server in $servers; do
        case "$server" in
            postgres | postgres11)
                # 11 has no words for dropping a database that somebody is connected to. Nobody is, once the tests are through.
                force='WITH (FORCE)'
                [ "$server" = postgres ] || force=
                for copy in $($server -Atc "SELECT datname FROM pg_database WHERE datname LIKE 'otp\_tests\_unit\_%'" 2>/dev/null); do
                    $server -qc "DROP DATABASE IF EXISTS \"$copy\" $force" >/dev/null 2>&1 || true
                done
                ;;
            *)
                for copy in $($server -N -B -e "SHOW DATABASES LIKE 'otp\_tests\_unit\_%'" 2>/dev/null); do
                    $server -e "DROP DATABASE IF EXISTS \`$copy\`" >/dev/null 2>&1 || true
                done
                ;;
        esac
    done
}
trap drop_copies EXIT
trap 'exit 130' INT TERM
drop_copies
for server in $servers; do
    for database in otp_tests otp_e2e; do
        case "$server" in
            postgres) postgres -qc "DROP DATABASE IF EXISTS $database WITH (FORCE)" -c "CREATE DATABASE $database" ;;
            postgres11) postgres11 -qc "DROP DATABASE IF EXISTS $database" -c "CREATE DATABASE $database" ;;
            *) $server -e "DROP DATABASE IF EXISTS $database; CREATE DATABASE $database" ;;
        esac
    done
done

# How a server stands, and since when: the same before a step and after it, unless the server ended in between.
stands() { docker inspect --format '{{.State.Status}} since {{.State.StartedAt}}' "otp-tests-$1-1" 2>/dev/null || true; }
# Stops the script if <server> doesn't stand as it did, with that as the reason and the server's last words. What was asked
# of it from then on says only that a connection was lost, or refused. After a step that failed it is given a moment: a
# server writes its last words before it is gone.
still_stands() {
    [ "$3" -eq 0 ] || sleep 3
    [ "$(stands "$1")" != "$2" ] || return 0
    echo >&2
    docker logs --tail 60 "otp-tests-$1-1" >&2 || true
    echo "The server otp-tests-$1-1 ended while this step ran, and that is why the step failed. Above are its last words." >&2
    exit 1
}
# Runs what asks a server: <server> <command..>. It ends as the command does, unless the server ended.
asks() {
    asked=$1
    shift
    began=$(stands "$asked")
    status=0
    "$@" || status=$?
    still_stands "$asked" "$began" "$status"
    return "$status"
}
# The Rust tests on one server: <server> <its address> <what cargo is told besides>.
tests_on() {
    on=$1
    address=$2
    shift 2
    asks "$on" env OTP_TEST_DATABASE_URL="$address/otp_tests" cargo test --locked "$@"
}

while IFS='|' read -r name url <&3; do
    step "Rust tests on $name"
    if here; then tests_on "$name" "$url"; fi
    step "Two copies at the same moment, on $name"
    if here; then asks "$name" ./tests/races.sh "$name"; fi
done 3<<LIST
postgres|postgres://postgres@127.0.0.1:54981
mysql|mysql://root@127.0.0.1:33981
mariadb|mariadb://root@127.0.0.1:33982
LIST

step "Rust tests on PostgreSQL 11"
if here; then tests_on postgres11 postgres://postgres@127.0.0.1:54982; fi

step "Rust tests on MariaDB 10.6"
if here; then tests_on mariadb106 mariadb://root@127.0.0.1:33983; fi

step "Rust tests on MySQL 8.0.19"
if here; then tests_on mysql80 mysql://root@127.0.0.1:33984; fi

step "Browser tests in Chromium, Firefox and WebKit"
if here; then
    npm ci --no-audit --no-fund
    npx tsc --noEmit
    E2E_ENGINES=all npx playwright test
fi

say_left_out
if [ -n "$part" ]; then
    printf '\nPart %s of test-all.sh passed, on commit %s.\n' "$part" "$commit"
else
    printf '\nAll checks passed.\n'
fi

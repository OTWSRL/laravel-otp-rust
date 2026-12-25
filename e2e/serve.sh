#!/bin/sh
# Starts the example site with a fresh database and its test accounts.
#
#   ./e2e/serve.sh                  makes everything new and serves it on 127.0.0.1:8981
#   ./e2e/serve.sh prepare          makes everything new and serves nothing
#   ./e2e/serve.sh copy 8981|8982   serves what was prepared, as one of two copies of the site
#
# It empties the database it runs on. So where it runs is not something it can be told: it runs on
# its own SQLite file, or, with E2E_DATABASE set to postgres, mysql or mariadb, on the database
# named otp_e2e on that server of tests/databases.yml, at the address written below. No address
# and no port is taken from the shell.
#
# The application reads its settings from the shell and from a .env file in the folder it is
# started in, so it is started in a folder of this script's own (e2e/.run), with a .env made of the
# lines below, and with none of the shell's variables. site/.env is never read.
#
# Its mails and its pages go to a file there, storage/app/outbox.jsonl, codes and all: the tests
# read them where a person would open their inbox.
set -eu
# A shell that sets this would send `cd` to another folder of the same name.
unset CDPATH
cd "$(dirname "$0")"
here=$(pwd)
run="$here/.run"
what="${1:-all}"

if [ -n "${E2E_DATABASE_URL:-}" ]; then
    echo "E2E_DATABASE_URL is not read: this script empties its database, so it takes no address." >&2
    echo "Set E2E_DATABASE to sqlite, postgres, mysql or mariadb, and unset E2E_DATABASE_URL." >&2
    exit 1
fi

serve() {
    cd "$run"
    exec env -i PATH="$PATH" HOME="$HOME" "$(cat bin)" serve --host 127.0.0.1 --port "$1"
}

case "$what" in
    all | prepare) ;;
    copy)
        case "${2:-}" in
            8981 | 8982) serve "$2" ;;
        esac
        echo "A copy is served on 8981 or on 8982." >&2
        exit 2
        ;;
    *)
        echo "usage: ./e2e/serve.sh [prepare | copy 8981|8982]" >&2
        exit 2
        ;;
esac

case "${E2E_DATABASE:-sqlite}" in
    sqlite)
        connection=sqlite
        url="sqlite://storage/app/e2e.sqlite?mode=rwc"
        ;;
    postgres)
        connection=postgres
        url="postgres://postgres@127.0.0.1:54981/otp_e2e"
        ;;
    mysql)
        connection=mysql
        url="mysql://root@127.0.0.1:33981/otp_e2e"
        ;;
    mariadb)
        connection=mariadb
        url="mariadb://root@127.0.0.1:33982/otp_e2e"
        ;;
    *)
        echo "E2E_DATABASE is one of sqlite, postgres, mysql or mariadb: the servers of tests/databases.yml." >&2
        exit 1
        ;;
esac

# Built, and found where cargo says it built it.
bin=$(cd ../site && "$here/build.sh" otp-site)

# The application's folder: made new each time, so nothing in it is left from another run.
rm -rf "$run"
mkdir -p "$run/storage/app/public"
printf '%s' "$bin" > "$run/bin"
cat > "$run/.env" <<ENV
APP_NAME="OTP Site"
APP_ENV=local
APP_KEY=
APP_DEBUG=true
APP_URL=http://127.0.0.1:8981
ADMIN_NAME="Example"
LOG_CHANNEL=stderr
LOG_LEVEL=info
DB_CONNECTION=$connection
DATABASE_URL=$url
SESSION_DRIVER=database
CACHE_STORE=database
QUEUE_CONNECTION=sync
MAIL_MAILER=outbox
MAIL_FROM_ADDRESS=site@example.test
BCRYPT_ROUNDS=4
ENV
cd "$run"

# The application gets these and nothing else of the shell's.
site() {
    env -i PATH="$PATH" HOME="$HOME" E2E_PASSWORD="${E2E_PASSWORD:-}" "$bin" "$@"
}

site key:generate
site migrate:fresh --force
site e2e:seed --crowd "${E2E_CROWD:-0}"

if [ "$what" = all ]; then
    serve 8981
fi

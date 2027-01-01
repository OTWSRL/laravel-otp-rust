#!/bin/sh
# Checks that no step of ./test-all.sh falls between its parts: ./tests/parts.sh
#
# The script can be run in parts, each by itself, and a step that none of them ran would be
# missed without a word. This runs a copy of the script in an empty folder, where everything it
# calls is a stand-in that writes down how it was called: once whole and once for each part. What
# the parts ran together has to be what the whole ran, and each has to ask for the servers that
# its job in .github/workflows/ci.yml starts, for every one of them and for no other. Then a step is left without a
# part, and another is added that says none: both have to stop the script before it has run anything. And a server ends
# while it is asked, by each program that asks one: that has to be the reason the script gives.
set -eu
unset CDPATH E2E_DATABASE E2E_DATABASE_URL
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
mkdir "$work/e2e" "$work/tests" "$work/bin"
cp test-all.sh Cargo.lock "$work/"
cp tests/databases.yml "$work/tests/"
WORK=$work
export WORK

# Writes down its name, what it was given and which database it was told, and does nothing. If what it wrote down fits
# $ASKS, its answer is $SAYS, and the server $ENDS ends: at once, or a moment after an answer that isn't 0.
cat >"$work/bin/stand-in" <<'STANDIN'
#!/bin/sh
line="$(basename "$0") $* | ${E2E_DATABASE:-} ${OTP_TEST_DATABASE_URL:-} ${E2E_ENGINES:-}"
printf '%s\n' "$line" >>"$WORK/ran"
if [ -n "${ASKS:-}" ] && printf '%s\n' "$line" | grep -qE "$ASKS"; then
    [ "$SAYS" -eq 0 ] && when=ended || when=ending
    echo "$ENDS" >"$WORK/$when"
    exit "$SAYS"
fi
STANDIN
# That moment is over when somebody has waited for it, and nobody here has to.
cat >"$work/bin/sleep" <<'STANDIN'
#!/bin/sh
[ ! -f "$WORK/ending" ] || mv "$WORK/ending" "$WORK/ended"
STANDIN
# The start script refuses what the script checks that it refuses.
cat >"$work/e2e/serve.sh" <<'STANDIN'
#!/bin/sh
echo "E2E_DATABASE is one of sqlite, postgres, mysql or mariadb" >&2
exit 1
STANDIN
# The servers named in $UP run and hold nothing, and there is no other.
cat >"$work/bin/docker" <<'STANDIN'
#!/bin/sh
for word in "$@"; do
    case "$word" in otp-tests-*-1) ;; *) continue ;; esac
    server=${word#otp-tests-}
    server=${server%-1}
    echo "$server" >>"$WORK/asked"
    case " $UP " in *" $server "*) ;; *) exit 1 ;; esac
done
case "$1" in
    inspect) if [ "$(cat "$WORK/ended" 2>/dev/null)" = "$server" ]; then echo exited; else echo "running healthy"; fi ;;
    logs) echo "the last words of $server" ;;
    port) sed -n "/^  $server:\$/,/healthcheck:/s/.*\"\(127.0.0.1:[0-9]*\):$3\".*/\1/p" tests/databases.yml ;;
esac
STANDIN
cat >"$work/bin/git" <<'STANDIN'
#!/bin/sh
case "$*" in "rev-parse --short HEAD") echo abc1234 ;; esac
STANDIN
chmod +x "$work/bin/"* "$work/e2e/serve.sh"
for tool in cargo npm npx; do ln -s stand-in "$work/bin/$tool"; done
for file in tests/races.sh tests/oldest-rust.sh tests/parts.sh; do
    ln -s ../bin/stand-in "$work/$file"
done

# Runs the copy with the options given. What it said is in $work/said, the steps it named in
# $work/steps, and what it ran in $work/ran.
run() {
    rm -f "$work/ran" "$work/asked" "$work/ended" "$work/ending"
    : >"$work/ran"
    : >"$work/asked"
    status=0
    PATH="$work/bin:$PATH" "$work/test-all.sh" "$@" >"$work/said" 2>&1 || status=$?
    grep '^== ' "$work/said" >"$work/steps" || true
}
fail() {
    echo "tests/parts.sh: $1" >&2
    sed 's/^/    /' "$work/said" >&2
    exit 1
}

parts=$(sed -n "s/^PARTS='\(.*\)'$/\1/p" test-all.sh)
[ -n "$parts" ] || { : >"$work/said"; fail "test-all.sh names no parts"; }
# The jobs on GitHub are the parts, each with the servers it starts.
jobs=$(sed -n 's/^ *- { part: \([a-z0-9]*\), servers: .*$/\1/p' .github/workflows/ci.yml | tr '\n' ' ')
[ "${jobs% }" = "$parts" ] || { : >"$work/said"; fail "the jobs of .github/workflows/ci.yml ($jobs) aren't the parts of test-all.sh ($parts)"; }
starts() { sed -n "s/^ *- { part: $1, servers: '*\([a-z0-9 ]*\)'* }$/\1/p" .github/workflows/ci.yml; }
lines() { printf '%s\n' "$@" | sort -u; }
# The servers there are: all of them, until a part is run with those of its own job.
all=$(sed -n '/^services:/,$s/^  \([a-z0-9]*\):$/\1/p' tests/databases.yml | tr '\n' ' ')
UP=$all
export UP

run
[ "$status" -eq 0 ] || fail "the whole script ended with $status"
[ "$(tail -n 1 "$work/said")" = "All checks passed." ] || fail "the whole script doesn't end with its word"
# shellcheck disable=SC2086 # Each server is a line of its own.
[ "$(sort -u "$work/asked")" = "$(lines $all)" ] || fail "the whole script asked for $(sort -u "$work/asked" | tr '\n' ' '), and there are $all"
for what in steps ran; do sort -u "$work/$what" >"$work/whole.$what"; : >"$work/together.$what"; done
for part in $parts; do
    UP=$(starts "$part")
    run --part "$part"
    [ "$status" -eq 0 ] || fail "the part $part ended with $status"
    [ "$(tail -n 1 "$work/said")" = "Part $part of test-all.sh passed, on commit abc1234." ] || fail "the part $part doesn't end with its name and the commit"
    # shellcheck disable=SC2086 # As above.
    [ "$(sort -u "$work/asked")" = "$(lines $UP)" ] || fail "the part $part asked for $(sort -u "$work/asked" | tr '\n' ' '), and its job starts $UP"
    for what in steps ran; do
        sort -u "$work/$what" >"$work/this"
        ! cmp -s "$work/this" "$work/whole.$what" || fail "the part $part is the whole script"
        cat "$work/this" >>"$work/together.$what"
        cp "$work/this" "$work/$part.$what"
    done
done
for what in steps ran; do
    sort -u "$work/together.$what" >"$work/this"
    if ! diff "$work/whole.$what" "$work/this" >"$work/said"; then fail "the parts together ran something else than the whole script (<) did"; fi
done

# A server that ended is the reason, whatever was said by what asked it, and no reason while it stands. Each program that
# asks a server is known by the server's name or port in what it was given, and tried in the part that runs it.
export ASKS ENDS SAYS
port_of() { sed -n "/^  $1:\$/,/healthcheck:/s/.*\"127.0.0.1:\([0-9]*\):.*/\1/p" tests/databases.yml; }
for part in $parts; do
    UP=$(starts "$part")
    for server in $UP; do
        its=" $server |:$(port_of "$server")/"
        programs=$(grep -E "$its" "$work/$part.ran" | cut -d' ' -f1 | sort -u)
        [ -n "$programs" ] || fail "nothing asks $server in the part $part"
        for program in $programs; do
            ASKS="^$program.*($its)"
            for SAYS in 0 7; do
                ENDS=$server
                run --part "$part"
                [ "$status" -eq 1 ] && grep -qx "the last words of $server" "$work/said" &&
                    grep -q "^The server otp-tests-$server-1 ended while this step ran, and that is why the step failed\." "$work/said" ||
                    fail "$server ended while $program asked it and said $SAYS, and that isn't the reason"
            done
            ENDS=
            run --part "$part"
            [ "$status" -eq 7 ] && ! grep -q 'ended while' "$work/said" || fail "$server stands, and $program failed for a reason of its own"
        done
    done
done
ASKS=
UP=$all

# What is no part is refused, and so is more than one: the others would be left out without a word.
for asked in '' nothing every "$parts"; do
    run --part "$asked"
    [ "$status" -eq 2 ] && grep -q '^usage: ' "$work/said" && [ ! -s "$work/ran" ] || fail "--part '$asked' wasn't refused"
done
run --part
[ "$status" -eq 2 ] && grep -q '^usage: ' "$work/said" || fail "--part without a name wasn't refused"
# shellcheck disable=SC2086 # Each part is an argument of its own here.
run --part $parts
[ "$status" -eq 2 ] && grep -q '^usage: ' "$work/said" || fail "--part with two names wasn't refused"

# A step without a part stops the script before it has run anything, whichever way it is run.
stopped() {
    # shellcheck disable=SC2086 # As above.
    for option in '' --quick $(printf -- '--part=%s ' $parts); do
        case "$option" in --part=*) run --part "${option#--part=}" ;; '') run ;; *) run "$option" ;; esac
        [ "$status" -eq 1 ] && [ ! -s "$work/ran" ] && grep -qF "$1" "$work/said" || fail "$2 didn't stop the script (${option:-whole})"
    done
}
sed 's/^\( *\)"What the crate would publish"/\1"-"/' test-all.sh >"$work/test-all.sh"
! cmp -s test-all.sh "$work/test-all.sh" || fail "there is no step to take the part of"
stopped 'The step "What the crate would publish" is in no part' "a step whose part was taken away"
{ cat test-all.sh; printf '\nstep "Something new on $name"\necho new\n'; } >"$work/test-all.sh"
stopped 'The step "Something new on $name" is in no part' "a new step that says no part"

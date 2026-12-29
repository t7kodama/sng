#!/bin/sh
# Development only. Starts a private server full of actors and films it.
#   tools/stage.sh NAME AGENTS [capture options] -- SCRIPT...
# Output goes to $OUT (default target/film). FX and INTRO set the configuration; BLOCKED
# and DONE list the actors (by number) that ask something or finish. With LATE=N the
# actors appear one by one, N seconds after the film has started.
set -eu
cd "$(dirname "$0")/.."
name=$1 count=$2
shift 2
OUT=${OUT:-target/film}
export SNG_BIN="$PWD/target/release/sng"
export SNG_DIR="${TMPDIR:-/tmp}/sng-stage-$name"
export SNG_CONFIG="$SNG_DIR/config.toml"
unset SNG_PANE || true
"$SNG_BIN" stop >/dev/null 2>&1 || true
rm -rf "$SNG_DIR"
mkdir -p "$SNG_DIR/bin" "$OUT"
printf 'fx = "%s"\nintro = %s\nshell = ["sh"]\n' "${FX:-high}" "${INTRO:-false}" > "$SNG_CONFIG"
cp target/release/actor "$SNG_DIR/bin/claude"
cp target/release/actor "$SNG_DIR/bin/codex"
cast() {
i=0
for place in api web infra billing search mobile ml-train docs auth gateway etl admin edge cms crm bi ops lab sdk cli; do
    [ $i -lt "$count" ] || break
    i=$((i + 1))
    mkdir -p "$SNG_DIR/$place"
    act=claude mood=busy
    [ $((i % 3)) -ne 2 ] || act=codex
    case " ${BLOCKED:-3} " in *" $i "*) mood=blocked ;; esac
    case " ${DONE:-6} " in *" $i "*) mood=done ;; esac
    [ -z "${CREW:-}" ] || mood=crew
    ACT=$act SEED=$i MOOD=$mood "$SNG_BIN" new --cwd "$SNG_DIR/$place" -- "$SNG_DIR/bin/$act" >/dev/null
    [ -z "${LATE:-}" ] || sleep 0.4
done
}
if [ -n "${LATE:-}" ]; then
    (sleep "$LATE"; cast) &
else
    cast
    sleep "${WARM:-3}"
fi
status=0
COLORTERM=truecolor TERM=xterm-256color target/release/capture --out "$OUT" "$@" || status=$?
"$SNG_BIN" stop
rm -rf "$SNG_DIR"
exit $status

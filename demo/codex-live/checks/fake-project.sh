#!/usr/bin/env bash
# Scripted stand-in for project/target/debug/folder-project, used by the negative
# tests. One request per line on stdin; the answer comes from FAKE_DIR:
#
#   a line containing "type":"ping"  ->  {"type":"pong"}   (a ping is not a turn)
#   anything else                    ->  cat "$FAKE_DIR/<n>.json", n = 1, 2, 3, …
#
# A missing step file means "the service died exactly here": the script exits 0,
# which closes stdout, which is the transport death the proxy must survive. It
# never inspects the request, so the step files are the whole script.
set -uo pipefail

: "${FAKE_DIR:?FAKE_DIR must name the directory of numbered step files}"

n=0
while IFS= read -r line; do
  case "$line" in
    *'"type":"ping"'*) printf '{"type":"pong"}\n'; continue ;;
  esac
  n=$((n + 1))
  # No step file: die the way a crashed service dies, silently.
  [ -f "$FAKE_DIR/$n.json" ] || exit 0
  cat "$FAKE_DIR/$n.json"
  # Exactly one line per answer: terminate it only if the file did not already
  # end with a newline — an empty line would be a parse error, not a reply.
  [ "$(tail -c 1 "$FAKE_DIR/$n.json" | wc -l)" -eq 1 ] || printf '\n'
done

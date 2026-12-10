#!/bin/sh
set -eu

here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/labcage-test.XXXXXX")
trap 'rm -rf "$tmp"' 0
cp "$here/labcage.sh" "$tmp/"
: > "$tmp/scope.txt"
export PATH="$tmp:$PATH" LABCAGE_RUNTIME=cage-runtime LABCAGE_COGITATOR=cage-cogitator
export LABCAGE_COGITATOR_CONFIG= LABCAGE_SELFTEST=0 LABCAGE_GATEWAY_PORT=8470
export CAGE_TEST_DIR="$tmp"
export CAGE_TEST_MODEL='role with "quotes" and \backslash'

cat > "$tmp/cage-runtime" <<'EOF'
#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$CAGE_TEST_DIR/runtime.log"
if [ "$1" = run ]; then
  [ "${LAB_KEY:-}" = cog_test_fixture ] || exit 1
  [ ! -e "$CAGE_TEST_DIR/state/key.raw" ] && [ ! -e "$CAGE_TEST_DIR/state/key.env" ] || exit 1
  [ ! -e "$CAGE_TEST_DIR/fail-run" ]
fi
EOF

cat > "$tmp/cage-cogitator" <<'EOF'
#!/bin/sh
set -eu
case "$2" in
  new)
    [ "$4 $5 $6" = "--scope share --models=$CAGE_TEST_MODEL=low" ] || exit 1
    printf 'fixture-id %s Share Low ...\n' "$3" > "$CAGE_TEST_DIR/keys"
    printf 'cog_test_fixture\r\n'
    ;;
  ls) cat "$CAGE_TEST_DIR/keys" ;;
  revoke)
    [ "$3" = fixture-id ] && [ ! -e "$CAGE_TEST_DIR/fail-revoke" ] || exit 1
    : > "$CAGE_TEST_DIR/keys"
    ;;
esac
EOF
chmod +x "$tmp/cage-runtime" "$tmp/cage-cogitator"

sh "$tmp/labcage.sh" up "$CAGE_TEST_MODEL" >/dev/null
grep -q 'TCP4-LISTEN:8470,bind=lab-gw-inside,' "$tmp/runtime.log"
grep -qx 'network connect --alias lab-gw-inside labnet lab-gw' "$tmp/runtime.log"
grep -qx 'http_port lab-proxy-inside:3128' "$tmp/state/squid.conf"
grep -qx 'network connect --alias lab-proxy-inside labnet lab-proxy' "$tmp/runtime.log"
grep -q ' -e LAB_KEY ' "$tmp/runtime.log"
grep -Fq '"model": "cogitator/role with \"quotes\" and \\backslash"' "$tmp/state/opencode.json"
[ -s "$tmp/keys" ] && [ -f "$tmp/state/key.name" ]

touch "$tmp/fail-revoke"
if sh "$tmp/labcage.sh" down >/dev/null 2>&1; then exit 1; fi
[ -s "$tmp/keys" ] && [ -f "$tmp/state/key.name" ]
rm "$tmp/fail-revoke"
sh "$tmp/labcage.sh" down >/dev/null
[ ! -s "$tmp/keys" ] && [ ! -e "$tmp/state/key.name" ]

touch "$tmp/fail-run"
if sh "$tmp/labcage.sh" up "$CAGE_TEST_MODEL" >/dev/null; then exit 1; fi
[ ! -s "$tmp/keys" ] && [ ! -e "$tmp/state/key.name" ]
if sh "$tmp/labcage.sh" up 'role,extra' >/dev/null 2>&1; then exit 1; fi
printf '%s\n' 'The cage startup and cleanup tests passed.'

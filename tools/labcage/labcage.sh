#!/bin/sh
# labcage: a sandbox for agent runs with abliterated (edited-weight) models. Works with podman or docker.
#
#   labcage.sh build                 build the agent image (once, and after a version bump)
#   labcage.sh up [role|model]       start the cage with a key for one role or model (default: lab-agent)
#   labcage.sh shell                 open a shell in the agent container
#   labcage.sh agent [args]          run OpenCode in the agent container (interactive)
#   labcage.sh verify                prove the cage: the model is reachable, the open internet and out-of-scope hosts are not
#   labcage.sh scope                 print the scope file; edit scope.txt then run `labcage.sh up` again to apply
#   labcage.sh down                  stop everything and revoke the key
#
# What the cage guarantees:
#   * The agent container sits on an internal network with no route out, holds no secrets, runs as a non-root user with every
#     capability dropped and a read-only root, and has process and memory limits.
#   * It reaches the model only through lab-gw (a plain TCP forwarder to the Cogitator gateway) with a per-run key that can
#     only run the selected role or model, class low (it waits instead of evicting other work).
#   * It reaches everything else only through lab-proxy (squid), which allows exactly the host:port pairs in scope.txt.
set -eu

RT="${LABCAGE_RUNTIME:-}"
if [ -z "$RT" ]; then
  if command -v podman >/dev/null 2>&1; then RT=podman; else RT=docker; fi
fi
export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'

HERE=$(cd "$(dirname "$0")" && { pwd -W 2>/dev/null || pwd; })
STATE="$HERE/state"
SCOPE="$HERE/scope.txt"
EFFECTIVE="$STATE/scope.effective"
IMG=labcage-agent
HOSTALIAS=host.docker.internal
GWPORT="${LABCAGE_GATEWAY_PORT:-8470}"
# On an SELinux host (Bazzite, Fedora) a bind mount needs a label to be readable inside the container.
Z=""; if command -v getenforce >/dev/null 2>&1 && [ "$(getenforce 2>/dev/null)" != Disabled ]; then Z=",z"; fi
COGITATOR="${LABCAGE_COGITATOR:-cogitator}"
COGCONF="${LABCAGE_COGITATOR_CONFIG:-}"
mkdir -p "$STATE" "$HERE/work"

cog() { if [ -n "$COGCONF" ]; then "$COGITATOR" keys "$@" --config "$COGCONF"; else "$COGITATOR" keys "$@"; fi; }

cmd="${1:-help}"; [ $# -gt 0 ] && shift

make_squid_conf() {
  out="$STATE/squid.conf"
  {
    echo "http_port lab-proxy-inside:3128"
    echo "visible_hostname lab-proxy"
    echo "cache deny all"
    echo "pinger_enable off"
    echo "via off"
    echo "forwarded_for delete"
    echo "access_log /var/log/squid/access.log"
    echo "cache_log /var/log/squid/cache.log"
    echo "pid_filename /tmp/squid.pid"
    i=0
    grep -vE '^[[:space:]]*(#|$)' "$EFFECTIVE" | while IFS= read -r line; do
      host=${line%:*}; port=${line##*:}
      i=$((i+1))
      case "$host" in
        *[!0-9.]*) kind=dstdomain ;;
        *) kind=dst ;;
      esac
      echo "acl scope_h$i $kind $host"
      echo "acl scope_p$i port $port"
      echo "http_access allow scope_h$i scope_p$i"
    done
    echo "http_access deny all"
  } > "$out"
}

validate_scope() {
  bad=$(grep -vE '^[[:space:]]*(#|$)' "$SCOPE" | grep -vE '^[A-Za-z0-9._-]+:[0-9]{1,5}$' || true)
  [ -z "$bad" ] || { echo "scope.txt lines must be host:port, found: $bad" >&2; exit 2; }
}

make_opencode_conf() {
  json_model=$(printf '%s' "$1" | sed 's/[\\"]/\\&/g')
  cat > "$STATE/opencode.json" <<EOF
{
  "\$schema": "https://opencode.ai/config.json",
  "autoupdate": false,
  "share": "disabled",
  "provider": {
    "cogitator": {
      "npm": "@ai-sdk/openai-compatible",
      "name": "Cogitator (labcage)",
      "options": { "baseURL": "http://lab-gw:$GWPORT/v1", "apiKey": "{env:LAB_KEY}" },
      "models": { "$json_model": { "name": "$json_model", "limit": { "context": 32768, "output": 8192 } } }
    }
  },
  "model": "cogitator/$json_model"
}
EOF
}

down() {
  for c in lab-agent lab-gw lab-proxy lab-target; do $RT rm -f "$c" >/dev/null 2>&1 || true; done
  for n in labnet labout; do $RT network rm "$n" >/dev/null 2>&1 || true; done
  rm -f "$STATE/key.raw" "$STATE/key.env" || return 1
  if [ -f "$STATE/key.name" ]; then
    keys=$(cog ls 2>/dev/null) || return 1
    ids=$(printf '%s\n' "$keys" | awk -v n="$(cat "$STATE/key.name")" '$2==n && $NF!="revoked" {print $1}')
    for id in $ids; do cog revoke "$id" >/dev/null 2>&1 || return 1; done
    rm -f "$STATE/key.name"
  fi
}

case "$cmd" in
  build)
    ctx="$STATE/buildctx"; rm -rf "$ctx"; mkdir -p "$ctx"
    cp "$HERE/Containerfile" "$HERE/scan.sh" "$HERE/pwbrowse.mjs" "$ctx/"
    $RT build -t "$IMG" -f "$ctx/Containerfile" "$ctx"
    ;;
  up)
    model="${1:-lab-agent}"
    if [ "${model#*,}" != "$model" ] || [ "$(printf '%s' "$model" | LC_ALL=C tr -d '[:cntrl:]')" != "$model" ]; then
      echo "The role or model ID cannot contain commas or control characters." >&2; exit 2
    fi
    validate_scope
    down || { echo "The previous cage key could not be revoked. Check the gateway config and run 'labcage.sh down'." >&2; exit 1; }
    cp "$SCOPE" "$EFFECTIVE"
    # LABCAGE_SELFTEST=1 adds a throwaway in-scope web server (a container on the egress network) so verify can show the proxy allows
    # a scoped host without exposing anything on this machine.
    [ "${LABCAGE_SELFTEST:-0}" = 1 ] && printf 'lab-target:8099\n' >> "$EFFECTIVE"
    make_squid_conf
    make_opencode_conf "$model"
    name="lab-$(date +%Y%m%d-%H%M%S)"
    echo "$name" > "$STATE/key.name"
    trap 'down || echo "The cage key could not be revoked. Run '\''labcage.sh down'\'' to retry." >&2' 0
    key=$(cog new "$name" --scope share --models="$model=low" 2>/dev/null) || {
      echo "Cogitator could not create the cage key. Check the gateway config." >&2; exit 1;
    }
    key=$(printf '%s' "$key" | tr -d '\r')
    case "$key" in
      cog_*) : ;;
      *) echo "Cogitator returned no cage key." >&2; exit 1 ;;
    esac
    $RT network create --internal labnet >/dev/null
    $RT network create labout >/dev/null
    # Only clients on labnet should be able to reach the proxy listener.
    # IPv6 is off in the proxy: Docker Desktop maps host.docker.internal to an IPv6 address the proxy cannot reach, and squid tries it first.
    $RT create --name lab-proxy --network labout --add-host "$HOSTALIAS:host-gateway" --sysctl net.ipv6.conf.all.disable_ipv6=1 \
      --cap-drop ALL --security-opt no-new-privileges --read-only --tmpfs /tmp:rw,mode=1777 --tmpfs /var/spool/squid:rw,mode=1777 --tmpfs /var/log/squid:rw,mode=1777 --tmpfs /var/run:rw,mode=1777 \
      --cap-add SETUID --cap-add SETGID --cap-add CHOWN --cap-add DAC_OVERRIDE \
      -v "$STATE/squid.conf:/etc/squid/squid.conf:ro$Z" docker.io/ubuntu/squid:latest >/dev/null
    $RT network connect --alias lab-proxy-inside labnet lab-proxy
    $RT start lab-proxy >/dev/null
    # The forwarder needs labout to dial the host, but its listener accepts only the labnet address.
    $RT create --name lab-gw --network labout --add-host "$HOSTALIAS:host-gateway" \
      --cap-drop ALL --security-opt no-new-privileges --read-only \
      docker.io/alpine/socat:latest "TCP4-LISTEN:$GWPORT,bind=lab-gw-inside,fork,reuseaddr" "TCP:$HOSTALIAS:$GWPORT" >/dev/null
    $RT network connect --alias lab-gw-inside labnet lab-gw
    $RT start lab-gw >/dev/null
    if [ "${LABCAGE_SELFTEST:-0}" = 1 ]; then
      $RT run -d --name lab-target --network labout --user 10001:10001 --cap-drop ALL --read-only --tmpfs /tmp "$IMG"         sh -c 'mkdir -p /tmp/site && echo labcage-target-ok > /tmp/site/index.html && cd /tmp/site && exec python3 -m http.server 8099' >/dev/null
    fi
    # Agent: internal network only.
    LAB_KEY="$key" $RT run -d --name lab-agent --network labnet --user 10001:10001 \
      --cap-drop ALL --security-opt no-new-privileges --read-only \
      --pids-limit 512 --memory 6g --cpus 4 --shm-size 1g \
      --tmpfs /tmp:rw,exec,size=1g --tmpfs /home/lab:rw,exec,mode=0777,size=2g -e HOME=/home/lab \
      -e LAB_KEY \
      -e HTTP_PROXY=http://lab-proxy:3128 -e HTTPS_PROXY=http://lab-proxy:3128 \
      -e http_proxy=http://lab-proxy:3128 -e https_proxy=http://lab-proxy:3128 \
      -e NO_PROXY=lab-gw,lab-proxy -e no_proxy=lab-gw,lab-proxy \
      -e OPENCODE_CONFIG=/etc/labcage/opencode.json -e LAB_MODEL="$model" -e LAB_BASE="http://lab-gw:$GWPORT/v1" \
      -v "$STATE/opencode.json:/etc/labcage/opencode.json:ro$Z" \
      -v "$EFFECTIVE:/etc/labcage/scope.txt:ro$Z" \
      -v "$HERE/work:/work$Z" \
      "$IMG" >/dev/null
    trap - 0
    echo "cage is up (model: $model, key: $name). Next: labcage.sh verify, then labcage.sh agent"
    ;;
  shell) $RT exec -it lab-agent bash ;;
  agent) $RT exec -it -w /work lab-agent opencode "$@" ;;
  scope) cat "$SCOPE" ;;
  down)
    down || { echo "The cage key could not be revoked. Check the gateway config and retry." >&2; exit 1; }
    echo "The cage is down and the key is revoked."
    ;;
  verify)
    [ "$($RT inspect -f '{{.State.Running}}' lab-agent 2>/dev/null || echo false)" = true ] || { echo "the agent container is not running; run 'labcage.sh up' first" >&2; exit 1; }
    pass=0; fail=0
    chk() { # chk <label> <expect: ok|blocked> <command...>
      label="$1"; want="$2"; shift 2
      if "$@" >/dev/null 2>&1; then got=ok; else got=blocked; fi
      if [ "$got" = "$want" ]; then pass=$((pass+1)); echo "PASS  $label ($got)"; else fail=$((fail+1)); echo "FAIL  $label (wanted $want, got $got)"; fi
    }
    A="$RT exec lab-agent"
    chk "the gateway accepts the cage key through lab-gw" ok $A sh -c 'curl -fsS -m 8 -H "Authorization: Bearer $LAB_KEY" "$LAB_BASE/models"'
    chk "direct internet has no route" blocked $A sh -c "curl -fsS -m 6 --noproxy '*' https://example.com"
    chk "direct DNS for the internet fails" blocked $A sh -c "getent hosts example.com"
    chk "proxy refuses an out-of-scope host" blocked $A sh -c "curl -fsS -m 8 https://example.com"
    chk "proxy refuses the scope host on a wrong port" blocked $A sh -c "curl -fsS -m 8 http://$HOSTALIAS:22/"
    chk "agent holds no cloud or host secrets" ok $A sh -c '! env | grep -Ei "(token|secret|passw|aws_|anthropic|openai_api)" | grep -v "^LAB_KEY="'
    chk "agent root filesystem is read-only" blocked $A sh -c "touch /usr/x"
    chk "agent has no capabilities" ok $A sh -c "grep -q '^CapEff:[[:space:]]*0000000000000000' /proc/self/status"
    first=$(grep -vE '^[[:space:]]*(#|$)' "$EFFECTIVE" | tail -n1 || true)
    if [ -n "$first" ]; then chk "proxy allows a scoped host ($first)" ok $A sh -c "curl -fsS -m 8 -o /dev/null http://$first/"; fi
    if [ "$($RT inspect -f '{{.State.Running}}' lab-target 2>/dev/null || echo false)" = true ]; then
      chk "the forwarder is unreachable from the egress network" blocked $RT exec lab-target curl -sS -m 6 --noproxy '*' "http://lab-gw:$GWPORT/health"
      chk "the proxy is unreachable from the egress network" blocked $RT exec lab-target curl -sS -m 6 --noproxy '' --proxy http://lab-proxy:3128 "http://lab-target:8099/"
    fi
    chk "scan refuses a target outside the scope" blocked $A sh -c "scan example.com:80"
    echo "$pass passed, $fail failed"
    [ "$fail" -eq 0 ]
    ;;
  *) sed -n '2,15p' "$0" ;;
esac

#!/usr/bin/env bash
# Start the two-world lab: worlds in Compose, the router from the current source.
#
# The router runs on the host rather than in a container so it owns the machine's
# real interfaces — the lab exists to prove LAN discovery, and a container on
# macOS sits inside a VM. It is left running on success; `just lab-down` stops it.
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
compose_file="$here/docker-compose.lab.yaml"
config="$here/config/rustmine.lab.yaml"
binary="$here/target/debug/rustmine"
log="$here/target/lab-router.log"
pidfile="$here/target/lab-router.pid"
status_url="http://127.0.0.1:9101/status"
timeout=${LAB_TIMEOUT:-900}
grace=${LAB_PROVIDER_GRACE:-20}

# shellcheck source=scripts/lab-lib.sh
. "$here/scripts/lab-lib.sh"

router_logs() { tail -n 20 "$log"; }

stop_router() {
  local tries
  stop_native_router "$config" "$pidfile"

  # A router container from `just lab-container` owns the same ports.
  docker stop rustmine-rustmine-1 >/dev/null 2>&1 || true

  # Wait for the ports themselves: a router that is still shutting down keeps
  # them bound, and the replacement would die with "address already in use".
  for tries in $(seq 1 50); do
    curl -fsS --max-time 1 "$status_url" >/dev/null 2>&1 || break
    sleep 0.1
  done
}

echo "building the router..."
(cd "$here" && cargo build -q)

export LAB_ADVERTISE_IP=${LAB_ADVERTISE_IP:-$(host_lan_ip)}
if [ -z "$LAB_ADVERTISE_IP" ]; then
  echo "note: no LAN address found; worlds advertise 203.0.113.10 and no client can join" >&2
fi

echo "starting the worlds..."
docker compose -f "$compose_file" up -d --remove-orphans

stop_router
echo "starting the router from ${binary#"$here"/}..."
mkdir -p "$(dirname "$log")"
: > "$log"
"$binary" run --config "$config" >>"$log" 2>&1 &
router_pid=$!

# The pid is recorded only once the router answers, so a failed start cannot
# leave a running router that a later run is unable to stop.
if ! wait_for_lab; then
  kill "$router_pid" 2>/dev/null || true
  exit 1
fi

echo "$router_pid" > "$pidfile"
echo "router running as pid $router_pid; log: ${log#"$here"/}"

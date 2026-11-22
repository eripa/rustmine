#!/usr/bin/env bash
# Shared helpers for the lab scripts. Source this file; do not run it.
#
# Both callers set status_url, timeout and grace, and define a router_logs
# function used to explain a failure.

# Group a container needs to reach the Docker socket. That is not necessarily the
# host's group: OrbStack and Docker Desktop serve the socket from a VM, so the
# number has to be read from inside a container. Falls back to the host's view,
# then to an exported DOCKER_GID. Prints nothing when none of those work.
derive_docker_gid() {
  local socket=/var/run/docker.sock
  local image=${1:-rustmine:dev}
  local container_gid host_gid gid

  container_gid=$(docker run --rm --network none -v "$socket:$socket:ro" \
    "$image" docker-socket-gid "$socket" 2>/dev/null || true)
  host_gid=$(stat -c '%g' "$socket" 2>/dev/null || true)
  gid=${container_gid:-$host_gid}

  if [ -n "$gid" ] && [ -n "${DOCKER_GID:-}" ] && [ "$DOCKER_GID" != "$gid" ]; then
    echo "note: ignoring DOCKER_GID=$DOCKER_GID; the socket is in group $gid" >&2
  fi
  printf '%s' "${gid:-${DOCKER_GID:-}}"
}

# Stop a router started from `config`. The pid file is not enough on its own: a
# run that failed before recording its pid can leave a process behind that no
# later run can find, and it keeps 7551/9101 bound.
stop_native_router() {
  local config=$1 pidfile=$2 pid
  {
    [ -f "$pidfile" ] && cat "$pidfile"
    pgrep -f "rustmine run --config $config" || true
  } | while read -r pid; do
    kill "$pid" 2>/dev/null || true
  done
  rm -f "$pidfile"
}

# Address a client on the LAN should use to reach this machine. Worlds advertise
# it, so a joining client knows where to send gameplay traffic; without it the
# world hands out a documentation address that goes nowhere.
host_lan_ip() {
  local ip="" iface
  if [ "$(uname -s)" = Darwin ]; then
    iface=$(route -n get default 2>/dev/null | awk '/interface:/{print $2}')
    [ -n "$iface" ] && ip=$(ipconfig getifaddr "$iface" 2>/dev/null || true)
    [ -z "$ip" ] && ip=$(ipconfig getifaddr en0 2>/dev/null || true)
  else
    ip=$(ip -4 route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' || true)
  fi
  printf '%s' "$ip"
}

# Poll /status until two worlds are reachable with distinct network IDs.
#
# Stays quiet while there is progress, and explains itself when there is not:
# a router that never answers, a router process that died, a provider that never
# reconciled, or backends that no probe reached. `router_pid` is optional; when
# set, a dead process is reported immediately.
wait_for_lab() {
  echo "waiting for two reachable backends (timeout ${timeout}s)..."
  local started=$(date +%s)
  local deadline=$(( started + timeout ))
  local startup_grace=${LAB_STARTUP_GRACE:-10}
  local status="" silent_since="" unhealthy_since="" unreachable_since=""
  local reachable ids total summary=""

  while :; do
    status=$(curl -fsS "$status_url" 2>/dev/null || true)

    if [ -n "${router_pid:-}" ] && ! kill -0 "$router_pid" 2>/dev/null; then
      echo "lab FAILED: the router process exited" >&2
      echo "router log:" >&2
      router_logs >&2 || true
      return 1
    fi

    if [ -z "$status" ]; then
      silent_since=${silent_since:-$(date +%s)}
      if [ "$(( $(date +%s) - silent_since ))" -ge "$startup_grace" ]; then
        echo "lab FAILED: nothing answers $status_url after ${startup_grace}s" >&2
        echo "the router did not start, or another process owns the status port" >&2
        echo "router log:" >&2
        router_logs >&2 || true
        return 1
      fi
    else
      silent_since=""
      # grep exits 1 when there is no match; keep pipefail from aborting the wait.
      reachable=$(printf '%s' "$status" | grep -o '"reachable":true' | wc -l | tr -d ' ' || true)
      ids=$(printf '%s' "$status" | grep -o '"network_id":"[0-9]*"' | sort -u | wc -l | tr -d ' ' || true)
      total=$(printf '%s' "$status" | grep -o '"reachable":' | wc -l | tr -d ' ' || true)

      if [ "${reachable:-0}" -ge 2 ] && [ "${ids:-0}" -ge 2 ]; then
        printf '%s\n' "$status"
        echo "lab OK: ${reachable} reachable backends with ${ids} distinct network IDs"
        return 0
      fi

      if [ "${total:-0}" -ge 1 ] && [ "${reachable// /}" != "$summary" ]; then
        summary=${reachable// /}
        echo "  ${reachable:-0} of ${total:-0} backends reachable"
      fi

      if printf '%s' "$status" | grep -q '"ok":false'; then
        unhealthy_since=${unhealthy_since:-$(date +%s)}
        if [ "$(( $(date +%s) - unhealthy_since ))" -ge "$grace" ]; then
          echo "lab FAILED: a provider has not reconciled for ${grace}s" >&2
          echo "last status: $status" >&2
          echo "router log:" >&2
          router_logs >&2 || true
          echo "hint: the docker provider needs the socket's group; see README troubleshooting" >&2
          return 1
        fi
      else
        unhealthy_since=""
      fi

      # Providers are healthy but no probe is answered: the router can list the
      # worlds and cannot reach them.
      if [ "${reachable:-0}" -eq 0 ] && printf '%s' "$status" | grep -q '"provider":"'; then
        unreachable_since=${unreachable_since:-$(date +%s)}
        if [ "$(( $(date +%s) - unreachable_since ))" -ge "$grace" ]; then
          echo "lab FAILED: the router sees backends but no probe was answered" >&2
          echo "last status: $status" >&2
          echo "router log:" >&2
          router_logs >&2 || true
          echo "hint: check that the router can reach the address above on UDP 7551" >&2
          echo "      on macOS also check the terminal's Local Network permission, and set" >&2
          echo "      docker.published_ports when the runtime proxies container addresses" >&2
          return 1
        fi
      else
        unreachable_since=""
      fi
    fi

    if [ "$(date +%s)" -ge "$deadline" ]; then
      echo "lab FAILED: timed out after ${timeout}s" >&2
      echo "last status: ${status:-<none>}" >&2
      router_logs >&2 || true
      return 1
    fi
    sleep 5
  done
}

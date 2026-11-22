#!/usr/bin/env bash
# Start the two-world lab and wait until rustmine advertises both worlds.
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
compose_file="$here/docker-compose.lab.yaml"
status_url="http://127.0.0.1:9101/status"
timeout=${LAB_TIMEOUT:-900}

# The image runs as nonroot; the Docker socket is root:<gid> 660, so the
# router must join that group to use the Docker provider.
export DOCKER_GID=${DOCKER_GID:-$(stat -c '%g' /var/run/docker.sock 2>/dev/null || echo 999)}

docker compose -f "$compose_file" up -d

echo "waiting for two reachable backends (timeout ${timeout}s)..."
deadline=$(( $(date +%s) + timeout ))
status=""
while :; do
  status=$(curl -fsS "$status_url" 2>/dev/null || true)
  if [ -n "$status" ]; then
    # grep exits 1 when there is no match; keep pipefail from aborting the wait.
    reachable=$(printf '%s' "$status" | grep -o '"reachable":true' | wc -l | tr -d ' ' || true)
    reachable=${reachable:-0}
    ids=$(printf '%s' "$status" | grep -o '"network_id":"[0-9]*"' | sort -u | wc -l | tr -d ' ' || true)
    ids=${ids:-0}
    if [ "${reachable:-0}" -ge 2 ] && [ "${ids:-0}" -ge 2 ]; then
      printf '%s\n' "$status"
      echo "lab OK: ${reachable} reachable backends with ${ids} distinct network IDs"
      exit 0
    fi
  fi
  if [ "$(date +%s)" -ge "$deadline" ]; then
    echo "lab FAILED: timed out after ${timeout}s" >&2
    echo "last status: ${status:-<none>}" >&2
    docker compose -f "$compose_file" ps >&2 || true
    exit 1
  fi
  sleep 5
done

#!/usr/bin/env bash
# Start the two-world lab with the router in the packaged container image.
#
# This exercises the deployment shape the image ships with — nonroot, no
# capabilities, the socket's group — for hosts where a container can share the
# LAN interface. The default `just lab` runs the router on the host instead,
# which is what discovery needs on macOS, where containers live in a VM.
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
compose_file="$here/docker-compose.lab.yaml"
router_file="$here/docker-compose.lab-router.yaml"
image=rustmine:dev
status_url="http://127.0.0.1:9101/status"
timeout=${LAB_TIMEOUT:-900}
grace=${LAB_PROVIDER_GRACE:-20}

# shellcheck source=scripts/lab-lib.sh
. "$here/scripts/lab-lib.sh"

router_logs() {
  docker compose -f "$compose_file" -f "$router_file" logs --tail 20 rustmine
}

# Compose only builds when the image is missing, so a source change would leave
# the lab running an old router. Layers are cached, so a rebuild is cheap.
echo "building $image..."
docker build -q -t "$image" "$here" >/dev/null

socket_gid=$(derive_docker_gid "$image")
if [ -z "$socket_gid" ]; then
  echo "cannot read the group of /var/run/docker.sock, on the host or in a container;" >&2
  echo "export DOCKER_GID yourself" >&2
  exit 1
fi
export DOCKER_GID=$socket_gid
export LAB_ADVERTISE_IP=${LAB_ADVERTISE_IP:-$(host_lan_ip)}
if [ -z "$LAB_ADVERTISE_IP" ]; then
  echo "note: no LAN address found; worlds advertise 203.0.113.10 and no client can join" >&2
fi

# A router started by `just lab` owns the same ports.
if [ -f "$here/target/lab-router.pid" ]; then
  pid=$(cat "$here/target/lab-router.pid")
  kill "$pid" 2>/dev/null || true
  rm -f "$here/target/lab-router.pid"
fi

docker compose -f "$compose_file" -f "$router_file" up -d

wait_for_lab

#!/usr/bin/env bash
# Tear down the two-world lab: the router (native or container), both worlds, and
# the compose network.
#
# The worlds keep no volumes, so this discards their data; the next `just lab`
# starts them empty. Extra arguments go to `docker compose down` (for example
# `--rmi local`).
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
compose_file="$here/docker-compose.lab.yaml"
router_file="$here/docker-compose.lab-router.yaml"
config="$here/config/rustmine.lab.yaml"
pidfile="$here/target/lab-router.pid"
image=rustmine:dev

# shellcheck source=scripts/lab-lib.sh
. "$here/scripts/lab-lib.sh"

# Stop the router `just lab` started, so its ports are free.
stop_native_router "$config" "$pidfile"

# Teardown creates nothing, so the group only has to satisfy the compose file.
export DOCKER_GID=${DOCKER_GID:-$(derive_docker_gid "$image")}
export DOCKER_GID=${DOCKER_GID:-0}

docker compose -f "$compose_file" -f "$router_file" down --remove-orphans "$@"

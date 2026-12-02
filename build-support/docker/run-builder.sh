#!/usr/bin/env bash
# Start (or reuse) the persistent Oink Linux builder container.
#
# Usage:
#   build-support/docker/run-builder.sh            # create/start container
#   build-support/docker/run-builder.sh --rebuild  # force image rebuild
#
# The repository is mounted at /src; Cargo registry and target trees persist in
# named volumes so repeated builds stay incremental.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
image="oink-linux-builder"
container="oink-builder"

if [[ "${1:-}" == "--rebuild" ]]; then
    docker build -f "$repo_root/build-support/docker/linux-builder.Dockerfile" -t "$image" "$repo_root"
fi

if ! docker image inspect "$image" >/dev/null 2>&1; then
    docker build -f "$repo_root/build-support/docker/linux-builder.Dockerfile" -t "$image" "$repo_root"
fi

for vol in oink-cargo-home oink-cargo-target; do
    docker volume inspect "$vol" >/dev/null 2>&1 || docker volume create "$vol" >/dev/null
done

if docker container inspect "$container" >/dev/null 2>&1; then
    docker start "$container" >/dev/null
else
    docker run -d \
        --name "$container" \
        --restart unless-stopped \
        -e CARGO_HOME=/cargo-home \
        -e CARGO_TARGET_DIR=/cargo-target \
        -e CARGO_BUILD_JOBS=8 \
        --device /dev/uinput \
        -v /dev/input:/dev/input \
        -v "$repo_root:/src" \
        -v oink-cargo-home:/cargo-home \
        -v oink-cargo-target:/cargo-target \
        -w /src \
        "$image" sleep infinity >/dev/null
fi

echo "builder ready: docker exec -it $container bash"

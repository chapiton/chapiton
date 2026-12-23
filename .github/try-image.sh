#!/bin/sh
# Starts an image as people do, with the compose file of the project: try-image.sh IMAGE
# It must become healthy, stop cleanly, and stay small.
set -eu
cd "$(dirname "$0")/.."
image=$1
# In MB, once unpacked.
limit=20

books=$(mktemp -d)
chmod 755 "$books"
compose() {
    docker compose --project-name chapiton-test-start --file compose.yaml --file - "$@" <<END
services:
  chapiton:
    image: $image
    ports: !override ["127.0.0.1::7733"]
    volumes:
      - { type: bind, source: "$books", target: /books, read_only: true }
END
}
trap 'compose down --volumes; rmdir "$books"' EXIT

compose up --detach --wait --wait-timeout 60 || { compose logs; exit 1; }
container=$(compose ps --quiet chapiton)
size=$(($(docker export "$container" | wc -c) / 1000000))
compose stop
compose logs
code=$(docker inspect --format '{{.State.ExitCode}}' "$container")
echo "size $size MB (limit $limit), stopped with $code"
[ "$code" = 0 ] && [ "$size" -le "$limit" ]

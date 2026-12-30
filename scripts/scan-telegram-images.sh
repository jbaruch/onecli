#!/usr/bin/env bash
set -euo pipefail
# Weekly operator check. Pass the rebuilt local Telegram runtime image.
image=${1:?supply the rebuilt Telegram image name or ID}
dockerfile=$(dirname "$0")/../docker/gateway.Dockerfile
base=$(awk '$1 == "FROM" && $4 == "telegram-base" { print $2 }' "$dockerfile")
case "$base" in
    *@sha256:*) ;;
    *) echo 'Expected a pinned Telegram base in gateway.Dockerfile' >&2; exit 1 ;;
esac
trivy image --image-src remote --scanners vuln "$base"
trivy image --image-src docker --scanners vuln "$image"

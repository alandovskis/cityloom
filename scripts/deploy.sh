#!/bin/sh
# Builds, then uploads the site and the server to Railway: `just deploy`. postsubmit.yml runs the two halves in jobs of
# their own, so that nothing that builds can see the Railway token.
set -eu
cd "$(dirname "$0")/.."
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
./scripts/deploy-build.sh "$stage"
./scripts/deploy-upload.sh "$stage"

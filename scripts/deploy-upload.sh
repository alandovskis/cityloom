#!/bin/sh
# The second half of a deploy: uploads what scripts/deploy-build.sh put in STAGE to the cityloom service of the Railway
# project of the same name. It needs the Railway CLI, logged in or given RAILWAY_TOKEN.
#   scripts/deploy-upload.sh STAGE
# It is the only part that is given the token (postsubmit.yml's deploy job), so it builds nothing and runs nothing
# from STAGE.
set -eu
[ "$#" -eq 1 ] && [ -f "$1/cityloom_server" ] && [ -f "$1/Dockerfile" ] && [ -d "$1/web" ] ||
  { echo "usage: $0 STAGE (a folder scripts/deploy-build.sh filled)" >&2; exit 2; }
stage=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
# postsubmit.yml carries STAGE from one job to the next as an artifact, which keeps no file modes.
chmod 755 "$stage/cityloom_server"
# A failed upload is tried again, 4 attempts in all, after 30, 60 and 120 s (scripts/retry.sh). `railway up --ci` also
# fails when the build or the deploy on Railway fails, and a retry then uploads and builds the same files again: at
# worst a second deployment of them, which replaces the first.
./scripts/retry.sh 4 30 railway up "$stage" --path-as-root --ci \
  --project ae2bfc37-376c-4ff2-b11d-afa8f0c89b78 --environment production --service cityloom

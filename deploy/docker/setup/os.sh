#!/bin/sh
# What every image needs from the system.
set -e
corepack enable
apt-get update
apt-get install -y --no-install-recommends git openssh-client ca-certificates tini curl procps
rm -rf /var/lib/apt/lists/*

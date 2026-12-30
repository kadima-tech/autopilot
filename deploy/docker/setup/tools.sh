#!/bin/sh
# Agents run project builds and tests, so a worker carries a general toolchain.
set -e
apt-get update
apt-get install -y --no-install-recommends python3 make g++ ripgrep jq procps less unzip
rm -rf /var/lib/apt/lists/*

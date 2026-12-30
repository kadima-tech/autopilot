#!/bin/sh
# In a device agents may install what a job needs.
set -e
apt-get update
apt-get install -y --no-install-recommends sudo
rm -rf /var/lib/apt/lists/*
echo 'node ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/node
mkdir -p /data
chown node:node /data

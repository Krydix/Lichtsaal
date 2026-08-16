#!/bin/sh
set -eu

# Older images wrote the SQLite database and encryption key as root. Repair
# only the dedicated application-state volume, then run the server unprivileged.
if [ "$(id -u)" -eq 0 ]; then
    mkdir -p /data
    chown -R 1000:1000 /data
    exec su-exec 1000:1000 "$@"
fi

exec "$@"

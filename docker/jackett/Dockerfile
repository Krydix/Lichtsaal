ARG JACKETT_BASE_IMAGE=lscr.io/linuxserver/jackett:latest
FROM ${JACKETT_BASE_IMAGE}

COPY docker/jackett/run /etc/s6-overlay/s6-rc.d/svc-jackett/run
COPY docker/jackett/indexers /defaults/kodiyt-indexers
RUN chmod 0755 /etc/s6-overlay/s6-rc.d/svc-jackett/run

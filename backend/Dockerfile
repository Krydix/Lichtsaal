FROM golang:1.25-alpine AS build
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .
RUN CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /out/kodiyt-media ./cmd/media-server

FROM alpine:3.22
RUN apk add --no-cache ca-certificates su-exec \
    && addgroup -S -g 1000 kodiyt \
    && adduser -S -u 1000 -G kodiyt -h /app kodiyt
RUN mkdir -p /data && chown kodiyt:kodiyt /data
WORKDIR /app
COPY --from=build /out/kodiyt-media /usr/local/bin/kodiyt-media
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
RUN chmod 0755 /usr/local/bin/docker-entrypoint.sh
ENV KODIYT_MEDIA_ADDRESS=0.0.0.0:8096 KODIYT_MEDIA_DATA_DIR=/data
VOLUME ["/data"]
EXPOSE 8096
ENTRYPOINT ["docker-entrypoint.sh"]
CMD ["kodiyt-media"]

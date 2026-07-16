PNPM ?= pnpm
IMAGE ?= kodiyt-remote:local

.PHONY: install dev build start connector lint format-check go-format go-test check docker-up docker-down

install:
	$(PNPM) install

dev:
	@cd backend && go run ./cmd/media-server & media_pid=$$!; \
	node ./server/index.mjs & server_pid=$$!; \
	trap 'kill $$server_pid $$media_pid 2>/dev/null || true' EXIT INT TERM; \
	$(PNPM) dev

build:
	$(PNPM) build

start:
	$(PNPM) start

connector:
	$(PNPM) connector

lint:
	$(PNPM) lint

format-check:
	$(PNPM) format:check

go-format:
	cd backend && test -z "$$(gofmt -l .)"

go-test:
	cd backend && go test ./...

check: lint format-check build go-format go-test

docker-up:
	docker compose up --build -d

docker-down:
	docker compose down

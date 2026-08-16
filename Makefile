PNPM ?= pnpm
IMAGE ?= kodiyt-remote:local
VPN_ENV ?= .env.vpn
APP_ENV ?= .env

.PHONY: install dev build start connector lint format-check go-format go-test check docker-up docker-down docker-vpn-up docker-vpn-down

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

docker-vpn-up:
	test -f "$(APP_ENV)" || (echo "Application environment file not found: $(APP_ENV)" >&2; exit 1)
	test -f "$(VPN_ENV)" || (echo "VPN environment file not found: $(VPN_ENV)" >&2; exit 1)
	docker compose --env-file "$(APP_ENV)" --env-file "$(VPN_ENV)" -f compose.yml -f compose.vpn.yml up --build -d

docker-vpn-down:
	test -f "$(APP_ENV)" || (echo "Application environment file not found: $(APP_ENV)" >&2; exit 1)
	test -f "$(VPN_ENV)" || (echo "VPN environment file not found: $(VPN_ENV)" >&2; exit 1)
	docker compose --env-file "$(APP_ENV)" --env-file "$(VPN_ENV)" -f compose.yml -f compose.vpn.yml down

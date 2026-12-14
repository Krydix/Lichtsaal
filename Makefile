PNPM ?= pnpm
CARGO ?= cargo

.PHONY: install ui app run dev server test lint format-check check

install:
	$(PNPM) install

# The remote's web page, served by the app from dist/.
ui:
	$(PNPM) build

app: ui
	$(CARGO) build --release -p app

run: ui
	$(CARGO) run --release -p app

# The remote with live reload on http://localhost:4174; needs the app running.
dev:
	$(PNPM) dev

# Without a window, for example with Kodi as the player.
server: ui
	$(CARGO) run --release -p lichtsaal-server

test:
	$(PNPM) test
	$(CARGO) test --workspace

lint:
	$(PNPM) typecheck
	$(PNPM) lint
	$(CARGO) clippy --workspace --all-targets

format-check:
	$(PNPM) format:check

check: lint format-check ui test

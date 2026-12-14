PNPM ?= pnpm
CARGO ?= cargo

.PHONY: install ui app mac mac-installers benchmark-video run dev server test lint format-check check

install:
	$(PNPM) install

# Use the installed Vite binary so local builds also work offline.
ui:
	./node_modules/.bin/vite build

app: ui
	$(CARGO) build --locked --release -p app

mac: app
	./packaging/macos/bundle.sh

mac-installers: mac
	./packaging/macos/installers.sh

benchmark-video:
	bash packaging/macos/benchmark-video.sh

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

# Lichtsaal

## Mac test builds

- After every change to this project, run `make mac` from the repository root before handing it back. Run the relevant tests too. A successful Cargo build alone does not produce the test app.
- Deliver the freshly built `target/release/Lichtsaal.app` and link `target/release/Lichtsaal-macOS.zip` in the final response. If the build or verification fails, fix it or clearly report the blocker. Never present an older bundle as current.
- The Mac app starts the server and serves the phone remote itself. Keep the built remote in `Contents/Resources/ui` so Finder launches work from any directory. Do not start a second server alongside the app.
- Keep generated apps and archives under the ignored `target/` directory.

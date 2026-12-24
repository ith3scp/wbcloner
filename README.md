# WBCloner

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Release](https://github.com/ith3scp/wbcloner/actions/workflows/release.yml/badge.svg)](https://github.com/ith3scp/wbcloner/actions/workflows/release.yml)

A native desktop app that clones a static website into a single folder that works offline:
pages, stylesheets, scripts, images, fonts, media and JSON — rewritten to local paths, with a
small runtime shim that resolves URLs the original scripts build at runtime.

Built in Rust with the [Rune](https://github.com/anomalyco/rune) UI toolkit; no browser engine,
no Electron, no runtime dependencies.

## Download

Prebuilt Windows x64 binaries are attached to every
[GitHub Release](https://github.com/ith3scp/wbcloner/releases):

- `wbcloner-v<version>-windows-x64.zip` — contains `wbcloner.exe`, `README.md`, `LICENSE`
- `wbcloner-v<version>-windows-x64.zip.sha256` — SHA-256 checksum

Releases are built and published automatically by GitHub Actions
(`.github/workflows/release.yml`) on every push to `main` and on `v*` tags. The release tag is
`v` + the version in `Cargo.toml`; bumping that version and pushing to `main` creates the next
release.

## Features

- **Whole-site clone** — follows links in HTML, CSS, JS, JSON and sitemaps; optional cross-origin
  assets and JS-discovered links (both on by default).
- **Offline-ready output** — every reference is rewritten to a relative local path, and
  `_wb_shim.js` + `_wb_map.js` are injected so runtime-built URLs keep resolving locally.
- **Live progress** — status card with segmented progress, elapsed-time timeline of every fetched
  page, asset and error.
- **Results panel** — sidebar rail (Pages / Assets / Failed / Activity) with a live output timeline,
  scrollable lists and "Open site" / "Open folder" buttons.
- **Built-in preview server** — the finished clone opens in the default browser on
  `http://127.0.0.1:<port>/`. Modern sites (ES modules, `crossorigin` assets, `fetch()` of
  absolute paths) are blocked by browsers on `file://`, so the clone is served over HTTP.
- **Two appearances** — Dark (graphite) and Silver (brushed aluminium), switched from the title bar.
- **macOS-style title bar** — custom traffic lights on every platform.
- **CLI mode** — `wbcloner --clone <url>` for scripting.

## Requirements

- A recent Rust toolchain (edition 2024; Rust 1.85 or newer).
- Network access on the first build: the UI toolkit (`rune`) is pinned to a specific git revision.
- On Windows, `rc.exe` (Windows SDK) or `windres` (MinGW) for the embedded icon/version resource.

## Build

```sh
cargo build --release
```

The executable is `target/release/wbcloner.exe` (Windows) or `target/release/wbcloner`.
On Windows the icon and version information are embedded from `assets/app.rc` at build time
(`embed-resource` uses `rc.exe` from the Windows SDK or `windres` from MinGW).

Run the tests:

```sh
cargo test
```

## Usage

### Desktop app

1. Paste a site URL into the command bar (`https://example.com`).
2. Toggle `✓ assets` (download cross-origin assets) and `✓ js-links` (follow URLs discovered in
   scripts) if needed.
3. Press **Clone** (or `Enter`). **Stop** cancels the run; everything fetched so far is kept.
4. Watch the live timeline, then inspect **Pages**, **Assets**, **Failed** and the total size in
   the sidebar rail. When the run finishes the cloned site opens in your browser (served from a
   local preview server); **Open site** reopens it and **Open folder** reveals the output.

### Command line

```sh
wbcloner --clone https://example.com
wbcloner --clone https://example.com --no-external --no-js
```

The CLI prints the same log lines and exits with a non-zero code on failure.

### Where files are saved

- `WBCLONER_OUTPUT` environment variable, if set; otherwise
- `Downloads/WBCloner/<site>` inside the user's home folder (`%USERPROFILE%` on Windows, `$HOME`
  elsewhere).

Each site gets its own folder, e.g. `Downloads/WBCloner/example.com/` with `index.html` at its root.
When the start URL is a sub-folder (`https://example.com/previews/demo/1.0/`), the pages keep that
folder layout and a small root `index.html` is written that forwards to the real start page.

> Tip: open the clone through **Open site** rather than double-clicking `index.html`. Browsers block
> ES modules and `crossorigin` stylesheets on `file://`; the local preview server avoids that.

## Project layout

| Path | Purpose |
| --- | --- |
| `src/main.rs` | Rune UI: state, views, scenes, CLI entry point |
| `src/cloner.rs` | Crawl engine: queue, fetching, progress, shared snapshot |
| `src/extract.rs` | Reference extraction from HTML, CSS, JS and JSON |
| `src/rewrite.rs` | Rewriting references to local paths |
| `src/paths.rs` | URL → local path mapping and file-name rules |
| `src/shim.rs` | Offline runtime shim (`_wb_shim.js`, `_wb_map.js`) |
| `src/serve.rs` | Local static HTTP server used to preview the clone in a browser |
| `assets/` | App icon (`icon.svg`, `icon.png`, `icon.ico`) and Windows resource script |
| `build.rs` | Embeds the icon and version info into the Windows executable |

## Responsible use

WBCloner is meant for archiving sites you own, sites you have permission to copy, and content
that is freely licensed. Respect the target site's terms of service, `robots.txt`, copyright and
personal data. You are responsible for what you clone and how you use it.

## License

[MIT](LICENSE) © 2026 ith3scp

## Headless snapshots (development)

The UI can render itself to a PNG without opening a window from a debug build (Rune's tooling
arguments are compiled out of release builds), which is how every screen is checked:

```sh
cargo run -- --snap shot.png --scene done --size 1080x860 --settle
```

Scenes: `idle`, `running`, `done`, `silver`, `error`, `lights`, `pages`, `assets`, `failed`.
Add `--theme light` to render the Silver appearance for a scene.

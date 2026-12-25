# Wox.Plugin.Miniflux

A [Wox](https://github.com/Wox-launcher/Wox) WASM plugin for browsing, searching, previewing, and managing entries on your self-hosted [Miniflux](https://miniflux.app/) instance.

![Screenshot](images/screenshot.jpg)

## Features

- **Browse & Search**: Query your Miniflux entries directly with `mf`, with real-time search and feed source icons.
- **Filter & Sort**: Switch status (`Unread`, `Starred`, `All`, `Read`) and sort order (`Newest`, `Oldest`, `Recently Updated`) via query refinements.
- **Article Preview**: Toggle Markdown preview pane (split view or title-only list view).
- **Quick Actions**: Open original article, open in Miniflux, mark as read/unread, star/unstar, and copy link — with in-place status updates.
- **Homepage Widget**: Built-in `Miniflux Unread` list widget supporting `unread`, `starred`, or `all` filters and configurable article count.
- **Bilingual UI**: Supports English (`en_US`) and Simplified Chinese (`zh_CN`).
- **Cross-Platform**: Runs on Windows, macOS, and Linux via WASM (`MinWoxVersion: 2.5.2`).

## Installation

Install **Miniflux** from the Wox plugin store, or download `wox-plugin-miniflux.wox` from the [latest release](https://github.com/Myraxion/Wox.Plugin.Miniflux/releases/latest) and install it in Wox.

## Configuration

Open the plugin settings in Wox and configure:

| Setting | Default | Description |
| --- | --- | --- |
| **Server URL** | *(required)* | Base URL of your Miniflux server, e.g. `https://rss.example.com` |
| **API Key** | *(required)* | Created in Miniflux under **Settings → API Keys** |
| **Result Limit** | `30` | Maximum number of entries to fetch per query (`1–100`) |
| **Auto-mark as read on open** | `false` | Automatically mark unread entries as read when opening the original article |
| **Default View** | `Split Preview` | Show Markdown preview pane by default (`Split Preview` or `Title Only`) |

On first query, Wox will prompt you to authorize network access to your Miniflux server host.

## Usage & Hotkeys

Trigger the plugin with `mf` (or `mf <search query>`).

### Actions

| Action | Windows / Linux | macOS |
| --- | --- | --- |
| Open Original | `Enter` | `Enter` |
| Preview / Hide Article | `Ctrl+L` | `Cmd+L` |
| Mark as Read / Unread | `Ctrl+M` | `Cmd+M` |
| Star / Unstar | `Ctrl+S` | `Cmd+S` |
| Open in Miniflux / Copy Link | Action Panel | Action Panel |

### Refinements

| Filter | Windows / Linux | macOS |
| --- | --- | --- |
| Status (`Unread` / `Starred` / `All` / `Read`) | `Ctrl+Shift+T` | `Cmd+Shift+T` |
| Sort (`Newest` / `Oldest` / `Recently Updated`) | `Ctrl+Shift+O` | `Cmd+Shift+O` |

## Homepage Widget

Add the **Miniflux Unread** widget to your Wox homepage:

- **Filter**: `unread` (default), `starred`, or `all`
- **Article Count**: `1–30` (default `9`)
- Refreshes automatically every 5 minutes

## Development

### Prerequisites

- Rust with the `wasm32-wasip1` target:
  ```bash
  rustup target add wasm32-wasip1
  ```

### Build & Package

```bash
cargo build --release --target wasm32-wasip1
rm -rf dist wox-plugin-miniflux.wox
mkdir -p dist/images
cp plugin.json dist/plugin.json
cp target/wasm32-wasip1/release/wox_plugin_miniflux.wasm dist/plugin.wasm
cp images/app.svg dist/images/app.svg
(cd dist && zip -r ../wox-plugin-miniflux.wox .)
```

### Release

Pushing a version tag matching `v*` triggers `.github/workflows/release.yml`, which builds the WASM binary, packages `wox-plugin-miniflux.wox`, and publishes a GitHub Release automatically:

```bash
git tag v0.1.1
git push origin v0.1.1
```

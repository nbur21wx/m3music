# M3 Music

A desktop music player for macOS and Linux in Rust, built with [GPUI](https://www.gpui.rs) and styled with Material 3 Expressive.

## Features

- **Library** — scans a folder for audio files and groups them into Songs, Albums and Artists. Album and artist pages open with Play and Shuffle.
- **Material 3 Expressive UI** — spring-animated hover and press states, morphing shapes, and a wavy progress bar.
- **Dynamic color** — the whole UI takes its colors from the playing track's cover art, with a soft glow around the cover.
- **Search and streaming** — search YouTube and other sites through yt-dlp. Results can stream instantly or be downloaded into your library. Streaming is a toggle in Settings.
- **Lyrics** — time-synced lyrics that follow the song, with click-to-seek. They come from file tags, a `.lrc` file next to the song, or [LRCLIB](https://lrclib.net).

## Requirements

- macOS or Linux (Wayland/X11, Vulkan driver)
- [Rust](https://rustup.rs)
- [yt-dlp](https://github.com/yt-dlp/yt-dlp) and [ffmpeg](https://ffmpeg.org) for search, streaming and downloads: `brew install yt-dlp ffmpeg` (macOS) or `sudo pacman -S yt-dlp ffmpeg` (Arch)

## Run

```sh
cargo run --release              # uses the folder saved in Settings, or ~/Music
cargo run --release -- ~/Music   # or pass a folder
```

Shaders are compiled at runtime, so the Xcode Metal compiler is not needed.

## Keys

| Key | Action |
|---|---|
| `Space` | Play / pause |
| `←` / `→` | Previous / next track |
| `/` | Jump to search |
| `L` | Toggle lyrics |
| `Esc` | Close an album or artist page |
| `⌘O` / `Ctrl+O` | Open a folder |
| `⌘Q` / `Ctrl+Q` | Quit |

## Files

- Settings: `~/Library/Application Support/m3music/settings.json` (Linux: `~/.config/m3music/settings.json`)
- Lyrics cache: `~/Library/Caches/m3music/lyrics/` (Linux: `~/.cache/m3music/lyrics/`)
- Downloads: `<music folder>/yt-dlp/`

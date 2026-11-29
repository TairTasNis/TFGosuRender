# TFGosu Renderer

High-speed GPU (`wgpu` + WGSL) + hardware-accelerated FFmpeg (`NVENC`, `QSV`, `AMF`, `libx264`) **osu!standard** replay renderer built in Rust with both a **Tauri v2 + React** desktop GUI (`tfgosu-renderer`) and a full-featured **CLI** (`tfgosu-cli`).

---

## Features

- **GPU-Accelerated Rendering (`wgpu`)**:
  - 4x MSAA + optional 2x Supersampling Anti-Aliasing (`--ssaa 2`) + 4-level premultiplied texture atlas mipmaps.
  - Smooth high-resolution slider mesh tessellation with premultiplied alpha anti-aliased borders and snaking sliders.
  - Beatmap background video decoding (via FFmpeg), storyboards/backgrounds, and smooth 1000ms break fade transitions.
- **Accurate Gameplay & PP Simulation (`rosu-pp`)**:
  - Live and end-screen PP calculation using `rosu-pp`.
  - Approach rate fading, spinner rotation, slider tick/repeat/sliderbreak detection (with toggleable sliderbreak crosses), hit error bar, combo bursts, key counter, and end screen (default 5s).
- **Full osu! Skin Compatibility**:
  - Supports `.osk` archives, extracted skin directories, custom `skin.ini` prefixes/colours/fonts, `osu!lazer` / `osu! argon` / `osu! argon pro` skin components & layouts, and a zero-dependency **built-in procedural `osu! argon` skin** fallback (`--skin builtin`).
- **Replay & Beatmap Acquisition**:
  - Local `.osr` files, automatic osu! beatmap mirror download (`.osz` / `.osu`), plus osu! profile score lookup (`best`, `recent`, `pinned`, `firsts`), browser download fallback, and osu! API v2 OAuth2 (`authorization_code` + `refresh_token` / `client_credentials`).
- **Fast Video + Audio Pipeline**:
  - Streams raw BGRA GPU frames + mixed music/hitsound/applause WAV directly into `ffmpeg` with H.264 presets (`auto`, `nvenc`, `qsv`, `amf`, `libx264`), resolutions from `144p` to `1440p` / custom `WxH`, and custom FPS (`1..480`).

---

## Workspace Structure

```text
TFGosu_renderer/
├── crates/
│   ├── osu-renderer-core/   # Core .osr parser, beatmap/replay sim, PP, skin loader, wgpu renderer, FFmpeg muxer
│   └── tfgosu-cli/          # Full-featured CLI (`tfgosu-cli`) exposing all render & inspection controls
├── src/                     # Tauri v2 React + TypeScript frontend
├── src-tauri/               # Tauri v2 desktop backend (`tfgosu-renderer`)
├── Cargo.toml               # Rust workspace manifest
└── package.json             # Frontend scripts & dependencies
```

---

## Prerequisites

- **Rust toolchain** (1.85+ / Edition 2024 support)
- **Node.js + npm** (only required for building the Tauri desktop GUI)
- **FFmpeg** on `PATH` (for H.264 encoding, audio mixing, and beatmap background video decoding)

---

## Building

### CLI Only (`tfgosu-cli`)

```bash
cargo build --release -p tfgosu-cli
```

Binary output: `target/release/tfgosu-cli.exe` (or `target/release/tfgosu-cli` on Unix).

### Desktop GUI (`tfgosu-renderer`)

```bash
npm install
npm run tauri build
```

Run in development mode:

```bash
npm run tauri dev
```

---

## CLI Usage (`tfgosu-cli`)

### Subcommands

| Command | Description |
|---|---|
| `render` | Render a local `.osr` replay or online user score to an H.264 `.mp4` video |
| `preview` | Render a single gameplay or end-screen `.png` frame |
| `lookup` | List available scores on an osu! user's profile |
| `inspect` | Parse `.osr` and run beatmap/PP simulation without rendering video |
| `skin-info` | Inspect `.osk`, skin folder, or `"builtin"` skin metadata & HUD components |
| `skins` | Discover local `.osk` and folder skins |
| `encoders` | Probe FFmpeg and available H.264 encoders (`h264_nvenc`, `h264_qsv`, `h264_amf`, `libx264`) |
| `oauth` | Authenticate with osu! OAuth2 and store tokens for GUI + CLI reuse |
| `default-config` | Print default `RenderConfig` JSON template |

### Quick Examples

Render a local replay with the built-in Argon skin at 1080p 60fps (`2x SSAA`):

```bash
tfgosu-cli render path/to/replay.osr --skin builtin --resolution 1080p --fps 60 --ssaa 2 -o output.mp4
```

Render at 144fps `2k` with an `.osk` skin using NVENC and custom dim/volumes:

```bash
tfgosu-cli render path/to/replay.osr \
  --skin "path/to/skin.osk" \
  --resolution 2k \
  --fps 144 \
  --encoder nvenc \
  --cq 14 \
  --dim 85 \
  --cursor-size 1.15 \
  --music-volume 0.7 \
  --hitsound-volume 0.9 \
  -o replay_2k_144fps.mp4
```

Render a user's top #1 score (auto-downloading or picking local `.osr`) with toggles:

```bash
tfgosu-cli lookup --user ttfotg --category best
tfgosu-cli render --user ttfotg --best 1 --category best --browser-download --no-video --no-slider-break-cross -o top1.mp4
```

Generate a quick PNG preview at 45% map progress or the end screen:

```bash
tfgosu-cli preview path/to/replay.osr --skin builtin --resolution 720p --progress 0.45 -o frame.png
tfgosu-cli preview path/to/replay.osr --skin builtin --end-screen-frame -o endscreen.png
```

Use a reusable JSON config template:

```bash
tfgosu-cli default-config > config.json
tfgosu-cli render path/to/replay.osr --config-json config.json --fps 120 -o custom.mp4
```

### All Render & Visual Settings

- **Video & AA**: `--resolution <144p|360p|720p|1080p|2k|1440p|WxH>`, `-W/--width`, `-H/--height`, `--fps <1..480>`, `--ssaa <1|2>`, `--encoder <auto|nvenc|qsv|amf|libx264>`, `--cq <0..51>`
- **Appearance & Audio**: `--dim <0.0..1.0|0..100%>`, `--cursor-size <0.2..4.0>`, `--end-screen <SECONDS>`, `--music-volume <0.0..1.0>`, `--hitsound-volume <0.0..1.0>`
- **Boolean Toggles** (`--<flag>` / `--no-<flag>`):
  - `--pp` / `--no-pp`
  - `--hit-error` / `--no-hit-error`
  - `--key-counter` / `--no-key-counter`
  - `--combo-burst` / `--no-combo-burst`
  - `--slider-break-cross` / `--no-slider-break-cross`
  - `--video` / `--no-video`
  - `--snaking-sliders` / `--no-snaking-sliders`
  - `--hit-lighting` / `--no-hit-lighting`
  - `--ignore-beatmap-colors` / `--no-ignore-beatmap-colors`
  - `--ignore-beatmap-hitsounds` / `--no-ignore-beatmap-hitsounds`
- **Replay/Beatmap Source**: positional `[REPLAY_OSR]` or `-r/--replay`, `-u/--user`, `--score-id`, `--best`, `--category`, `--beatmapset-id`, `--osu-file`, `--cache-dir`, `--scan-dir`, `--oauth-token`, `--client-id`, `--client-secret`, `--browser-download`

Run `tfgosu-cli render --help` for full option details.

---

## Testing

```bash
cargo test --workspace
```

*(Note: `test_render_full_mp4_e2e` is marked `#[ignore]` and requires local sample replays + FFmpeg.)*

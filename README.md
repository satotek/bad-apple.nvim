# bad-apple.nvim

A buffer-native video experiment for Neovim, backed by a small Rust engine.
It does not run a terminal UI inside Neovim and does not require Deno, Bun, or
ffmpeg during playback.

The project currently provides:

- `bav-format`: the indexed BAV3 keyframe and XOR-run delta format;
- `bav-encode`: a dependency-free P5 PGM sequence encoder;
- `bav-engine`: real-time scaling, Braille rendering, and changed-row output;
- `bav-wasm`: WebAssembly bindings for browser Braille rendering;
- a Lua client that applies row patches to a regular Neovim scratch buffer.

## Requirements

For development:

- Neovim 0.11 or newer
- Rust and Cargo

For playback:

- Neovim 0.11 or newer
- `curl` and `ffmpeg` during the one-time local media generation

Normal playback after that only needs Neovim and the locally generated assets.
It does not require Rust, ffmpeg, Deno, Bun, Node.js, or a compression tool.

## Installation

With lazy.nvim:

```lua
{
  "satotek/bad-apple.nvim",
  config = true,
}
```

Run the player:

```vim
:BadApple
```

On first use, the plugin downloads the platform-specific Rust player and
encoder, then downloads the source PV to your machine and uses `ffmpeg` to
generate the high-resolution BAV3 movie and MP3 audio locally. No movie or
audio asset is distributed in this repository or its GitHub Releases. Files are stored under `stdpath("data")/bad-apple.nvim`, outside the plugin
checkout. Run `:BadAppleInstall!` to force a fresh re-download and conversion.

## Development setup

Build the engine:

```sh
cargo build -p bav-engine
```

Load a local checkout with lazy.nvim:

```lua
{
  dir = vim.fn.expand("~/ghq/github.com/satotek/bad-apple.nvim"),
  config = function()
    require("bad-apple").setup({
      engine_path = vim.fn.expand("~/path/to/bav-engine"),
      movie_path = vim.fn.expand("~/path/to/movie.bav"),
    })
  end,
}
```

During local development, `target/debug/bav-engine` is detected automatically
when neither `engine_path` nor a `bav-engine` executable on `PATH` is found.

## Usage

```vim
:BadApple
:BadApple float
:BadApple tab
:BadApplePlay ~/.local/share/bad-apple/movie.bav.gz
:BadApplePlay /path/to/any-video.mp4
:BadAppleInstall!
:checkhealth bad-apple
```

When `:BadApplePlay` receives a non-BAV video file (such as `.mp4`, `.mkv`, or
`.webm`), it converts and caches a BAV3 `.bav.gz` (and audio if present) under
`stdpath("cache")/bad-apple.nvim` using `bav-encode` and `ffmpeg`, then plays it
immediately.

Optional setup defaults:

```lua
require("bad-apple").setup({
  open = "current", -- "current" | "float" | "tab"
  style = "braille", -- "braille" (2x4 dots) | "block" (1x2 half-blocks)
  theme = "default", -- "default" | "mono" | "crt" | "amber" | "touhou"
  invert = "auto", -- "auto" (invert on light background) | true | false
  dither = false, -- 4x4 Bayer dithering for area-averaged scaling
  loop = false, -- loop playback when reaching the end
  close_on_end = true, -- false pauses on the final frame for replay
  speed = 1.0, -- playback speed (0.25 .. 4.0)
  volume = 1.0, -- audio volume (0.0 .. 2.0)
  show_fps = false, -- show measured FPS and frame index in winbar
  hide_cursor = true, -- hide cursor while the player buffer is active
  cell_aspect = 0.5, -- terminal cell width/height ratio
  winbar = true, -- progress bar, timecode, and key hints
  float = { width = 0.85, height = 0.85, border = "rounded" },
})
```

Highlight groups `BadAppleCanvas` (linked to `Normal`), `BadAppleBar` (linked to
`StatusLine`), and `BadAppleCursor` (`blend = 100`) can be customized with
`:highlight`.

Inside the player buffer:

- `<Space>` pauses or resumes playback (replays from start if stopped at the end).
- `m` toggles audio mute.
- `+` / `=` and `-` adjust volume by 10% (0%–200%).
- `[` and `]` adjust playback speed by 0.25x (0.5x–2.0x).
- `h` / `l` seek backward / forward five seconds.
- `0`–`9` jump to 0%–90% of the movie.
- `r` restarts from the beginning.
- `L` toggles looping playback.
- `s` switches between Braille (`⣿`) and half-block (`▀▄█`) rendering.
- `i` toggles black/white inversion (video area only; letterbox stays dark).
- `d` toggles 4x4 Bayer dithering.
- `c` cycles color theme presets (`default` / `mono` / `crt` / `amber` / `touhou`).
- `f` toggles measured FPS and frame stats in `winbar`.
- `?` toggles the floating keybind help overlay.
- `q` stops playback and closes the buffer.

## Encoding

`bav-encode` intentionally accepts simple binary PGM images rather than video.
This keeps video codecs and media tools outside the core format and player.

```sh
cargo run -p bav-encode -- movie.bav.gz 30 frames/*.pgm
```

When the output path ends in `.gz`, `bav-encode` writes a gzip-compressed BAV3
file, and `bav-engine` transparently decompresses `.bav.gz` files on open.

Every input image must use the P5 format, 8-bit samples, and the same size.
Pixels with a value of at least 128 become lit bits.

## BAV3 format

The file starts with fixed metadata and ends with an index table. Each indexed
one-second chunk starts with a full keyframe and stores subsequent frames as XOR
runs relative to the previous frame. Seeking therefore decodes at most one small
chunk instead of scanning the movie from the beginning.

The Rust engine reconstructs source frames, scales them directly from packed
1-bit pixels, converts each 2x4 dot group to one Unicode Braille character,
and sends only changed UTF-8 rows to Neovim over a length-prefixed protocol.
The release movie is generated at 480x360 from the source PV. Audio is decoded
inside the Rust engine, and its playback position drives video frame selection.
If no audio device is available, playback continues silently.
The Lua client also tracks the player window size and asks the engine to
rerender the current frame when the window changes.

## Test

```sh
cargo fmt --all -- --check
cargo test --workspace
cargo build -p bav-engine

BAD_APPLE_TEST_ENGINE=$PWD/target/debug/bav-engine \
BAD_APPLE_TEST_MOVIE=/path/to/test.bav \
  nvim --headless -u NONE -l tests/player.lua
```

## Release assets

Tagged releases publish only the Rust player and encoder binaries for Apple
Silicon macOS, x86-64 Linux, and ARM64 Linux. The source PV, derived BAV3 movie,
and MP3 audio are never included. Media conversion happens on the user's own
machine during the first run.

See [NOTICE.md](NOTICE.md) for source and attribution information.

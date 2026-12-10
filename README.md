# rst

A terminal emulator written in Rust. It started as a port of [st](https://st.suckless.org/)
(the suckless terminal) with a few patches on top, but instead of Xlib it draws
everything with OpenGL on top of winit, so it runs natively on Wayland.

It doesn't aim to match st feature for feature, and the code is moving away
from a straight C translation toward idiomatic Rust.

![rst running fastfetch](assets/screenshots/rst.png)

Work in progress, not yet ready as a daily driver.

## What works

- Most of the escape sequences st handles: cursor movement, scrolling regions,
  alt screen, SGR colors (16 / 256 / truecolor), bracketed paste, etc.
- Bold, italic, underline (straight, double, curly, dotted, dashed, with color),
  strikethrough
- Font fallback through fontconfig, shaping with rustybuzz, color emoji
- Box drawing characters drawn by the renderer instead of the font
- Zoom with `Ctrl+Shift+=`, `Ctrl+Shift+-`, reset with `Ctrl+Shift+Home`

## What doesn't (yet)

- Mouse: no selection, no mouse reporting
- Clipboard
- Sixel and kitty image protocols
- Command line arguments, everything is configured in `src/config.rs`

## Building

You need a Rust toolchain (edition 2024), plus fontconfig, freetype and an
OpenGL/EGL driver.

On Arch (this might change in the future):

```sh
sudo pacman -S --needed base-devel rust fontconfig freetype2 mesa wayland libxkbcommon
# the fonts the default config uses
sudo pacman -S --needed ttf-cascadia-code-nerd ttf-nerd-fonts-symbols noto-fonts-emoji
```

```sh
cargo build --release
./target/release/rst
```

## Configuration

Like st, there's no config file. Edit `src/config.rs` (fonts, colors, shell,
opacity, ...) and rebuild. There might be one in the future.

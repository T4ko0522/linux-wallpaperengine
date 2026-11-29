# Linux Wallpaper Engine

[日本語](README.ja.md)

This project is a fork of [Almamu/linux-wallpaperengine](https://github.com/Almamu/linux-wallpaperengine).

Play Wallpaper Engine Scene, Video, and Web wallpapers on Linux.

## What this fork changes

- **Built-in GUI.** `wallpaperengine-gui` brings downloaded Steam Workshop and local wallpapers into one library. You can preview a wallpaper without interrupting desktop playback, then apply it to a display.
- **Rust CLI and playback daemon.** The CLI and GUI control the same background process. Wallpapers keep playing after you close the GUI, and saved display assignments can be restored at login.
- **Scene rendering.** Rust prepares Scene assets and handles part of the scene evaluation. Supported scenes render directly in Rust, and other scenes use the C++ renderer inherited from upstream.
- **Nix distribution.** The flake packages the CLI and GUI together.

## 📦 System requirements

- Desktop playback in this fork requires a Wayland compositor with layer-shell support. Upstream also supports X11 desktops. [Upstream system requirements](https://github.com/Almamu/linux-wallpaperengine/blob/main/README.md#-system-requirements)
- Playback in a standalone window requires Xwayland.

## ❄️ Install with Nix

### Binary cache (optional)

```ini
extra-substituters = https://nix.t4ko.pet
extra-trusted-public-keys = nix.t4ko.pet-1:0eRO18L1/5diWYWboKKPTejQGhGCHNITwELiUaX7Kps=
```

When no cached build matches, Nix builds the package from source.

### Install the CLI and GUI

```sh
nix profile install 'git+https://github.com/T4ko0522/linux-wallpaperengine.git?ref=main#rust-app'
```

Launch the GUI with `wallpaperengine-gui`, or run `wallpaperengine-app --help` for CLI options.

Use `nix run` to try the GUI without adding it to your profile.

```sh
nix run 'git+https://github.com/T4ko0522/linux-wallpaperengine.git?ref=main#gui'
```

## 🚀 Getting started

### Get wallpapers

Download wallpapers from the Steam Workshop or use a local wallpaper folder containing `project.json`. Some Scene wallpapers also need the `assets` directory from the Steam installation of Wallpaper Engine.

### Use the GUI

1. Launch `wallpaperengine-gui` and select a wallpaper from the library. For a local wallpaper, choose **Open folder**.
2. Check the preview, select a display, and click **Apply wallpaper**.

To restore your wallpapers when you sign in, enable **Start at login** in the GUI. If your desktop does not load the package's XDG Autostart entry, configure your session to run `wallpaperengine-app --autostart` at login.

To cap active GPU memory, enable **Limit GPU memory** under **Rendering** in Settings and enter a limit in MiB. The cap is disabled by default.

## 🧰 CLI usage

### Examples

Apply a downloaded Workshop wallpaper to one display. Replace `DP-1` and `1234567890` with your display name and Workshop ID.

```sh
wallpaperengine-app --screen-root DP-1 --bg 1234567890
```

Span two displays with a wallpaper from a local folder.

```sh
wallpaperengine-app --screen-span DP-1,HDMI-A-1 --bg /path/to/wallpaper
```

### Common options

| Option | Description |
| --- | --- |
| `--screen-root OUTPUT` | Play a wallpaper on one display. |
| `--screen-span OUTPUT,OUTPUT,...` | Span one wallpaper across multiple displays. |
| `--bg ID_OR_PATH` | Select a downloaded Workshop item or a local wallpaper folder. |
| `--window XxYxWIDTHxHEIGHT` | Play in a standalone Xwayland window. |
| `--fps FPS` | Limit the frame rate to 1–60 FPS. The default is 30. |
| `--silent` | Mute wallpaper audio. |
| `--status` | Show the current playback status. |

Run `wallpaperengine-app --help` to see more options.

## 🛠️ Development

See the [development guide](docs/DEVELOPMENT.md) (in Japanese) for build and test instructions. The project is licensed under [GPL-3.0-only](LICENSE).

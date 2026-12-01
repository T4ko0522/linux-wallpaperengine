# Linux Wallpaper Engine

[日本語](README.ja.md)

This project is a fork of [Almamu/linux-wallpaperengine](https://github.com/Almamu/linux-wallpaperengine).

Play Wallpaper Engine Scene, Video, and Web wallpapers on Linux. This fork focuses on improving wallpaper rendering compatibility, reimplementing components in Rust, and integrating a GUI.

## What this fork changes

### Supported wallpaper types

| Wallpaper type | Upstream | This project |
| --- | --- | --- |
| Scene (2D / 3D) | Supported (some rendering and feature limitations) | Supported, with rendering compatibility improvements |
| Video | Supported | Supported |
| Web (HTML / CSS / JavaScript) | Supported (significant rendering issues with some wallpapers) | Supported, with a reimplemented rendering pipeline |
| Application | Not supported | Not supported |

User properties, mouse input, audio spectrum data, and MPRIS media information and album artwork integration are also supported.

Not all wallpapers are guaranteed to behave identically to Wallpaper Engine on Windows. See the [compatibility notes](docs/rewrite/COMPATIBILITY.md) for details.

### Other features

- **Built-in GUI.** `wallpaperengine-gui` brings downloaded Steam Workshop and local wallpapers into one library. You can preview a wallpaper without interrupting desktop playback, then apply it to a display.
- **Rust CLI and playback daemon.** The CLI and GUI control the same background process. Wallpapers keep playing after you close the GUI, and saved display assignments can be restored at login.
- **Nix distribution.** The flake packages the CLI and GUI together.

## 📦 System requirements

- Desktop playback in this fork requires a Wayland compositor with layer-shell support.
- Playback in a standalone window requires Xwayland.

## ❄️ Install on NixOS

### Add the flake input

Add the following to the `inputs` in your `flake.nix`.

```nix
inputs.linux-wallpaperengine.url = "github:T4ko0522/linux-wallpaperengine";
```

### Add the package

Add the following to a NixOS module such as `configuration.nix`.

```nix
{ inputs, pkgs, ... }:

{
  environment.systemPackages = [
    inputs.linux-wallpaperengine.packages.${pkgs.stdenv.hostPlatform.system}.rust-app
  ];
}
```

Pass `inputs` to your modules through `specialArgs` in `nixpkgs.lib.nixosSystem`.

```nix
specialArgs = { inherit inputs; };
```

### Binary cache (optional)

To avoid building from source when a cached build is available, add the following settings.

```nix
{
  nix.settings = {
    extra-substituters = [
      "https://nix.t4ko.pet"
    ];

    extra-trusted-public-keys = [
      "nix.t4ko.pet-1:0eRO18L1/5diWYWboKKPTejQGhGCHNITwELiUaX7Kps="
    ];
  };
}
```

Launch the GUI with `wallpaperengine-gui`, or run `wallpaperengine-app --help` for CLI options.

## 🚀 Getting started

### Get wallpapers

Download wallpapers from the Steam Workshop or use a local wallpaper folder containing `project.json`. Some Scene wallpapers also need the `assets` directory from the Steam installation of Wallpaper Engine.

### GUI

1. Launch `wallpaperengine-gui` and select a wallpaper from the library. For a local wallpaper, choose **Open folder**.
2. Check the preview, select a display, and click **Apply wallpaper**.

To restore your wallpapers when you sign in, enable **Start at login** in the GUI. If your desktop does not load the package's XDG Autostart entry, configure your session to run `wallpaperengine-app --autostart` at login.

To cap active GPU memory, enable **Limit GPU memory** under **Rendering** in Settings and enter a limit in MiB. The cap is disabled by default.

## CLI usage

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

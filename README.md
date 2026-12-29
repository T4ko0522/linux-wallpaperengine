# Linux Wallpaper Engine

[日本語](README.ja.md)

This project is a fork of [Almamu/linux-wallpaperengine](https://github.com/Almamu/linux-wallpaperengine).

Thank you to [Almamu](https://github.com/Almamu) and everyone who contributed to the original project for bringing Wallpaper Engine wallpapers to Linux and laying the groundwork for this fork.

Play Wallpaper Engine Scene, Video, and Web wallpapers on Linux. This fork focuses on improving wallpaper rendering compatibility, reimplementing components in Rust, and integrating a GUI.

## What this fork changes

### Supported wallpaper types

| Wallpaper type |  Almamu/linux-wallpaperengine| This project |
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

## Rendering and performance comparison

[Almamu a0ddce5](https://github.com/Almamu/linux-wallpaperengine/commit/a0ddce586e9ff12e9d31ca6b103f6036cc1b68fe) and [this fork v1.1.11](https://github.com/T4ko0522/linux-wallpaperengine/tree/v1.1.11) ran with `--scaling fill` for these screenshots. Separate captures can show different moments in the animation. Click an image for the full frame.

| Scene | Almamu | This fork |
| --- | --- | --- |
| [Girl in the courtyard](https://steamcommunity.com/sharedfiles/filedetails/?id=3583954054)<br>The garden and the girl replace the white and gray blocks. | [![Girl in the courtyard (Almamu)](docs/benchmarks/garden-almamu.png)](docs/benchmarks/garden-almamu.png) | [![Girl in the courtyard (T4ko)](docs/benchmarks/garden-t4ko.png)](docs/benchmarks/garden-t4ko.png) |
| [Stargazing Arona](https://steamcommunity.com/sharedfiles/filedetails/?id=2901582518)<br>Upstream, parts of the face, hair and halo float apart. This fork aligns them, but a white square remains near the center. | [![Stargazing Arona (Almamu)](docs/benchmarks/arona-almamu.png)](docs/benchmarks/arona-almamu.png) | [![Stargazing Arona (T4ko)](docs/benchmarks/arona-t4ko.png)](docs/benchmarks/arona-t4ko.png) |
| [Hoshi-yoku](https://steamcommunity.com/sharedfiles/filedetails/?id=2932157836)<br>The streaks around the character appear black upstream and glow blue in this fork. | [![Hoshi-yoku (Almamu)](docs/benchmarks/hoshi-yoku-almamu.png)](docs/benchmarks/hoshi-yoku-almamu.png) | [![Hoshi-yoku (T4ko)](docs/benchmarks/hoshi-yoku-t4ko.png)](docs/benchmarks/hoshi-yoku-t4ko.png) |
| [Wakaba Mutsumi](https://steamcommunity.com/sharedfiles/filedetails/?id=3558034522)<br>This fork draws the eye that is missing in the upstream capture. | [![Wakaba Mutsumi (Almamu)](docs/benchmarks/mutsumi-almamu.png)](docs/benchmarks/mutsumi-almamu.png) | [![Wakaba Mutsumi (T4ko)](docs/benchmarks/mutsumi-t4ko.png)](docs/benchmarks/mutsumi-t4ko.png) |
| [Robin – Flower field](https://steamcommunity.com/sharedfiles/filedetails/?id=3417957645)<br>The image reaches the top and right edges. | [![Robin – Flower field (Almamu)](docs/benchmarks/robin-almamu.png)](docs/benchmarks/robin-almamu.png) | [![Robin – Flower field (T4ko)](docs/benchmarks/robin-t4ko.png)](docs/benchmarks/robin-t4ko.png) |

### Selected performance results

Each cell shows **Almamu → this fork**. The benchmark used **default scaling → `fill`**, so the results include the effect of scaling. With these settings, this fork delivered 24% more FPS on Lamia and 18% more on The girl under the reed. Both 4K 60 FPS videos stayed near the 30 FPS cap with 16–22% lower CPU usage in this fork.

| Wallpaper | FPS | CPU (%) | RSS (MiB) |
| --- | ---: | ---: | ---: |
| [Lamia](https://steamcommunity.com/sharedfiles/filedetails/?id=3415680813) | 21.9 → 27.0 | 1,594 → 1,623 | 1,060 → 997 |
| [The girl under the reed](https://steamcommunity.com/sharedfiles/filedetails/?id=3671993849) | 23.1 → 27.2 | 1,722 → 1,682 | 977 → 935 |
| [Lonely Cat](https://steamcommunity.com/sharedfiles/filedetails/?id=3299228616) | 1.1 → 3.2 | 2,164 → 2,166 | 3,133 → 832 |
| [Arknights](https://steamcommunity.com/sharedfiles/filedetails/?id=3720432458) | 29.6 → 29.6 | 1,070 → 831 | 773 → 514 |
| [Lemon Giri](https://steamcommunity.com/sharedfiles/filedetails/?id=3549235003) | 29.8 → 30.0 | 1,102 → 923 | 751 → 507 |

On Lonely Cat, this fork used 73% less resident memory but still ran at only 3.2 FPS. The performance table draws on a separate benchmark of 17 wallpapers in the green group, excluding a 4K 120 FPS video that stalled in this fork.

[Measurements](docs/benchmarks/green.csv) used headless Sway and Mesa llvmpipe on a Core i7-14700F at 1280 × 720 with hardware decoding off. Each value averages two 5-second runs in opposite order after a 3-second warm-up. FPS counts buffers submitted to Wayland. CPU and RSS cover the renderer process, with 100% CPU equal to one logical core.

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

To free resources when VRAM runs low, enable **Rendering → Suspend on low VRAM** or set `playback.low_vram.enabled` to `true`. By default, desktop wallpapers keep their last frame after 5 seconds below 2 GiB free and resume after 30 seconds at or above 5 GiB. If restarting immediately brings free VRAM below the lower threshold, the resume threshold increases to account for the shortfall for up to 5 minutes. The feature is off by default and requires `GL_NVX_gpu_memory_info` on the rendering GPU.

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
| `--suspend-on-low-vram` | Enable automatic suspension. To customize the thresholds and delays, use `--suspend-on-low-vram=2048,5,5120,30` (suspend MiB, seconds, resume MiB, seconds). |
| `--silent` | Mute wallpaper audio. |
| `--status` | Show the current playback status. |

Run `wallpaperengine-app --help` to see more options.

### Configuration and restore

General and playback settings live in `$XDG_CONFIG_HOME/linux-wallpaperengine/config.json` (by default `~/.config/linux-wallpaperengine/config.json`). Use `--daemon --config PATH` to select another file.

```json
{
  "version": 1,
  "general": { "fade_ms": 200 },
  "playback": { "fps": 60, "audio_enabled": false },
  "outputs": { "DP-2": { "scaling": "fit", "playback": { "fps": 30 } } }
}
```

Per-output values override common settings, which override built-in defaults. A span uses the settings of the first output in lexicographic order for the whole surface. Selection flags such as `--fps` take precedence until restart or reselection. A read-only file blocks settings writes and allows temporary overrides only for fields omitted from the file.

Use `--check-config PATH` to validate a file, `--reload` to reload edits, and `--dump-config` to inspect effective settings without temporary overrides. For writable files, `--set-config '{"playback":{"fps":45}}'` updates just the specified fields.

Output assignments, playback state, GUI state and per-project edits live in `$XDG_STATE_HOME/linux-wallpaperengine/` (by default `~/.local/state/linux-wallpaperengine/`). Outputs showing the same project share its edits. Add `--reset-property NAME` when selecting a wallpaper to restore the author's default for that property.

## 🛠️ Development

See the [development guide](docs/DEVELOPMENT.md) (in Japanese) for build and test instructions. The project is licensed under [GPL-3.0-only](LICENSE).

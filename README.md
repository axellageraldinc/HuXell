<p align="center">
  <img src="assets/huxell-banner.png" alt="HuXell — Linux Performance Overlay" width="100%" />
</p>

# HuXell

> A lightweight, Frame-Generation-safe performance overlay for Linux (Wayland / KDE Plasma), written in Rust + a tiny read-only C Vulkan stopwatch layer.

## Why HuXell?

Traditional in-game overlays (like MangoHud or Steam Overlay) inject GPU rendering code directly into a game's Vulkan swapchain. On Linux + Proton + NVIDIA when **DLSS / FSR Frame Generation** or **NVIDIA Reflex** is active, drawing inside the game's swapchain frequently causes black screens, freezes, or frame-pacing stutter.

**HuXell** splits monitoring into two isolated components so **nothing ever draws inside your game**:

1. **Read-Only Vulkan Stopwatch (`libhuxell_vk_x86_64.so`)** — Opt-in via `HUXELL=1 %command%`. Never allocates GPU memory, never touches swapchain images, never draws, and never limits frames. It only writes a `CLOCK_MONOTONIC` timestamp into lock-free shared memory (`/dev/shm/huxell-frames`) when `vkQueuePresentKHR` passes by.
2. **Standalone Wayland Overlay Daemon (`huxell-overlay`)** — Renders a click-through `zwlr_layer_shell_v1` overlay on CPU (`tiny-skia` + `fontdue` into double-buffered `wl_shm`, **0% GPU / 0 MB VRAM**), reads NVML + Linux sysfs sensors in the background, and provides a native KDE Plasma system tray icon.
3. **Live GUI Configurator (`huxell-settings`)** — Customize metrics, display order, horizontal/vertical layout, screen position, opacity, font size, capture directories (native folder chooser), codecs, audio, quality, and all global hotkeys with instant live reload.

```text
Game (HUXELL=1) ──▶ libhuxell_vk.so (stopwatch only) ──▶ /dev/shm/huxell-frames
                                                                │
NVML (GPU) + /proc / k10temp / RAPL (CPU) + /proc/meminfo ──────┼──▶ huxell-overlay (Wayland)
~/.config/huxell/config.toml ◀── huxell-settings (GUI) ─────────┘         │
                                                                          ▼
                                                            Click-through HUD + KDE Tray
```

## Features

- **Zero GPU / VRAM overhead** — CPU software rendering into double-buffered `wl_shm`
- **Frame Generation safe** — Passive Vulkan timestamp hook never modifies swapchains or semaphores
- **Comprehensive telemetry:**
  - **FPS & Frametime:** Current FPS, Average FPS, 1% Low FPS, Frametime (ms), and live full-width Frametime Polyline Graph
  - **GPU (NVIDIA NVML):** Utilization (%), Core Clock, Memory Clock, Temperature (°C), Power Draw (W), VRAM Used / Total
  - **CPU (Linux sysfs / k10temp / RAPL):** Utilization (%), All-Core Clock (GHz), Temperature (°C), Package Power (W)
  - **Memory:** RAM Used / Total (GB)
- **Horizontal & Vertical layouts** — Grouped horizontal top/bottom bar with full-width bottom frametime graph, or aligned two-column vertical stack with category dividers
- **Native KDE Plasma 6 integration** — System tray icon (left-click toggle, right-click menu), four configurable global hotkeys (overlay `Alt+F12`, telemetry `Alt+F11`, screenshot `Alt+F10`, standalone video `Alt+F9` by default), and `systemd --user` autostart on boot
- **GPU Screen Recorder integration** — On-demand PNG/JPG screenshots and standalone video-only MP4 recording with HEVC/H.264/AV1, quality presets, 60 FPS capture, optional desktop audio, and no telemetry files or idle encoder overhead
- **Two recording modes** — Telemetry sessions produce CSV metrics, raw frametimes, metadata, optional synchronized video, and synchronized GPU/CPU/RAM/disk measurements; standalone recording produces only a video file
- **Vraxell-compatible notifications** — Capture and recording toasts are rendered inside HuXell's click-through Wayland overlay, so they remain visible while vraxell pauses Plasma notifications; desktop `notify-send` is used when Plasma is available
- **VRAM Top 10** — Settings includes a live per-process GPU VRAM page to identify the largest VRAM users before tuning games

## Requirements

- Linux on **Wayland** with `zwlr_layer_shell_v1` support (tested on **CachyOS + KDE Plasma 6**)
- **Rust** toolchain (`cargo`, `rustc`) and **C compiler** (`gcc` / `cc`)
- **Vulkan headers** (`vulkan-headers` on Arch/CachyOS)
- **NVIDIA driver** with `libnvidia-ml.so.1` for GPU metrics (CPU/RAM/FPS work independently)

## Installation

Clone and run the install script:

```bash
git clone https://github.com/axellageraldinc/HuXell.git
cd HuXell
./install.sh
```

`install.sh` will:
1. Compile the read-only Vulkan stopwatch layer (`vk-layer/libhuxell_vk_x86_64.so`) and install it to `~/.local/share/vulkan/implicit_layer.d/`.
2. Build all Rust release binaries (`huxell-overlay`, `huxell-ctl`, `huxell-settings`) and install them to `~/.local/bin/`.
3. Install the application launcher (`huxell-settings.desktop`), `systemd --user` units (`huxell.service`, visibility/telemetry/screenshot/standalone-recording toggles), and KDE Plasma 6 global hotkey scripts.
4. Enable and start `huxell.service` on boot.

## Usage

### Steam Launch Options (Opt-In FPS / Frametime Tracking)

Add `HUXELL=1` before your command (recommended with Steam Overlay and MangoHud disabled for Frame Generation titles):

```bash
HUXELL=1 %command%
```

Or quick test on desktop with `vkcube`:

```bash
HUXELL=1 vkcube
```

### Controls

- **Global Hotkeys:** `Alt+F12` toggles the overlay, `Alt+F11` toggles telemetry, `Alt+F10` takes a screenshot, and `Alt+F9` starts/stops standalone video recording (all customizable in **Settings → Hotkeys**).
- **Screenshots:** Press the screenshot hotkey or run `huxell-ctl screenshot`. PNG files are written to `~/Pictures/huxell/` by default; JPG is selectable in Settings.
- **Standalone Recording:** Press the standalone recording hotkey or run `huxell-ctl record-toggle` to start/stop video-only capture in `~/Videos/huxell/` by default. It uses gpu-screen-recorder with HEVC, Very High quality, 60 FPS, and optional `default_output` Opus audio. It does not create telemetry CSV/metadata files and gsr is not running while idle.
- **Telemetry Recording:** Press `Alt+F11` or run `huxell-ctl telemetry-toggle`. Depending on **Settings → Recording Mode**, this writes metrics CSV, raw frametimes, session metadata, and optionally synchronized video. Telemetry video and standalone video are guarded against simultaneous capture.
- **System Tray:** Left-click the green pulse icon to toggle visibility; right-click for **Show/Hide**, **Auto Mode**, **Open Settings**, or **Quit**.
- **CLI:**
  ```bash
  huxell-ctl toggle   # Toggle visibility
  huxell-ctl show     # Force show (including on desktop)
  huxell-ctl hide     # Force hide (unmaps Wayland surface for direct scanout)
  huxell-ctl auto     # Return to auto-show on game mode
  huxell-ctl screenshot # Capture a one-shot screenshot (PNG/JPG)
  huxell-ctl record-toggle # Start/stop standalone video-only recording
  huxell-ctl status   # Print "shown" or "hidden"
  ```
- **Config file:** `~/.config/huxell/config.toml` (auto-reloads live on save).

## Project Structure

```text
HuXell/
├── crates/
│   ├── common/     # Shared TOML config, lock-free SHM ring buffer, GPU/CPU/RAM/frametime math
│   ├── overlay/    # Wayland layer-shell daemon, tiny-skia renderer, KDE tray icon, IPC server
│   ├── ctl/        # Lightweight CLI controller for IPC socket
│   └── settings/   # egui desktop configurator with live reload & hotkey recorder
├── vk-layer/       # ~200-line zero-dependency C Vulkan implicit stopwatch layer
├── systemd/        # User systemd units (autostart daemon + toggle oneshot)
└── install.sh      # One-command build & user-local installer
```

## License

MIT — see [LICENSE](LICENSE).

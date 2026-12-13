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
3. **Live GUI Configurator (`huxell-settings`)** — Customize metrics, display order, horizontal/vertical layout, screen position, opacity, font size, and click-to-record global hotkey with instant live reload.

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
- **Native KDE Plasma 6 integration** — System tray icon (left-click toggle, right-click menu), click-to-record global hotkey (`Alt+F12` by default), and `systemd --user` autostart on boot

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
3. Install the application launcher (`huxell-settings.desktop`), `systemd --user` units (`huxell.service`, `huxell-toggle.service`), and KDE Plasma 6 global hotkey script.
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

- **Global Hotkey:** Press `Alt+F12` (customizable via **Record Hotkey** in `huxell-settings`) to toggle the overlay anytime.
- **System Tray:** Left-click the green pulse icon to toggle visibility; right-click for **Show/Hide**, **Auto Mode**, **Open Settings**, or **Quit**.
- **CLI:**
  ```bash
  huxell-ctl toggle   # Toggle visibility
  huxell-ctl show     # Force show (including on desktop)
  huxell-ctl hide     # Force hide (unmaps Wayland surface for direct scanout)
  huxell-ctl auto     # Return to auto-show on game mode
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

#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "==> Building HuXell read-only Vulkan stopwatch layer..."
make -C "$ROOT/vk-layer"

echo "==> Building HuXell Rust workspace (release)..."
cargo build --release --manifest-path "$ROOT/Cargo.toml"

echo "==> Installing binaries to ~/.local/bin..."
install -Dm755 "$ROOT/target/release/huxell-overlay" "$HOME/.local/bin/huxell-overlay"
install -Dm755 "$ROOT/target/release/huxell-ctl" "$HOME/.local/bin/huxell-ctl"
install -Dm755 "$ROOT/target/release/huxell-settings" "$HOME/.local/bin/huxell-settings"

echo "==> Installing Vulkan implicit layer..."
install -Dm755 "$ROOT/vk-layer/libhuxell_vk_x86_64.so" \
    "$HOME/.local/share/vulkan/implicit_layer.d/libhuxell_vk_x86_64.so"
install -Dm644 "$ROOT/vk-layer/VkLayer_huxell_stopwatch.json" \
    "$HOME/.local/share/vulkan/implicit_layer.d/VkLayer_huxell_stopwatch.json"

echo "==> Installing systemd user units..."
install -Dm644 "$ROOT/systemd/huxell.service" "$HOME/.config/systemd/user/huxell.service"
install -Dm644 "$ROOT/systemd/huxell-toggle.service" "$HOME/.config/systemd/user/huxell-toggle.service"
install -Dm644 "$ROOT/systemd/huxell-telemetry-toggle.service" "$HOME/.config/systemd/user/huxell-telemetry-toggle.service"
install -Dm644 "$ROOT/systemd/huxell-screenshot.service" "$HOME/.config/systemd/user/huxell-screenshot.service"
install -Dm644 "$ROOT/systemd/huxell-recording-toggle.service" "$HOME/.config/systemd/user/huxell-recording-toggle.service"

echo "==> Installing app icon and desktop entry..."
install -Dm644 "$ROOT/assets/huxell-icon.png" \
    "$HOME/.local/share/icons/hicolor/256x256/apps/huxell.png"
mkdir -p "$HOME/.local/share/applications"
cat <<EOF > "$HOME/.local/share/applications/huxell-settings.desktop"
[Desktop Entry]
Type=Application
Name=HuXell Settings
Comment=Configure HuXell performance overlay
Exec=$HOME/.local/bin/huxell-settings
Icon=huxell
StartupWMClass=huxell-settings
Categories=Utility;System;
Terminal=false
EOF

echo "==> Installing KDE Plasma 6 toggle hotkey script (default: Alt+F12)..."
SCRIPT_DIR="$HOME/.local/share/kwin/scripts/huxelltoggle"
mkdir -p "$SCRIPT_DIR/contents/code"
cat <<'EOF' > "$SCRIPT_DIR/metadata.json"
{
    "KPackageStructure": "KWin/Script",
    "KPlugin": {
        "Authors": [{ "Name": "HuXell" }],
        "Description": "Global hotkey to toggle HuXell overlay",
        "Id": "huxelltoggle",
        "Name": "HuXell Toggle",
        "Version": "1.0"
    },
    "X-Plasma-API": "javascript",
    "X-Plasma-MainScript": "code/main.js"
}
EOF
cat <<'EOF' > "$SCRIPT_DIR/contents/code/main.js"
registerShortcut("Toggle HuXell", "Toggle HuXell overlay", "Alt+F12", function() {
    callDBus("org.freedesktop.systemd1", "/org/freedesktop/systemd1",
             "org.freedesktop.systemd1.Manager", "StartUnit",
             "huxell-toggle.service", "replace");
});
EOF

if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file kwinrc --group Plugins --key huxelltoggleEnabled true || true
fi

echo "==> Installing KDE Plasma 6 telemetry hotkey script (default: Alt+F11)..."
TEL_SCRIPT_DIR="$HOME/.local/share/kwin/scripts/huxelltelemetry"
mkdir -p "$TEL_SCRIPT_DIR/contents/code"
cat <<'EOF' > "$TEL_SCRIPT_DIR/metadata.json"
{
    "KPackageStructure": "KWin/Script",
    "KPlugin": {
        "Authors": [{ "Name": "HuXell" }],
        "Description": "Global hotkey to toggle HuXell telemetry recording",
        "Id": "huxelltelemetry",
        "Name": "HuXell Telemetry Toggle",
        "Version": "1.0"
    },
    "X-Plasma-API": "javascript",
    "X-Plasma-MainScript": "code/main.js"
}
EOF
cat <<'EOF' > "$TEL_SCRIPT_DIR/contents/code/main.js"
registerShortcut("Toggle HuXell Telemetry", "Toggle HuXell telemetry recording", "Alt+F11", function() {
    callDBus("org.freedesktop.systemd1", "/org/freedesktop/systemd1",
             "org.freedesktop.systemd1.Manager", "StartUnit",
             "huxell-telemetry-toggle.service", "replace");
});
EOF

if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file kwinrc --group Plugins --key huxelltelemetryEnabled true || true
fi

echo "==> Installing KDE Plasma 6 screenshot hotkey script (default: Alt+F10)..."
SHOT_SCRIPT_DIR="$HOME/.local/share/kwin/scripts/huxellscreenshot"
mkdir -p "$SHOT_SCRIPT_DIR/contents/code"
cat <<'EOF' > "$SHOT_SCRIPT_DIR/metadata.json"
{
    "KPackageStructure": "KWin/Script",
    "KPlugin": {
        "Authors": [{ "Name": "HuXell" }],
        "Description": "Global hotkey to take a HuXell screenshot",
        "Id": "huxellscreenshot",
        "Name": "HuXell Screenshot",
        "Version": "1.0"
    },
    "X-Plasma-API": "javascript",
    "X-Plasma-MainScript": "code/main.js"
}
EOF
cat <<'EOF' > "$SHOT_SCRIPT_DIR/contents/code/main.js"
registerShortcut("Take HuXell Screenshot", "Take a HuXell screenshot", "Alt+F10", function() {
    callDBus("org.freedesktop.systemd1", "/org/freedesktop/systemd1",
             "org.freedesktop.systemd1.Manager", "StartUnit",
             "huxell-screenshot.service", "replace");
});
EOF

if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file kwinrc --group Plugins --key huxellscreenshotEnabled true || true
fi

echo "==> Installing KDE Plasma 6 standalone recording hotkey script (default: Alt+F9)..."
REC_SCRIPT_DIR="$HOME/.local/share/kwin/scripts/huxellrecording"
mkdir -p "$REC_SCRIPT_DIR/contents/code"
cat <<'EOF' > "$REC_SCRIPT_DIR/metadata.json"
{
    "KPackageStructure": "KWin/Script",
    "KPlugin": {
        "Authors": [{ "Name": "HuXell" }],
        "Description": "Global hotkey to start or stop standalone HuXell video recording",
        "Id": "huxellrecording",
        "Name": "HuXell Recording Toggle",
        "Version": "1.0"
    },
    "X-Plasma-API": "javascript",
    "X-Plasma-MainScript": "code/main.js"
}
EOF
cat <<'EOF' > "$REC_SCRIPT_DIR/contents/code/main.js"
registerShortcut("Toggle HuXell Recording", "Start or stop standalone HuXell video recording", "Alt+F9", function() {
    callDBus("org.freedesktop.systemd1", "/org/freedesktop/systemd1",
             "org.freedesktop.systemd1.Manager", "StartUnit",
             "huxell-recording-toggle.service", "replace");
});
EOF

if command -v kwriteconfig6 >/dev/null 2>&1; then
    kwriteconfig6 --file kwinrc --group Plugins --key huxellrecordingEnabled true || true
fi

if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload
    systemctl --user enable --now huxell.service
    systemctl --user restart huxell.service
fi

if command -v qdbus6 >/dev/null 2>&1; then
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript huxelltoggle >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$SCRIPT_DIR/contents/code/main.js" huxelltoggle >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript huxelltelemetry >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$TEL_SCRIPT_DIR/contents/code/main.js" huxelltelemetry >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript huxellscreenshot >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$SHOT_SCRIPT_DIR/contents/code/main.js" huxellscreenshot >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript huxellrecording >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$REC_SCRIPT_DIR/contents/code/main.js" huxellrecording >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.start >/dev/null 2>&1 || true
    qdbus6 org.kde.KWin /KWin org.kde.KWin.reconfigure >/dev/null 2>&1 || true
fi

echo "==> Done! Launch games with: HUXELL=1 %command%"

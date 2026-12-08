# Advanced Audio Control for Omarchy

Advanced Audio Control replaces Omarchy's audio panel with persistent application routing, multi-output groups, saved scenes, and hardware controls.

Use the bar quick mixer for volume, device switching, and per-application routing. Open the advanced window for card profiles, Bluetooth modes, hardware PCM formats, WirePlumber policies, microphone tests, and live diagnostics.

## What it adds

| Built-in audio panel | Advanced Audio Control |
| --- | --- |
| Output, microphone, and application volume; device switching | Persistent output and microphone routing for each application, plus optional compact pickers |
| Controls for the active device | Saved scenes that restore defaults, volumes, microphone mute states, balance, ports, and profiles |
| One active output at a time | Output groups combining two to eight outputs, each with its own volume slider |
| Basic device list | Card profiles, Bluetooth codecs, ALSA PCM formats, WirePlumber policies, speaker tests, and diagnostics |

Common setups:

- Route music to speakers and calls to headphones by setting each application to **Always use** its device.
- Save a **Desk** scene for USB speakers and a desk microphone, and a **Headphones** scene for private listening; switch between them from the quick mixer or advanced window.
- Pair with [Advanced Bluetooth Audio](https://github.com/luoshuu/omarchy-bluetooth-audio) and set **Audio on connect** to **Manual** or **Output** so a headset reconnects without hijacking your microphone.

## Screenshots

<table>
  <tr><th>Quick mixer</th><th>Advanced window</th></tr>
  <tr>
    <td valign="top"><a href="screenshot-mixer.png"><img src="screenshot-mixer.png" width="380" alt="Quick mixer showing scenes, compact output and microphone pickers, and per-application sliders"></a></td>
    <td valign="top"><a href="screenshot-advanced.png"><img src="screenshot-advanced.png" width="688" alt="Advanced window showing device profiles, mixer controls, balance, microphone test, and hardware PCM format"></a></td>
  </tr>
</table>

## Quick mixer

| Action | Control |
| --- | --- |
| Open quick mixer | Left-click the audio icon or press `Super+Ctrl+A` |
| Change output volume | Scroll over the audio icon |
| Mute microphone | Middle-click the audio icon |
| Mute all audio | Right-click the audio icon |
| Inspect microphone users | Hover over the audio icon |
| Open advanced window | Click the gear icon in the quick mixer |

Each application stream supports two routing modes: **Follow default output** (or input) clears a saved pin, and **Always use** keeps the application on the chosen device across restarts. In **Devices → Mixer controls**, enable **Compact device lists** to collapse each list into a single picker, or enable **Adjust sliders with the scroll wheel** to scroll directly over mixer sliders.

## Advanced window

| Tab | Controls |
| --- | --- |
| **Devices** | 150% volume boost, device ports, card profiles, mixer controls, stereo balance, five-second microphone record-and-playback test, and per-device ALSA PCM sample rate and format |
| **Bluetooth** | Codec and profile preference per device, plus automatic headset switching when an app records |
| **Policy** | System-wide WirePlumber safety limits, starting volumes, and microphone privacy notifications |
| **Scenes** | Capture, apply, and delete full audio snapshots; applying a scene unmutes captured outputs and restores saved microphone mute states |
| **Routing** | Output groups (two to eight sinks), persistent playback and recording rules for live or offline apps, and device aliases, favorites, and visibility |
| **Diagnostics** | Live PipeWire graph and service health, speaker channel identification, redacted support reports, and Omarchy's audio recovery launcher |

Notes on hardware behavior:

- Output groups can drift when member devices run on separate clocks, particularly over Bluetooth.
- Microphone tests record only when you start one; clips stay in memory until you discard them or close the window.
- Selecting a hardware PCM format restarts WirePlumber and briefly interrupts audio; choose **Auto** to return to WirePlumber's default.

## Install

Requires **Omarchy Quattro** on `x86_64` or `aarch64` Linux with PipeWire and WirePlumber.

```bash
omarchy plugin add https://github.com/luoshuu/omarchy-audio-control.git --enable
```

Update or remove the plugin:

```bash
omarchy plugin update ssupt.audio-control
omarchy plugin remove ssupt.audio-control
```

Disabling or removing the plugin restores Omarchy's built-in audio widget. To add **Setup → Audio** to the Omarchy menu, run the helper below (pass `remove` before uninstalling the plugin):

```bash
~/.config/omarchy/plugins/ssupt.audio-control/scripts/audio-menu-entry install
```

### Architecture notes

- **`x86_64`:** The checkout bundles a prebuilt Rust backend.
- **`aarch64` (including Asahi Linux):** Install Rust/Cargo **1.85+**, `libclang`, `pkg-config`, and PipeWire and `libpulse` development headers before enabling the plugin:

```bash
sudo pacman -S --needed rust clang pkgconf pipewire libpulse
```

On `aarch64`, the plugin compiles and caches the backend under `${XDG_CACHE_HOME:-~/.cache}/omarchy-audio-control/` on first launch and after source updates, showing **Preparing audio service…** until the build finishes. Later starts run the cached binary.

## Saved settings

Configuration files live under `~/.config/omarchy` (or `$XDG_CONFIG_HOME/omarchy`).

| File | Contents |
| --- | --- |
| `audio-control.json` | Volume boost, microphone capture notifications, compact device lists, and scroll-wheel slider adjustment |
| `audio-preferences.json` | Preferred defaults and Bluetooth profiles (shared with the Bluetooth companion plugin) |
| `audio-rules.json` | Application routing rules, device aliases, favorites, visibility, and output groups |
| `audio-scenes.json` | Saved scenes |

## Architecture

The UI runs in Quickshell/QML, and a Rust service coordinates state with PipeWire and WirePlumber. Keeping control logic in the service lets in-progress operations finish if the panel closes or reloads, and every change reports an explicit outcome (confirmed, rejected, or uncertain). PipeWire carries and mixes all audio directly.

## Contributing

Edit `qml/`, `backend/src/`, and `scripts/`; treat `runtime/` as generated output. Render external device and application labels with `Text.PlainText` so untrusted names stay literal. Building and testing require Rust/Cargo **1.85+**, `libclang`, `pkg-config`, PipeWire and `libpulse` headers, Node.js, Python 3, `jq`, and Qt/Quickshell.

```bash
./test/all
python3 packaging/build-release.py --output /tmp/omarchy-audio-release
python3 packaging/build-release.py --check /tmp/omarchy-audio-release
omarchy-plugin-validate /tmp/omarchy-audio-release
```

Assemble each release candidate in a fresh directory outside the checkout, then update the committed binary, `backend-release.json`, `manifest.json`, and `runtime/` bundle when runtime sources change. CI also runs isolated PipeWire, lifecycle, and upgrade tests under `test/integration/`.

To test the backend outside the shell, run `scripts/audio-rust-backend install` (and `uninstall`) to manage an optional systemd user unit. When changing `audio-preferences.json` or the `default.compat` endpoint, coordinate with [Advanced Bluetooth Audio](https://github.com/luoshuu/omarchy-bluetooth-audio), which shares that contract.

[MIT License](LICENSE) · More plugins: [omarchy-plugins](https://github.com/luoshuu/omarchy-plugins)

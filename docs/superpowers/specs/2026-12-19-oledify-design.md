# Oledify — Design

Date: 2026-12-19
Status: approved (user: "just do what you think is good") and implemented in v0.1.0

## Intent

The user's IPS monitor shows **grey-looking blacks** and **colors that look duller than they should**. Oledify is a Windows tray app that makes the panel look as close to an OLED as software can: deeper blacks and more vibrant colors.

Physical limit (stated to the user): an IPS has one backlight for the whole panel and cannot switch pixels off. Oledify can't remove IPS glow per pixel. It can (a) remap tones so near-blacks become true black, (b) boost saturation, and (c) lower the whole backlight when the picture is mostly dark.

The user's machine: Windows 11, NVIDIA GeForce RTX 5070, Rust 1.100 (MSVC toolchain). Monitors: two **Samsung Odyssey G40B** (IPS, DisplayPort) and one **MSI G32C4X** (VA, HDMI).

## Goals

1. **Black depth.** Near-black tones are pushed to true black and the shadows get more contrast. The user controls how far this goes.
2. **Vibrance.** Colors get more saturated. The user controls how much.
3. **Dark-scene backlight dimming** (optional, off by default). When the screen content is mostly dark, the monitor's backlight is lowered and the image is brightened to compensate, so blacks glow less while highlights keep their brightness.
4. **Always recoverable.** The screen is put back exactly as it was on quit, pause, crash, sleep/resume and display changes.
5. Published as an open-source GitHub repo with a README, a license and CI.

## Non-goals (v1)

- Per-app profiles and auto-switching (Movie/Gaming/Desktop). Possible later.
- The "OLED Look" desktop dark-mode/black-wallpaper button. Possible later.
- AMD's own saturation control (ADL). AMD and Intel users get the Windows fallback in v1. AMD native support is a later version.
- HDR mode. Windows ignores gamma ramps while HDR is on. v1 detects HDR, shows that black depth is unavailable, and leaves the curve alone.
- macOS/Linux.

## Anti-goals (failure even if it "works")

- Visible flicker, or brightness "pumping" during scene changes.
- Adding input lag or measurable GPU load in games.
- Leaving the screen stuck crushed, oversaturated or dim after Oledify exits or crashes.
- Wearing out the monitor's settings memory with constant brightness writes.
- Crushing so much shadow detail by default that dark movies become unwatchable. Defaults should be modest.

## Approaches considered

1. **Color curve only** (gamma ramp). Works everywhere, has zero overhead, but can't change saturation, and the backlight stays at full.
2. **Layered: curve + native vibrance + optional backlight dimming.** **Chosen by the user.** It's the only option that addresses both grey blacks and dull colors properly.
3. **Full-screen shader overlay.** Total control over the look, but adds input lag and GPU load, and breaks in exclusive-fullscreen games. Rejected.

Language: **Rust** (user's choice).

## How it works

### 1. Black depth: gamma ramp

- Use GDI `SetDeviceGammaRamp` per monitor, on the monitor's DC from `CreateDC` with its device name.
- Curve, with input x and output y both in 0..1:
  - **Black crush** `c` (0–0.10, default 0.03): inputs at or below `c` map to 0.
  - **Shadow contrast** `s` (0–1, default 0.3): a smooth toe from `c` up to about 0.35 that deepens shadows while staying continuous and monotonic, with no banding or kinks.
  - Above the toe, the curve blends back to identity so highlights and mid-tones are unchanged.
- **Windows limit:** by default Windows rejects ramps that stray too far from identity. Oledify checks whether `SetDeviceGammaRamp` failed. If it did, Oledify offers a one-time fix that sets the `GdiIcmGammaRange` registry value (DWORD 256 under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM`). That change needs admin rights (an elevation prompt) and usually a **reboot**. It's never done silently. *(Builder's call:)* if the user declines, everything still works within the default limit. The curve is clamped to what Windows accepts, and dark-scene dimming is limited to a shallower minimum backlight. The UI says so.
- The curve math lives in a pure module with unit tests: monotonic, endpoints fixed, identity when all controls are at 0.

### 2. Vibrance

A `Vibrance` trait with the backends below. The first available one is used, and the settings window shows which.

- **NVIDIA (primary, the user's GPU):** NVAPI Digital Vibrance Control. Load `nvapi64.dll` at runtime, resolve functions through `nvapi_QueryInterface` (`NvAPI_Initialize`, `NvAPI_EnumNvidiaDisplayHandle`, `NvAPI_GetDVCInfoEx`, `NvAPI_SetDVCLevelEx`). Map the user's 0–100% slider onto the driver's range. The original level is read and saved first. Works in every game and video, with no overhead.
- NVAPI display handles are matched to GDI monitors with `NvAPI_GetAssociatedNvidiaDisplayHandle` (GDI device name → NVAPI handle). Function IDs come from NVIDIA's public NVAPI SDK headers.
- **Fallback (AMD/Intel/other):** Windows Magnification API (`MagInitialize` + `MagSetFullscreenColorEffect`) with a saturation matrix. Caveats shown in the UI: it applies to the **whole desktop, not per monitor**, it may not apply in independent-flip/exclusive fullscreen games, and only one app at a time can use it.

### 3. Dark-scene backlight dimming (optional, off by default)

- **Capture:** DXGI Desktop Duplication per monitor at about 10 fps. Downsample on the GPU, or sample a sparse grid, to keep the cost negligible. Compute mean luminance and a high percentile (about the 99th) for highlights.
- **Control:** the target backlight comes from how dark the frame is. Minimum backlight is user-set (default **60%**, which keeps the compensating lift small, about 1.7x, to limit banding through the 8-bit ramp). *(Builder's call, priority rule:)* **highlights never clip.** Dimming is slow (about 2 s, with hysteresis). Brightening is immediate: on a cut to a bright scene, the ramp lift drops at once and the backlight is raised on the next DDC write, ignoring the 2 s rate limit for upward moves. A brief moment that looks slightly dim is acceptable. Clipped highlights are not.
- **Compensation:** when the backlight is lowered, the gamma ramp lifts the image by the matching gain so mid-tones and highlights look the same. Combine it with the black-depth curve into one ramp. Clamp it so nothing clips badly.
- **Brightness-to-light mapping** *(builder's call)*: v1 assumes the monitor's brightness percentage is roughly linear in light output, and adds a "compensation strength" slider (default 100%) so the user can trim any mismatch by eye. A per-monitor calibration step is a later version.
- **Capture failure:** if Desktop Duplication fails (exclusive fullscreen, secure desktop/UAC, lock screen), dimming for that monitor returns to the user's normal brightness and the lift is removed until capture works again.
- **Brightness control:** DDC/CI through `dxva2` (`GetMonitorBrightness`/`SetMonitorBrightness`, or VCP 0x10). DDC/CI is slow and many monitors save brightness to non-volatile memory, so writes are **rate-limited** (at most one per 2 s, and only when the change is at least 5 points).
- If a monitor doesn't support DDC/CI (common on laptops and some TVs), the toggle is disabled for that monitor with an explanation.
- The pure logic (luminance stats, the controller, compensation gain) is unit-tested with fake frames and a fake clock.

### Safety and restore

- On first apply, save the original state to `%APPDATA%\Oledify\restore.json`: each monitor's gamma ramp, vibrance level and brightness.
- Restore on: quit, pause, panic (panic hook), Windows shutdown/sign-out, and **on next launch if `restore.json` says the last run didn't exit cleanly**.
- *(Builder's call)* Hard kill or power loss: gamma ramps and vibrance usually reset on reboot anyway. Brightness may persist in the monitor, but "Start with Windows" (on by default) restores it at login. There's also `oledify.exe --restore` and a Start-menu "Oledify – Restore screen" shortcut. No second watchdog process.
- Re-apply after sleep/resume, display changes (`WM_DISPLAYCHANGE`), and HDR toggles, because Windows and drivers reset gamma and vibrance.
- Global pause/resume hotkey: **Ctrl+Alt+O**.

### UI

- **Tray icon** menu: Enabled/Paused toggle, Settings…, Start with Windows, Quit.
- **Settings window:** sliders for Black crush, Shadow contrast and Vibrance, plus the Dark-scene dimming toggle and its minimum backlight. It shows a built-in test pattern (near-black step bars 0–10%, a grey ramp, color swatches) and a "hold to compare" button that shows the original look while held. Changes apply live.
- Settings are stored in `%APPDATA%\Oledify\config.toml`. v1 applies one set of settings to every **enabled** monitor, with a per-monitor on/off switch in settings. Backlight dimming runs per monitor.

## Repo

- GitHub repo `oledify`, MIT license, README (what it does, the honest limits, install, the registry note), and a GitHub Actions CI on `windows-latest` that runs `cargo fmt --check`, `clippy -D warnings` and `cargo test`.
- Repo starts **private** (builder's call) so the user can review it before making it public.

## Builder's calls (not decided by the user)

- Crates: `windows` (Win32/DXGI/GDI bindings), `tray-icon` + `muda` (tray and menu), `eframe`/`egui` (settings window), `serde` + `toml`, `global-hotkey`, `anyhow`/`thiserror`, `log` + a file logger.
- Module layout and threading model: for example, a UI thread, a capture/controller thread and a channel-based message flow.
- Exact curve formula, provided the tested properties hold.
- Release packaging (a plain `.exe` in GitHub Releases is enough for v1).

## Changes during implementation

- The Start-menu "Restore screen" shortcut became CLI commands (`--restore`, `--quit`) plus a tray "Quit (restores screen)" item.
- Added `--probe` (read-only hardware check) and detection of monitors whose brightness is already at the minimum. Both Samsung G40Bs report 0/100, so dimming has no headroom there.
- The settings window runs as its own process and talks to the tray process through `config.toml`, `status.json` and a named event for "hold to compare".

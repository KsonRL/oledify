# Oledify

**Deeper blacks and richer colors for IPS monitors on Windows.**

IPS panels show grey-looking blacks and can look a little washed out next to an OLED. Oledify is a small tray app that gets your screen as close to the OLED look as software can:

- **Black depth.** Near-black tones are pushed to true black, and shadows get more contrast. Mid-tones and highlights stay untouched.
- **Vibrance.** Colors get more saturated. On NVIDIA cards this uses the driver's own Digital Vibrance, so it works in every game and video with no performance cost. Other GPUs get a Windows color-filter fallback.
- **Dark-scene dimming** (optional). When the picture is mostly dark, Oledify lowers the monitor's backlight over DDC/CI and brightens the image to match. Blacks glow less, and highlights stay where they were.

## What it can't do

An IPS panel has one backlight behind the whole screen; an OLED turns each pixel off. No software can change that, so Oledify won't remove IPS glow in a dark room. Think of it as *closer to OLED*, not *OLED*.

## Install

1. Download `oledify.exe` from [Releases](../../releases) (or build it, see below).
2. Put it somewhere permanent, for example `C:\Program Files\Oledify\`.
3. Run it. A ring icon appears in the tray. Double-click it for settings.

Oledify starts with Windows by default. Turn that off in the tray menu or the settings.

## Using it

| | |
|---|---|
| **Pause / resume** | `Ctrl+Alt+O`, or *Enabled* in the tray menu |
| **Settings** | double-click the tray icon |
| **Compare** | in settings, hold *Hold to compare with the original* |
| **Quit** | tray menu → *Quit*. Your screen always goes back to how it was. |

Settings apply live. The preview in the settings window shows near-black steps from 0% to 10%, a grey ramp and color swatches, so you can tune by eye.

### Per-monitor

Each monitor can be switched on or off. Leave it off for OLED or VA panels that don't need it.

### "Limited by Windows"

By default, Windows rejects strong color curves from apps. If you see *limited by Windows*, click **Allow stronger settings…** in the settings window. It sets one registry value (`GdiIcmGammaRange = 256` under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM`), asks for admin rights, and needs a restart. If you skip it, Oledify still works, just more gently.

### HDR

Windows ignores color curves while HDR is on, so black depth and dimming pause on HDR monitors. Vibrance still applies.

### Dark-scene dimming

- Your monitor needs **DDC/CI** turned on in its own on-screen menu.
- If your monitor's brightness is already at 0, there's nothing left to dim, and Oledify says so.
- Dimming is slow (about 2 seconds) so it never flickers. Brightening is instant, so highlights never clip.
- Brightness writes are rate-limited, because many monitors store brightness in memory that wears with constant writes.
- Dimming pauses (back to normal brightness) where Oledify can't see the screen: some exclusive full-screen games, the lock screen, and UAC prompts.

## Safety

Before changing anything, Oledify saves your monitors' original color curve, vibrance and brightness to `%APPDATA%\Oledify\restore.json`. They're put back when you pause, quit, sign out, shut down, or if Oledify crashes. If it's killed outright, the next launch restores first. You can also run:

```
oledify.exe --restore
```

## Command line

| | |
|---|---|
| `oledify.exe` | start the tray app (or open settings if it's already running) |
| `oledify.exe --settings` | open the settings window |
| `oledify.exe --quit` | quit a running Oledify (restores the screen) |
| `oledify.exe --restore` | put the screen back to how it was |
| `oledify.exe --probe` | read-only check of what Oledify can control on each monitor (output also goes to the log) |

Files live in `%APPDATA%\Oledify\`: `config.toml` (settings), `oledify.log`, `status.json`.

## Build

Needs Windows 10/11 and Rust (MSVC toolchain).

```
cargo build --release
```

The exe lands in `target\release\oledify.exe`.

```
cargo test
```

## How it works

- **Black depth:** a GDI gamma ramp per monitor (`SetDeviceGammaRamp`). The curve sends inputs at or below the crush point to 0, then follows a smooth Hermite toe that rejoins the identity at 35% input. It's applied *on top of* whatever ramp was loaded before, so calibration is kept.
- **Vibrance:** NVAPI Digital Vibrance Control (`NvAPI_GetDVCInfo` / `NvAPI_SetDVCLevel`), starting from your own driver setting. The fallback is the Windows Magnification API's full-screen color matrix.
- **Dimming:** DXGI Desktop Duplication samples each screen about 10 times a second, downsampled on the GPU, so the cost is negligible. The backlight target follows the brightest content (99.5th percentile) with a floor you set. Lift is computed in linear light (gamma 2.2) from the brightness the monitor has *confirmed*, and capped so highlights can't clip.
- Oledify re-checks every 2 seconds and re-applies if Windows or a driver reset anything (sleep, display changes, HDR toggles).

## License

MIT. See [LICENSE](LICENSE).

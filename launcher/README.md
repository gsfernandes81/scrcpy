# scrcpy-launcher (Windows)

A small Windows app shipped next to `scrcpy.exe` in this fork's Windows
release. It makes scrcpy feel closer to Phone Link, without needing the
internet:

- **Apps**: list the phone apps (with their icons) and open any of them in its
  own window (a scrcpy virtual display). "Add to Start" creates a Start menu
  shortcut for an app.
- **Unlock prompt**: if the phone is locked when an app is opened, a window
  mirroring the phone's lock screen opens so that the PIN can be typed from
  the computer (it goes to Android's own lock screen, the launcher never sees
  it). Once unlocked, the app opens and the phone is locked again: the app
  window keeps working while the phone itself still asks for the PIN.
- **Call audio**: play the phone audio (including WhatsApp calls) on the
  computer and inject the computer microphone into the phone. The phone's
  Bluetooth can be turned off during calls (and back on afterwards) so that
  calls are not routed to a headset connected to the phone.
- **Reconnect**: restarts the adb server so that a phone paired for wireless
  debugging is rediscovered (after a Wi-Fi change for example).
- **Install to this PC**: copies the scrcpy folder to
  `%LOCALAPPDATA%\Programs\scrcpy-tapline`, so that Start menu shortcuts keep
  working (run it again from a newer release to update).

Command line (used by the Start menu shortcuts):

```
scrcpy-launcher.exe                                  # main window
scrcpy-launcher.exe --open-app com.whatsapp --name WhatsApp
scrcpy-launcher.exe --call-audio                     # main window, call audio started
```

Settings are stored in `%APPDATA%\scrcpy-launcher\config.json`, the app list,
icons and scrcpy logs in `%LOCALAPPDATA%\scrcpy-launcher`.

The app list and icons are exported by `scrcpy-server` itself (the
`export_app_icons=<dir>` server option added by this fork).

If the window stays blank (OpenGL issue), set the environment variable
`SLINT_BACKEND=winit-software`.

## Build

Built by `.github/workflows/release-win64.yml`. Locally (Linux, cross-compiled):

```bash
sudo apt install gcc-mingw-w64-x86-64
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

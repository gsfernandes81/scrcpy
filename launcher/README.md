# scrcpy-launcher (Windows)

A small Windows app shipped next to `scrcpy.exe` in this fork's Windows
release. It makes scrcpy feel closer to Phone Link, without needing the
internet:

- **Apps**: list the phone apps (with their icons) and open any of them in its
  own window (a scrcpy virtual display). "Add to Start" creates a Start menu
  shortcut for an app.
- **Seamless opening**: a window appears immediately (from the Start menu or
  the main window), with the app icon and progress, exactly where the scrcpy
  window will be. Once scrcpy shows the app, its window is placed over it and
  the splash disappears, so the splash seems to turn into the app.
- **Remembered windows**: each app window (and the phone screen) reopens where
  and at the size it was last closed. scrcpy writes its window geometry when
  it closes (the `--save-window-geometry=<file>` option added by this fork).
- **App icons on windows**: app windows use the app icon (title bar, Alt+Tab)
  and get their own taskbar button, grouped with the app's Start menu shortcut
  if there is one (so pinning it to the taskbar works). This uses the
  `--window-icon=<png>` and `--window-app-id=<id>` options added by this fork.
- **Locked phone**: the launcher never unlocks the phone (it neither asks for
  nor stores its PIN). Apps open in their own display while the phone stays
  locked, and if the phone is asleep only that display is woken up (an app
  display created while the phone is asleep gets no input until then); the
  main screen is put back to sleep right after the app display got a few
  mouse hover moves (otherwise it goes back to sleep too). This is done on
  the phone by the `--wake-display-only` option added by this fork
  (experimental alternative: add `--wake-display-only=device` to the extra
  scrcpy options for app windows, to create the app display on a virtual
  device, with its own power state, so that the main screen is not lit; it
  needs a companion device association created once with
  `adb shell cmd companiondevice associate 0 com.android.shell --mac-address 02:63:72:63:70:79 --profile android.app.role.COMPANION_DEVICE_APP_STREAMING`,
  and falls back to hover moves). App
  displays are kept awake while their window is open (`--keep-active`). The
  phone screen window shows the lock screen if the phone is locked: unlock it
  there. Apps opened together are opened one after the other (waking one app
  display would put another one back to sleep).
- **Encrypted connections only**: USB and wireless debugging (TLS). Legacy
  `adb tcpip` connections (unencrypted, unauthenticated) are not used.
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
scrcpy-launcher.exe --phone-screen                   # the phone screen itself
scrcpy-launcher.exe --call-audio                     # main window, call audio started
```

Settings are stored in `%APPDATA%\scrcpy-launcher\config.json`, the app list,
icons, window positions and scrcpy logs in `%LOCALAPPDATA%\scrcpy-launcher`.
`logs\timing.log` there records how long each step of opening an app took
(connecting, checking the lock, until the scrcpy window is shown, waking the
app display).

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

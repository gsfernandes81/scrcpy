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
  the splash disappears, so the splash seems to turn into the app. If the
  phone is locked, the PIN is asked in that same window.
- **Remembered windows**: each app window (and the phone screen) reopens where
  and at the size it was last closed. scrcpy writes its window geometry when
  it closes (the `--save-window-geometry=<file>` option added by this fork).
- **App icons on windows**: app windows use the app icon (title bar, Alt+Tab)
  and get their own taskbar button, grouped with the app's Start menu shortcut
  if there is one (so pinning it to the taskbar works). This uses the
  `--window-icon=<png>` and `--window-app-id=<id>` options added by this fork.
- **Locked phone**: by default (Settings, experimental), apps are opened
  without unlocking the phone: Windows Hello is asked (can be turned off), the
  app opens in its own display, and only that display is woken up (an app
  display created while the phone is asleep gets no input until then); the
  main screen is put back to sleep right after the app display got a few
  mouse hover moves (otherwise it goes back to sleep too), so the phone stays
  locked. This is done on the phone by the `--wake-display-only` option added
  by this fork.
  App displays are kept awake while their window is open (`--keep-active`).
- **Unlocking** (phone screen, or apps with the setting above off): if the
  phone is locked, the launcher unlocks it by typing its PIN/password into the lock screen (over adb), then
  opens the app and locks the phone again: the app window keeps working while
  the phone itself still asks for the PIN. The PIN is asked in the launcher,
  and can be saved in the Windows Credential Manager (encrypted with the
  Windows account; readable by programs running as the same user). Using a
  saved PIN requires Windows Hello by default (Settings). The PIN is only
  typed when the lock screen has the focus on the phone (never into the
  camera or another app opened over it). A saved PIN that fails is not tried
  again in a row (it is replaced if another PIN works), and at most 3 attempts
  are made, so that the phone does not lock you out. PIN and password locks
  are supported, not patterns. Apps opened together are opened one after the
  other, with a single unlock.
- **Encrypted connections only**: USB and wireless debugging (TLS). Legacy
  `adb tcpip` connections are not used, since the PIN may be sent over adb.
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
(connecting, checking the lock/unlocking, until the scrcpy window is shown).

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

# Glassway (Windows)

A small Windows tray app (`glassway.exe`) shipped next to `scrcpy.exe` in this
fork's Windows release. It opens phone apps in their own windows and makes
scrcpy feel closer to Phone Link, without needing the internet:

- **Tray app**: closing the window keeps Glassway in the notification area
  (tray). Its menu shows the phone, battery and connection, and has Open
  Glassway, Reconnect to phone, Call audio (on/off), Kill adb server and Exit;
  clicking the icon opens the window. Starting Glassway again (from the Start
  menu) shows the running one. It starts with Windows, in the tray (can be
  turned off in Settings).

- **Apps**: list the phone apps (with their icons) and open any of them in its
  own window (a scrcpy virtual display). Each app's menu (the ⋯ button or a
  right-click) adds it to the Start menu (a shortcut), to the favourites (shown
  first), hides it, or force-stops it on the phone. The list can be sorted by
  name or by when apps were last opened from this computer, and filtered to
  show system apps or hidden apps.
- **Start menu shortcuts**: in a folder named after the phone, each named
  "<app> (<phone name>)", plus "Glassway (<phone name>)" and "Call audio
  (<phone name>)". Renaming the phone in the settings renames them.
- **Phone status**: the phone's battery level and connection, in the
  navigation pane, refreshed every minute.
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
- **Locked phone**: Glassway never unlocks the phone (it neither asks for
  nor stores its PIN). Each app opens on its own display, created on an
  Android virtual device (the `--virtual-device` option added by this fork):
  that display has its own power state, so the app works while the phone
  sleeps and stays locked, without waking it, and it is kept awake while its
  window is open (`--keep-active`). Its clipboard is the phone's (synchronized
  with the computer), and the phone keyboard is not shown on it
  (`--display-ime-policy=hide`). This needs a one-time setup (Settings, "App
  windows while the phone sleeps"), which registers a companion device for
  adb on the phone; it is the same as
  `adb shell cmd companiondevice associate 0 com.android.shell 02:63:72:63:70:79 android.app.role.COMPANION_DEVICE_APP_STREAMING`.
  Without it (or before Android 14), scrcpy creates a regular display and, if
  the phone is asleep, wakes only that display: the phone screen lights up
  briefly, and is put back to sleep once the app display got a few mouse
  hover moves (otherwise it goes back to sleep too). The phone screen window
  shows the lock screen if the phone is locked: unlock it there.
- **Phone screen sharing indicator** (always on): while app windows (or the
  phone screen) are open, the phone shows its own screen sharing indicator, so
  it is always clear that the phone is being shown. A helper on the phone (the
  `projection_indicator=true` server option added by this fork, run through
  adb shell, which may manage screen capture) holds a screen capture session
  without capturing anything. Stopping the sharing from the phone closes the
  app windows. The session is started again after the phone locked or another
  app shared the screen (and after an error), and never takes over another
  app's capture. The
  helper's output is in `logs\phone-indicator.log`.
- **Encrypted connections only**: USB and wireless debugging (TLS). Legacy
  `adb tcpip` connections (unencrypted, unauthenticated) are not used.
- **Call audio**: play the phone audio (including WhatsApp calls) on the
  computer and inject the computer microphone into the phone. The phone's
  Bluetooth can be turned off during calls (and back on afterwards) so that
  calls are not routed to a headset connected to the phone.
- **Reconnect** (the refresh button next to the phone name): restarts the adb
  server so that a phone paired for wireless debugging is rediscovered (after
  a Wi-Fi change for example).
- **adb server**: when Glassway exits, it stops the adb server if it
  started it and no app window is open (can be turned off in Settings, which
  also has a button to stop the server at once).
- **Install to this PC**: copies the scrcpy folder to
  `%LOCALAPPDATA%\Programs\Glassway`, so that Start menu shortcuts keep
  working (run it again from a newer release to update).
- **Renamed from scrcpy-launcher**: the first start moves the settings and data
  from the old `scrcpy-launcher` folders and renames the launcher shortcut;
  installing removes the old `scrcpy-tapline` copy once it isn't running.

Command line (used by the Start menu shortcuts):

```
glassway.exe                                  # main window (and tray icon)
glassway.exe --tray                           # tray icon only (starting with Windows)
glassway.exe --open-app com.whatsapp --name WhatsApp
glassway.exe --phone-screen                   # the phone screen itself
glassway.exe --call-audio                     # main window, call audio started
```

Settings are stored in `%APPDATA%\Glassway\config.json`, the app list,
icons, window positions and scrcpy logs in `%LOCALAPPDATA%\Glassway`.
`logs\timing.log` there records how long each step of opening an app took
(connecting, until the scrcpy window is shown, and how the app display was
made usable: "virtual device", or "hover" for the fallback).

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

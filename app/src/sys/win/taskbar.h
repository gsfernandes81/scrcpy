#ifndef SC_SYS_WIN_TASKBAR_H
#define SC_SYS_WIN_TASKBAR_H

#include <stdbool.h>

/**
 * Set the AppUserModelID of a window (before it is shown), so that it gets its
 * own taskbar button (or is grouped with a Start menu shortcut having the same
 * AppUserModelID) instead of being grouped with the other scrcpy windows.
 */
bool
sc_win_set_window_app_id(void *hwnd, const char *app_id);

#endif

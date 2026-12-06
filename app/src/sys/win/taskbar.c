#include "taskbar.h"

// SHGetPropertyStoreForWindow() requires Windows 7
#undef _WIN32_WINNT
#define _WIN32_WINNT 0x0601
#define COBJMACROS
#include <windows.h>
#include <objbase.h>
#include <propsys.h>
#include <shellapi.h>

#include "util/log.h"
#include "util/str.h"

// PKEY_AppUserModel_ID, defined here to avoid depending on propkey.h/uuid
static const PROPERTYKEY SC_PKEY_APP_USER_MODEL_ID = {
    {0x9F4C2855, 0x9F79, 0x4B39,
     {0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3}},
    5,
};

// IID_IPropertyStore, defined here to avoid depending on libuuid
static const IID SC_IID_IPROPERTYSTORE = {
    0x886D8EEB, 0x8CF2, 0x4446,
    {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99},
};

bool
sc_win_set_window_app_id(void *hwnd, const char *app_id) {
    wchar_t *wide = sc_str_to_wchars(app_id);
    if (!wide) {
        LOG_OOM();
        return false;
    }

    HRESULT init = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);

    bool ok = false;
    IPropertyStore *store;
    HRESULT hr = SHGetPropertyStoreForWindow(hwnd, &SC_IID_IPROPERTYSTORE,
                                             (void **) &store);
    if (SUCCEEDED(hr)) {
        PROPVARIANT value;
        PropVariantInit(&value);
        value.vt = VT_LPWSTR;
        value.pwszVal = wide;
        hr = IPropertyStore_SetValue(store, &SC_PKEY_APP_USER_MODEL_ID,
                                     &value);
        if (SUCCEEDED(hr)) {
            hr = IPropertyStore_Commit(store);
        }
        ok = SUCCEEDED(hr);
        IPropertyStore_Release(store);
    }

    if (!ok) {
        LOGW("Could not set the window AppUserModelID (0x%08lx)",
             (unsigned long) hr);
    }

    if (SUCCEEDED(init)) {
        CoUninitialize();
    }
    free(wide);
    return ok;
}

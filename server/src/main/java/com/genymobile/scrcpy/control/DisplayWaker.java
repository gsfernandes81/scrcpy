package com.genymobile.scrcpy.control;

import com.genymobile.scrcpy.device.Device;
import com.genymobile.scrcpy.display.DisplayInfo;
import com.genymobile.scrcpy.model.Size;
import com.genymobile.scrcpy.util.Ln;
import com.genymobile.scrcpy.wrappers.ServiceManager;

import android.os.SystemClock;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;

/**
 * Wake a new virtual display of a sleeping device, without leaving the main display on.
 * <p>
 * A virtual display created while the device sleeps receives no input. Waking it lights the main display as well, and putting the main display
 * back to sleep puts the virtual display back to sleep too, unless the virtual display received pointer movement while it was on (key events
 * do not count). So: wake it, send it a few mouse hover moves, exactly like those a computer mouse generates, put the main display to sleep, and
 * check that the virtual display stays on (retrying otherwise).
 */
public final class DisplayWaker {

    private static final int DEVICE_ID = 0; // same as the events injected by the Controller

    private DisplayWaker() {
        // not instantiable
    }

    private static int getDisplayState(int displayId) {
        return ServiceManager.getDisplayManager().getDisplayState(displayId);
    }

    private static boolean waitDisplayOn(int displayId, long timeoutMillis) {
        long deadline = SystemClock.uptimeMillis() + timeoutMillis;
        while (getDisplayState(displayId) != Display.STATE_ON) {
            if (SystemClock.uptimeMillis() >= deadline) {
                return false;
            }
            SystemClock.sleep(50);
        }
        return true;
    }

    private static void hover(int displayId, Size size, int moves, long intervalMillis) {
        MotionEvent.PointerProperties props = new MotionEvent.PointerProperties();
        props.id = 0;
        props.toolType = MotionEvent.TOOL_TYPE_MOUSE;
        MotionEvent.PointerCoords coords = new MotionEvent.PointerCoords();
        coords.orientation = 0;
        coords.size = 0;
        coords.pressure = 0;

        int x = size.getWidth() / 2;
        int y = size.getHeight() / 2;
        long downTime = SystemClock.uptimeMillis();
        for (int i = 0; i < moves; ++i) {
            // Move back and forth by a few pixels
            int d = (i % 2) * 4;
            coords.x = x + d;
            coords.y = y + d;
            long now = SystemClock.uptimeMillis();
            MotionEvent event = MotionEvent.obtain(downTime, now, MotionEvent.ACTION_HOVER_MOVE, 1, new MotionEvent.PointerProperties[] {props},
                    new MotionEvent.PointerCoords[] {coords}, 0, 0, 1f, 1f, DEVICE_ID, 0, InputDevice.SOURCE_MOUSE, 0);
            if (!Device.injectEvent(event, displayId, Device.INJECT_MODE_ASYNC)) {
                Ln.w("Could not inject hover event on display " + displayId);
            }
            event.recycle();
            SystemClock.sleep(intervalMillis);
        }
    }

    private static String stateName(int state) {
        switch (state) {
            case Display.STATE_OFF:
                return "OFF";
            case Display.STATE_ON:
                return "ON";
            case Display.STATE_DOZE:
                return "DOZE";
            case Display.STATE_DOZE_SUSPEND:
                return "DOZE_SUSPEND";
            case Display.STATE_ON_SUSPEND:
                return "ON_SUSPEND";
            default:
                return "state " + state;
        }
    }

    /**
     * Request the virtual display power on its own (without waking the main display).
     *
     * @return true if the virtual display is on and the main display is still off
     */
    private static boolean wakeByPowerRequest(int displayId) {
        int mainBefore = getDisplayState(0);
        boolean result = ServiceManager.getDisplayManager().requestDisplayPowerState(displayId, Display.STATE_ON);
        boolean on = waitDisplayOn(displayId, 2000);
        int mainAfter = getDisplayState(0);
        Ln.i("Power request for display " + displayId + ": result " + result + ", display " + stateName(getDisplayState(displayId))
                + ", main display " + stateName(mainBefore) + " -> " + stateName(mainAfter));
        if (!on) {
            return false;
        }
        if (mainAfter == Display.STATE_ON) {
            // The main display was woken up too: put it back to sleep, and check that the virtual display stays on
            Device.pressReleaseKeycode(KeyEvent.KEYCODE_SLEEP, 0, Device.INJECT_MODE_ASYNC);
            SystemClock.sleep(800);
            Ln.i("After putting the main display to sleep: display " + displayId + " " + stateName(getDisplayState(displayId)));
            return getDisplayState(displayId) == Display.STATE_ON;
        }
        // Check that it stays on
        SystemClock.sleep(1000);
        int state = getDisplayState(displayId);
        Ln.i("1 second later: display " + displayId + " " + stateName(state) + ", main display " + stateName(getDisplayState(0)));
        return state == Display.STATE_ON;
    }

    /**
     * Wake the virtual display only, if the device is asleep.
     *
     * @param powerRequest first try to request the virtual display power on its own (experimental)
     * @return the attempt that worked (from 1), 0 if the device was already awake, -1 on failure
     */
    public static int wake(int displayId, boolean powerRequest) {
        if (Device.isScreenOn(0)) {
            Ln.i("Device awake, display " + displayId + " needs no waking");
            return 0;
        }

        if (powerRequest) {
            if (wakeByPowerRequest(displayId)) {
                Ln.i("Woke display " + displayId + " only (power request)");
                return 1;
            }
            Ln.i("The power request did not keep display " + displayId + " on, using hover moves");
        }

        DisplayInfo info = ServiceManager.getDisplayManager().getDisplayInfo(displayId);
        if (info == null) {
            Ln.w("Display " + displayId + " not found, not waking it");
            return -1;
        }
        Size size = info.getSize();

        // {delay before the moves, number of moves, delay after the moves}
        long[][] attempts = {{300, 6, 150}, {500, 10, 500}, {1000, 20, 1000}};
        for (int attempt = 0; attempt < attempts.length; ++attempt) {
            long[] a = attempts[attempt];
            Device.pressReleaseKeycode(KeyEvent.KEYCODE_WAKEUP, displayId, Device.INJECT_MODE_ASYNC);
            if (!waitDisplayOn(displayId, 5000)) {
                Ln.w("Display " + displayId + " did not turn on");
            }
            SystemClock.sleep(a[0]);
            hover(displayId, size, (int) a[1], 50);
            SystemClock.sleep(a[2]);
            Device.pressReleaseKeycode(KeyEvent.KEYCODE_SLEEP, 0, Device.INJECT_MODE_ASYNC);
            SystemClock.sleep(800);
            int state = getDisplayState(displayId);
            if (state == Display.STATE_ON) {
                Ln.i("Woke display " + displayId + " only (attempt " + (attempt + 1) + ")");
                return attempt + 1;
            }
            Ln.i("Display " + displayId + " went back to sleep (" + stateName(state) + "), retrying");
        }
        Ln.w("Could not keep display " + displayId + " awake on its own");
        return -1;
    }
}

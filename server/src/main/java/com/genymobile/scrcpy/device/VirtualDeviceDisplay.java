package com.genymobile.scrcpy.device;

import com.genymobile.scrcpy.AndroidVersions;
import com.genymobile.scrcpy.FakeContext;
import com.genymobile.scrcpy.util.Command;
import com.genymobile.scrcpy.util.Ln;

import android.annotation.TargetApi;
import android.content.Context;
import android.hardware.display.VirtualDisplay;
import android.hardware.display.VirtualDisplayConfig;
import android.os.Build;
import android.view.Surface;

import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.Locale;
import java.util.concurrent.Executor;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Create the new display on a virtual device (android.companion.virtual), so that it is in its own display group, with its own power state:
 * it can then be on while the main display sleeps.
 * <p>
 * Creating a virtual device requires the CREATE_VIRTUAL_DEVICE permission (held by the shell) and a companion device association of the
 * calling package (com.android.shell), created once with {@link #ASSOCIATE_COMMAND}.
 * <p>
 * On failure, the reason is logged and null is returned (so that a regular virtual display is created instead).
 */
public final class VirtualDeviceDisplay {

    // A locally administered MAC address, to recognize our association ("scrcpy" in ASCII, 1st byte adjusted)
    public static final String ASSOCIATION_MAC = "02:63:72:63:70:79";
    // USER_ID PACKAGE MAC_ADDRESS DEVICE_PROFILE (the help of some devices shows --mac-address and --profile options, but the arguments are
    // read in this order)
    public static final String ASSOCIATE_COMMAND = "cmd companiondevice associate 0 com.android.shell " + ASSOCIATION_MAC
            + " android.app.role.COMPANION_DEVICE_APP_STREAMING";

    private static final int LOCK_STATE_ALWAYS_UNLOCKED = 1; // VirtualDeviceParams.LOCK_STATE_ALWAYS_UNLOCKED

    private static final Pattern ID_FIELD = Pattern.compile("\\b(?:mId|id)=(\\d+)");
    private static final Pattern NUMBER = Pattern.compile("^\\d+$");

    private static Object virtualDevice; // android.companion.virtual.VirtualDevice

    private VirtualDeviceDisplay() {
        // not instantiable
    }

    private static Throwable cause(Throwable e) {
        return e instanceof InvocationTargetException && e.getCause() != null ? e.getCause() : e;
    }

    /**
     * Find our companion device association id in the output of "cmd companiondevice list 0".
     */
    // public for unit tests
    public static int parseAssociationId(String output) {
        for (String line : output.split("\n")) {
            if (!line.toLowerCase(Locale.ROOT).contains(ASSOCIATION_MAC)) {
                continue;
            }
            Matcher m = ID_FIELD.matcher(line);
            if (m.find()) {
                return Integer.parseInt(m.group(1));
            }
            // "<package> <mac address> <id>"
            String[] tokens = line.trim().split("\\s+");
            String last = tokens[tokens.length - 1];
            if (NUMBER.matcher(last).matches()) {
                return Integer.parseInt(last);
            }
        }
        return -1;
    }

    private static int findAssociationId() {
        try {
            String output = Command.execReadOutput("cmd", "companiondevice", "list", "0");
            int id = parseAssociationId(output);
            if (id == -1) {
                Ln.w("No companion device association for scrcpy, create it once with:\n    adb shell " + ASSOCIATE_COMMAND
                        + "\n\"cmd companiondevice list 0\" output:\n" + output.trim());
            }
            return id;
        } catch (Exception e) {
            Ln.w("Could not list the companion device associations: " + e);
            return -1;
        }
    }

    private static void setContext(Object service) {
        // Like FakeContext.getSystemService() does for other services: use our package name and uid
        for (Class<?> c = service.getClass(); c != null; c = c.getSuperclass()) {
            try {
                Field field = c.getDeclaredField("mContext");
                field.setAccessible(true);
                field.set(service, FakeContext.get());
                return;
            } catch (NoSuchFieldException e) {
                // try the superclass
            } catch (ReflectiveOperationException e) {
                Ln.w("Could not set the VirtualDeviceManager context: " + e);
                return;
            }
        }
        Ln.w("No mContext field in " + service.getClass().getName());
    }

    @TargetApi(AndroidVersions.API_34_ANDROID_14)
    private static Object createVirtualDevice(int associationId) throws ReflectiveOperationException {
        Object vdm = FakeContext.get().getSystemService(Context.VIRTUAL_DEVICE_SERVICE);
        if (vdm == null) {
            Ln.w("No virtual device manager");
            return null;
        }
        setContext(vdm);

        Class<?> paramsClass = Class.forName("android.companion.virtual.VirtualDeviceParams");
        Class<?> builderClass = Class.forName("android.companion.virtual.VirtualDeviceParams$Builder");
        Object builder = builderClass.getConstructor().newInstance();
        builderClass.getMethod("setLockState", int.class).invoke(builder, LOCK_STATE_ALWAYS_UNLOCKED);
        try {
            // Share the clipboard of the default device (synchronized with the computer), rather than a clipboard of its own
            int policyType = paramsClass.getField("POLICY_TYPE_CLIPBOARD").getInt(null);
            int policy = paramsClass.getField("DEVICE_POLICY_CUSTOM").getInt(null);
            builderClass.getMethod("setDevicePolicy", int.class, int.class).invoke(builder, policyType, policy);
        } catch (ReflectiveOperationException e) {
            Ln.w("Could not share the clipboard with the virtual device: " + cause(e));
        }
        try {
            builderClass.getMethod("setName", String.class).invoke(builder, "scrcpy");
        } catch (NoSuchMethodException e) {
            // optional
        }
        Object params = builderClass.getMethod("build").invoke(builder);

        Method create = vdm.getClass().getMethod("createVirtualDevice", int.class, paramsClass);
        return create.invoke(vdm, associationId, params);
    }

    @TargetApi(AndroidVersions.API_34_ANDROID_14)
    private static VirtualDisplay createDisplay(Object device, String name, int width, int height, int dpi, Surface surface, int flags)
            throws ReflectiveOperationException {
        VirtualDisplayConfig config = new VirtualDisplayConfig.Builder(name, width, height, dpi).setSurface(surface).setFlags(flags).build();
        Method method = device.getClass()
                .getMethod("createVirtualDisplay", VirtualDisplayConfig.class, Executor.class, VirtualDisplay.Callback.class);
        Executor executor = Runnable::run;
        return (VirtualDisplay) method.invoke(device, config, executor, new VirtualDisplay.Callback() { });
    }

    /**
     * Create a virtual display on a new virtual device.
     *
     * @param fallbackFlags flags to try if the first ones are refused
     * @return the virtual display, or null on failure
     */
    public static VirtualDisplay create(String name, int width, int height, int dpi, Surface surface, int flags, int fallbackFlags) {
        if (Build.VERSION.SDK_INT < AndroidVersions.API_34_ANDROID_14) {
            Ln.w("Virtual device displays require Android 14");
            return null;
        }
        int associationId = findAssociationId();
        if (associationId == -1) {
            return null;
        }
        Object device;
        try {
            device = createVirtualDevice(associationId);
        } catch (Throwable e) {
            Ln.w("Could not create the virtual device (association " + associationId + "): " + cause(e));
            return null;
        }
        if (device == null) {
            return null;
        }
        Ln.i("Virtual device created (association " + associationId + ")");

        VirtualDisplay display = null;
        int[] flagsToTry = {flags, fallbackFlags};
        for (int f : flagsToTry) {
            try {
                display = createDisplay(device, name, width, height, dpi, surface, f);
                if (display != null) {
                    Ln.i("Virtual device display created with flags 0x" + Integer.toHexString(f));
                    break;
                }
                Ln.w("Virtual device display not created with flags 0x" + Integer.toHexString(f));
            } catch (Throwable e) {
                Ln.w("Could not create the virtual device display with flags 0x" + Integer.toHexString(f) + ": " + cause(e));
            }
        }
        if (display == null) {
            close(device);
            return null;
        }
        virtualDevice = device;
        return display;
    }

    /**
     * Wake up the displays of the virtual device (if any).
     *
     * @return true if it could be requested
     */
    public static boolean wakeUp() {
        Object device = virtualDevice;
        if (device == null) {
            return false;
        }
        try {
            device.getClass().getMethod("wakeUp").invoke(device);
            return true;
        } catch (Throwable e) {
            Ln.w("Could not wake up the virtual device: " + cause(e));
            return false;
        }
    }

    public static boolean isActive() {
        return virtualDevice != null;
    }

    private static void close(Object device) {
        try {
            device.getClass().getMethod("close").invoke(device);
        } catch (Throwable e) {
            Ln.w("Could not close the virtual device: " + cause(e));
        }
    }

    /**
     * Close the virtual device (after its display has been released).
     */
    public static void release() {
        Object device = virtualDevice;
        virtualDevice = null;
        if (device != null) {
            close(device);
        }
    }
}

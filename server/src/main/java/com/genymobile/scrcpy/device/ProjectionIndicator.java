package com.genymobile.scrcpy.device;

import com.genymobile.scrcpy.util.Ln;
import com.genymobile.scrcpy.wrappers.ServiceManager;

import android.os.Binder;
import android.os.IBinder;
import android.os.IInterface;
import android.os.Parcel;
import android.os.Process;

import java.io.IOException;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.concurrent.CountDownLatch;

/**
 * Holds a MediaProjection (screen capture) session, without capturing anything, so that the phone shows its own screen sharing indicator
 * while app windows are open on the computer (used by Glassway, the Windows launcher of this fork).
 * <p>
 * Runs until its standard input is closed (Glassway closed the adb connection). If the session is stopped from the phone (the indicator's
 * "Stop sharing"), prints "projection_indicator: stopped" and exits: Glassway then closes its app windows. If it is stopped because the
 * phone locked, or because another app started a capture, it starts again once the phone is unlocked and the other capture ended. It
 * does not start while another app captures the screen (that would stop the other capture).
 */
public final class ProjectionIndicator {

    private static final String PREFIX = "projection_indicator: ";
    private static final int TYPE_SCREEN_CAPTURE = 0;
    private static final String SHELL_PACKAGE = "com.android.shell";

    private static volatile IInterface current;

    private ProjectionIndicator() {
        // not instantiable
    }

    public static void run() throws Exception {
        IInterface manager = ServiceManager.getService("media_projection", "android.media.projection.IMediaProjectionManager");
        watchStdin();
        while (true) {
            if (hasActiveProjection(manager)) {
                // Starting would stop it: wait until it ends
                Ln.i(PREFIX + "paused (another capture)");
                while (hasActiveProjection(manager)) {
                    Thread.sleep(1000);
                }
            }
            CountDownLatch stopped = new CountDownLatch(1);
            IInterface projection = createProjection(manager);
            start(projection, stopped);
            current = projection;
            Ln.i(PREFIX + "started");
            stopped.await();
            current = null;

            boolean locked = ServiceManager.getWindowManager().isKeyguardLocked();
            boolean otherCapture = hasActiveProjection(manager);
            if (!locked && !otherCapture) {
                Ln.i(PREFIX + "stopped");
                return;
            }
            Ln.i(PREFIX + "paused (" + (locked ? "phone locked" : "another capture") + ")");
            while (ServiceManager.getWindowManager().isKeyguardLocked() || hasActiveProjection(manager)) {
                Thread.sleep(1000);
            }
        }
    }

    /** Exits when Glassway disconnects */
    private static void watchStdin() {
        Thread thread = new Thread(() -> {
            try {
                while (System.in.read() != -1) {
                    // ignore input
                }
            } catch (IOException e) {
                // disconnected
            }
            IInterface projection = current;
            if (projection != null) {
                stop(projection);
            }
            System.exit(0);
        }, "projection-indicator-stdin");
        thread.setDaemon(true);
        thread.start();
    }

    /** IMediaProjectionManager.createProjection(uid, packageName, type, permanentGrant[, ...]): its parameters vary between versions */
    private static IInterface createProjection(IInterface manager) throws ReflectiveOperationException {
        for (Method method : manager.getClass().getMethods()) {
            if (!method.getName().equals("createProjection")) {
                continue;
            }
            Class<?>[] types = method.getParameterTypes();
            Object[] args = new Object[types.length];
            int ints = 0;
            boolean supported = true;
            for (int i = 0; i < types.length; ++i) {
                if (types[i] == int.class) {
                    args[i] = ints == 0 ? Process.myUid() : ints == 1 ? TYPE_SCREEN_CAPTURE : 0;
                    ++ints;
                } else if (types[i] == String.class) {
                    args[i] = SHELL_PACKAGE;
                } else if (types[i] == boolean.class) {
                    args[i] = false;
                } else {
                    supported = false;
                    break;
                }
            }
            if (supported) {
                return (IInterface) method.invoke(manager, args);
            }
        }
        throw new NoSuchMethodException("IMediaProjectionManager.createProjection");
    }

    /**
     * IMediaProjection.start(IMediaProjectionCallback). The callback is a plain Binder: onStop is the first method of
     * IMediaProjectionCallback, the others (content resized, visibility) are ignored.
     */
    private static void start(IInterface projection, CountDownLatch stopped) throws ReflectiveOperationException {
        Binder binder = new Binder() {
            @Override
            protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
                if (code == IBinder.FIRST_CALL_TRANSACTION) {
                    stopped.countDown();
                }
                return true;
            }
        };
        Class<?> callbackClass = Class.forName("android.media.projection.IMediaProjectionCallback");
        Object callback = Proxy.newProxyInstance(callbackClass.getClassLoader(), new Class<?>[] {callbackClass}, (proxy, method, args) -> {
            if (method.getName().equals("asBinder")) {
                return binder;
            }
            if (method.getDeclaringClass() == Object.class) {
                // equals(), hashCode(), toString()
                return method.invoke(binder, args);
            }
            return null;
        });
        projection.getClass().getMethod("start", callbackClass).invoke(projection, callback);
    }

    private static void stop(IInterface projection) {
        for (Method method : projection.getClass().getMethods()) {
            if (method.getName().equals("stop")) {
                Object[] args = new Object[method.getParameterCount()];
                Class<?>[] types = method.getParameterTypes();
                for (int i = 0; i < types.length; ++i) {
                    args[i] = types[i] == boolean.class ? Boolean.FALSE : Integer.valueOf(0);
                }
                try {
                    method.invoke(projection, args);
                    return;
                } catch (ReflectiveOperationException | IllegalArgumentException e) {
                    Ln.w("Could not stop the projection", e);
                }
            }
        }
    }

    private static boolean hasActiveProjection(IInterface manager) {
        try {
            return manager.getClass().getMethod("getActiveProjectionInfo").invoke(manager) != null;
        } catch (ReflectiveOperationException e) {
            return false;
        }
    }
}

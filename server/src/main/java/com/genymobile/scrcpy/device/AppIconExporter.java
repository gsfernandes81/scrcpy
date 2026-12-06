package com.genymobile.scrcpy.device;

import com.genymobile.scrcpy.FakeContext;
import com.genymobile.scrcpy.util.Ln;

import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.res.Resources;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.util.DisplayMetrics;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;

/**
 * Export the launchable apps (package, name, system flag) and their icons, so that the Windows launcher can create Start menu shortcuts.
 * <p>
 * The output directory contains:
 * <ul>
 *     <li>{@code apps.tsv}: one line per app, {@code <package>\t<name>\t<system: 0 or 1>}</li>
 *     <li>{@code <package>.png}: the app icon, {@value #ICON_SIZE}x{@value #ICON_SIZE}</li>
 * </ul>
 */
public final class AppIconExporter {

    private static final int ICON_SIZE = 256;

    private AppIconExporter() {
        // not instantiable
    }

    public static void export(String dirPath) throws IOException {
        File dir = new File(dirPath);
        if (!dir.isDirectory() && !dir.mkdirs()) {
            throw new IOException("Could not create directory " + dirPath);
        }

        PackageManager pm = FakeContext.get().getPackageManager();
        StringBuilder index = new StringBuilder();
        int count = 0;
        for (ApplicationInfo appInfo : Device.getLaunchableApps(pm)) {
            String packageName = appInfo.packageName;
            String name = pm.getApplicationLabel(appInfo).toString().replaceAll("[\\t\\r\\n]+", " ").trim();
            boolean system = (appInfo.flags & ApplicationInfo.FLAG_SYSTEM) != 0;
            index.append(packageName).append('\t').append(name).append('\t').append(system ? '1' : '0').append('\n');

            try {
                Drawable icon = loadIcon(pm, appInfo);
                writePng(icon, new File(dir, packageName + ".png"));
            } catch (Exception e) {
                Ln.w("Could not export the icon of " + packageName + ": " + e.getMessage());
            }
            ++count;
        }

        try (OutputStream out = new FileOutputStream(new File(dir, "apps.tsv"))) {
            out.write(index.toString().getBytes(StandardCharsets.UTF_8));
        }

        Ln.i("Exported " + count + " apps to " + dirPath);
    }

    private static Drawable loadIcon(PackageManager pm, ApplicationInfo appInfo) {
        if (appInfo.icon != 0) {
            try {
                // Request a high density version, for a sharp icon on HiDPI screens
                Resources res = pm.getResourcesForApplication(appInfo);
                Drawable icon = res.getDrawableForDensity(appInfo.icon, DisplayMetrics.DENSITY_XXXHIGH, null);
                if (icon != null) {
                    return icon;
                }
            } catch (Exception e) {
                // fall back to the default icon below
            }
        }
        return pm.getApplicationIcon(appInfo);
    }

    private static void writePng(Drawable icon, File file) throws IOException {
        Bitmap bitmap = Bitmap.createBitmap(ICON_SIZE, ICON_SIZE, Bitmap.Config.ARGB_8888);
        try {
            Canvas canvas = new Canvas(bitmap);
            icon.setBounds(0, 0, ICON_SIZE, ICON_SIZE);
            icon.draw(canvas);
            try (OutputStream out = new FileOutputStream(file)) {
                if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)) {
                    throw new IOException("PNG compression failed");
                }
            }
        } finally {
            bitmap.recycle();
        }
    }
}

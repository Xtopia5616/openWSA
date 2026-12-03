package org.openwsa.agent;

import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.util.Base64;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.util.List;

/** Enumerates launchable apps and reports them to the host. */
final class AppCatalog {
    private static final int ICON_PX = 96;
    private final Context ctx;

    AppCatalog(Context ctx) {
        this.ctx = ctx;
    }

    void report() {
        PackageManager pm = ctx.getPackageManager();
        Intent main = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER);
        List<ResolveInfo> apps = pm.queryIntentActivities(main, 0);
        Agent.CONTROL.call("APPS_CLEAR");
        for (ResolveInfo ri : apps) {
            if (ri.activityInfo == null) {
                continue;
            }
            String pkg = ri.activityInfo.packageName;
            if (pkg.equals(ctx.getPackageName())) {
                continue;
            }
            try {
                JSONObject req = new JSONObject()
                        .put("op", "APP_REPORT")
                        .put("package", pkg)
                        .put("label", String.valueOf(ri.loadLabel(pm)))
                        .put("activity", ri.activityInfo.name)
                        .put("icon_png_b64", iconPng(ri.loadIcon(pm)));
                Agent.CONTROL.call(req);
            } catch (JSONException ignored) {
            }
        }
    }

    private static String iconPng(Drawable d) {
        try {
            Bitmap bmp = Bitmap.createBitmap(ICON_PX, ICON_PX, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bmp);
            d.setBounds(0, 0, ICON_PX, ICON_PX);
            d.draw(canvas);
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            bmp.compress(Bitmap.CompressFormat.PNG, 100, out);
            return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP);
        } catch (RuntimeException e) {
            return "";
        }
    }
}

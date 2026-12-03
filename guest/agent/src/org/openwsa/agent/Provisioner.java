package org.openwsa.agent;

import android.app.AlarmManager;
import android.app.AppOpsManager;
import android.app.NotificationManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.SharedPreferences;
import android.net.ConnectivityManager;
import android.net.Network;
import android.os.LocaleList;
import android.os.Process;
import android.provider.Settings;
import android.util.Log;

import org.json.JSONObject;

import java.lang.reflect.Method;

/**
 * First-boot provisioning: default IME, notification listener, accessibility, mock location, proxy,
 * connectivity probe URLs, forced resizability, and the host's language and time zone.
 */
final class Provisioner {
    private static final String PREFS = "provision";
    private static final String KEY_REGION_DONE = "region_done";
    private static final String KEY_MIRROR_RESET = "mirror_reset";
    private static final String KEY_NET_PROBE_DONE = "net_probe_done";
    private static final String KEY_RESIZABLE_DONE = "resizable_done";
    /** The host may predate LOCALE_INFO; stop asking after this many failed replies. */
    private static final int REGION_MAX_ATTEMPTS = 3;

    /**
     * Connectivity probes reachable from mainland China. The AOSP defaults
     * (connectivitycheck.gstatic.com and www.google.com) are usually unreachable there, which
     * leaves the network without NET_CAPABILITY_VALIDATED; apps that require it refuse to go
     * online. Each of these answers HTTP 204 over both HTTP and HTTPS (checked 2026-12-03).
     */
    private static final String[][] NET_PROBE_SETTINGS = {
            {"captive_portal_http_url", "http://connect.rom.miui.com/generate_204"},
            {"captive_portal_https_url", "https://connect.rom.miui.com/generate_204"},
            {"captive_portal_fallback_url",
                    "http://connectivitycheck.platform.hicloud.com/generate_204"},
            {"captive_portal_other_fallback_urls", "http://wifi.vivo.com.cn/generate_204"},
    };

    private final Context ctx;
    private String lastProxy;
    private boolean regionDone;
    private int regionAttempts;

    Provisioner(Context ctx) {
        this.ctx = ctx;
    }

    private SharedPreferences prefs() {
        // Device-protected storage: the agent is directBootAware and may run before first unlock.
        return ctx.createDeviceProtectedStorageContext()
                .getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    void apply() {
        String pkg = ctx.getPackageName();
        String ime = new ComponentName(pkg, ImeService.class.getName()).flattenToShortString();
        String nl = new ComponentName(pkg, NotificationBridge.class.getName())
                .flattenToShortString();
        String a11y = new ComponentName(pkg, PopupWatcher.class.getName()).flattenToShortString();
        try {
            appendSecure("enabled_input_methods", ime);
            Settings.Secure.putString(ctx.getContentResolver(), Settings.Secure.DEFAULT_INPUT_METHOD,
                    ime);
            appendSecure("enabled_notification_listeners", nl);
            appendSecure("enabled_accessibility_services", a11y);
            Settings.Secure.putInt(ctx.getContentResolver(),
                    Settings.Secure.ACCESSIBILITY_ENABLED, 1);
            Settings.Global.putInt(ctx.getContentResolver(), "development_settings_enabled", 0);
            resetMirrorBuiltInDisplay();
            applyNetworkProbesOnce();
            applyForceResizableOnce();
            grantNotificationListener(pkg, nl);
            allowMockLocationOp(pkg);
        } catch (SecurityException e) {
            Log.w(Agent.TAG, "WRITE_SECURE_SETTINGS missing; pre-seed with `settings put` ("
                    + e.getMessage() + ")");
        }
    }

    /**
     * Userdata created before the desktop-mode overlay carries mirror_built_in_display=1, which
     * keeps extended displays from hosting tasks. Reset it once; a user who turns it back on later
     * is left alone.
     */
    private void resetMirrorBuiltInDisplay() {
        SharedPreferences p = prefs();
        if (p.getBoolean(KEY_MIRROR_RESET, false)) {
            return;
        }
        Settings.Secure.putInt(ctx.getContentResolver(), "mirror_built_in_display", 0);
        p.edit().putBoolean(KEY_MIRROR_RESET, true).apply();
    }

    /**
     * Points the connectivity probes at hosts reachable from mainland China, once. A user who
     * changes them afterwards is left alone. The network may already have been judged
     * unvalidated by the old URLs, so ask the system to evaluate it again.
     */
    private void applyNetworkProbesOnce() {
        SharedPreferences p = prefs();
        if (p.getBoolean(KEY_NET_PROBE_DONE, false)) {
            return;
        }
        for (String[] kv : NET_PROBE_SETTINGS) {
            Settings.Global.putString(ctx.getContentResolver(), kv[0], kv[1]);
        }
        p.edit().putBoolean(KEY_NET_PROBE_DONE, true).apply();
        Log.i(Agent.TAG, "connectivity probes set to " + NET_PROBE_SETTINGS[0][1]);
        try {
            ConnectivityManager cm = ctx.getSystemService(ConnectivityManager.class);
            Network n = cm == null ? null : cm.getActiveNetwork();
            if (n != null) {
                cm.reportNetworkConnectivity(n, false);
            }
        } catch (RuntimeException e) {
            Log.w(Agent.TAG, "network re-evaluation request skipped: " + e);
        }
    }

    /**
     * Lets fixed-orientation and non-resizable activities be resized in their per-app host window
     * (the developer option "Force activities to be resizable"), once. It is a plain Settings.Global
     * switch, so the user can turn it off in Settings afterwards.
     */
    private void applyForceResizableOnce() {
        SharedPreferences p = prefs();
        if (p.getBoolean(KEY_RESIZABLE_DONE, false)) {
            return;
        }
        Settings.Global.putInt(ctx.getContentResolver(), "force_resizable_activities", 1);
        p.edit().putBoolean(KEY_RESIZABLE_DONE, true).apply();
    }

    /**
     * Applies the host's language and time zone once. The image ships en-US/UTC; the host answers
     * LOCALE_INFO with a BCP-47 tag and an IANA zone id. Called from the periodic loop until it
     * succeeds, so it also covers a control connection that is not up yet at first boot.
     */
    void applyRegionOnce() {
        if (regionDone) {
            return;
        }
        if (prefs().getBoolean(KEY_REGION_DONE, false)) {
            regionDone = true;
            return;
        }
        JSONObject r = Agent.CONTROL.call("LOCALE_INFO");
        if (r == null) {
            return; // not connected yet; try again on the next tick
        }
        if (!r.optBoolean("ok", false)) {
            if (++regionAttempts >= REGION_MAX_ATTEMPTS) {
                regionDone = true;
                Log.w(Agent.TAG, "host does not provide LOCALE_INFO; keeping image defaults");
            }
            return;
        }
        String tag = r.optString("locale", "");
        String zone = r.optString("timezone", "");
        try {
            if (!zone.isEmpty()) {
                AlarmManager am = ctx.getSystemService(AlarmManager.class);
                if (am != null) {
                    am.setTimeZone(zone);
                }
            }
            if (!tag.isEmpty()) {
                // LocaleManager.setSystemLocales is a system API (CHANGE_CONFIGURATION).
                Object lm = ctx.getSystemService(Context.LOCALE_SERVICE);
                if (lm != null) {
                    Method m = lm.getClass().getMethod("setSystemLocales", LocaleList.class);
                    m.invoke(lm, LocaleList.forLanguageTags(tag));
                }
            }
            prefs().edit().putBoolean(KEY_REGION_DONE, true).apply();
            regionDone = true;
            Log.i(Agent.TAG, "region applied: locale=" + tag + " timezone=" + zone);
        } catch (ReflectiveOperationException | RuntimeException e) {
            // The reflection wrapper hides the interesting part: log the root cause and the tag
            // that was rejected, so a failed locale call can be diagnosed from logcat alone.
            Throwable cause = e;
            while (cause.getCause() != null && cause.getCause() != cause) {
                cause = cause.getCause();
            }
            Log.w(Agent.TAG, "region apply failed: " + e + " cause=" + cause
                    + " locale=" + tag + " timezone=" + zone);
            if (++regionAttempts >= REGION_MAX_ATTEMPTS) {
                regionDone = true;
            }
        }
    }

    private void grantNotificationListener(String pkg, String nl) {
        try {
            NotificationManager nm = ctx.getSystemService(NotificationManager.class);
            if (nm == null) {
                return;
            }
            ComponentName cn = ComponentName.unflattenFromString(nl);
            if (cn == null) {
                cn = new ComponentName(pkg, NotificationBridge.class.getName());
            }
            Method m = NotificationManager.class.getMethod(
                    "setNotificationListenerAccessGranted", ComponentName.class, boolean.class);
            m.invoke(nm, cn, true);
        } catch (ReflectiveOperationException | RuntimeException e) {
            Log.w(Agent.TAG, "notification listener auto-grant skipped: " + e);
        }
    }

    private void allowMockLocationOp(String pkg) {
        try {
            AppOpsManager ops = ctx.getSystemService(AppOpsManager.class);
            if (ops == null) {
                return;
            }
            Method m = AppOpsManager.class.getMethod(
                    "setMode", String.class, int.class, String.class, int.class);
            m.invoke(ops, "android:mock_location", Process.myUid(), pkg, AppOpsManager.MODE_ALLOWED);
        } catch (ReflectiveOperationException | RuntimeException e) {
            Log.w(Agent.TAG, "mock_location app-op auto-grant skipped: " + e);
        }
    }

    private void appendSecure(String key, String component) {
        String cur = Settings.Secure.getString(ctx.getContentResolver(), key);
        if (cur == null || cur.isEmpty()) {
            Settings.Secure.putString(ctx.getContentResolver(), key, component);
        } else if (!(":" + cur + ":").contains(":" + component + ":")) {
            Settings.Secure.putString(ctx.getContentResolver(), key, cur + ":" + component);
        }
    }

    /** Mirrors the host proxy into global http_proxy, writing only on change. */
    void syncProxy() {
        JSONObject r = Agent.CONTROL.call("PROXY_INFO");
        if (r == null || !r.optBoolean("ok", false)) {
            return;
        }
        String value = r.optBoolean("enabled", false) ? r.optString("server", "") : ":0";
        if (value.equals(lastProxy)) {
            return;
        }
        try {
            Settings.Global.putString(ctx.getContentResolver(), Settings.Global.HTTP_PROXY, value);
            lastProxy = value;
        } catch (SecurityException e) {
            lastProxy = value;
            Log.w(Agent.TAG, "cannot write http_proxy: " + e.getMessage());
        }
    }
}

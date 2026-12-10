package org.openwsa.agent;

import android.app.ActivityOptions;
import android.content.ComponentName;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Environment;
import android.os.IBinder;
import android.provider.MediaStore;
import android.provider.Settings;
import android.util.Log;
import android.view.Display;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.IOException;
import java.io.OutputStream;
import java.lang.reflect.Method;

/** Executes host commands delivered through CMD_POLL and reports results. */
final class CommandRouter {
    /**
     * {@code Settings.Secure.DISPLAY_DENSITY_FORCED}, the same setting {@code wm density} writes.
     * It is a hidden Settings field (not in the public SDK stubs), so name it as a literal.
     */
    private static final String DISPLAY_DENSITY_FORCED = "display_density_forced";

    private final Context ctx;
    private final ApkInstaller installer;
    private final LocationBridge location;
    private final CameraBridge camera;
    private final WindowHost windowHost;

    CommandRouter(Context ctx, WindowHost windowHost) {
        this.ctx = ctx;
        this.installer = new ApkInstaller(ctx);
        this.location = new LocationBridge(ctx);
        this.camera = new CameraBridge(ctx);
        this.windowHost = windowHost;
    }

    void pollOnce() {
        JSONObject r;
        try {
            r = Agent.CONTROL.call(new JSONObject().put("op", "CMD_POLL").put("max", 8));
        } catch (JSONException e) {
            return;
        }
        if (r == null || !r.optBoolean("ok", false)) {
            return;
        }
        JSONArray cmds = r.optJSONArray("commands");
        if (cmds == null) {
            return;
        }
        for (int i = 0; i < cmds.length(); i++) {
            JSONObject c = cmds.optJSONObject(i);
            if (c != null) {
                execute(c);
            }
        }
    }

    private void execute(JSONObject cmd) {
        long id = cmd.optLong("id");
        String op = cmd.optString("op");
        String error = null;
        long resultWindowId = 0;
        int resultDisplayId = 0;
        boolean reportInput = false;
        try {
            switch (op) {
                case "APP_LAUNCH":
                    error = launch(cmd.optString("package"), cmd.optString("activity"),
                            cmd.optInt("display_id", 0));
                    break;
                case "WINDOW_CREATE":
                    resultWindowId = cmd.optLong("window_id");
                    resultDisplayId = windowHost.create(resultWindowId, cmd.optString("package"),
                            cmd.optInt("width", 480), cmd.optInt("height", 800),
                            cmd.optInt("dpi", 240));
                    reportInput = true;
                    break;
                case "WINDOW_RESIZE":
                    resultWindowId = cmd.optLong("window_id");
                    windowHost.resize(resultWindowId, cmd.optInt("width", 480),
                            cmd.optInt("height", 800), cmd.optInt("dpi", 240));
                    break;
                case "WINDOW_CLOSE":
                    resultWindowId = cmd.optLong("window_id");
                    windowHost.close(resultWindowId);
                    break;
                case "APP_STOP":
                    error = stop(cmd.optString("package"));
                    break;
                case "APK_INSTALL":
                    error = installer.install(cmd.optString("name"), cmd.optLong("size"));
                    break;
                case "FILE_RECEIVE":
                    error = receiveDroppedFile(cmd.optLong("drop_id"), cmd.optString("name"),
                            cmd.optLong("size"));
                    break;
                case "CAMERA_FRAME":
                    error = camera.receiveFrame(cmd.optLong("drop_id"), cmd.optString("name"),
                            cmd.optLong("size"), cmd.optInt("width", 1280),
                            cmd.optInt("height", 720));
                    break;
                case "CAMERA_STREAM_START":
                    error = CameraStream.INSTANCE.start(
                            cmd.optInt("width", 1280), cmd.optInt("height", 720),
                            cmd.optString("format", "mjpg"), cmd.optInt("fps", 30),
                            cmd.optString("source", "host"));
                    break;
                case "CAMERA_STREAM_STOP":
                    CameraStream.INSTANCE.stop();
                    break;
                case "LOCATION_SET":
                    error = location.update(
                            cmd.optDouble("lat"),
                            cmd.optDouble("lon"),
                            cmd.optDouble("alt", 0.0),
                            (float) cmd.optDouble("accuracy", 5.0),
                            (float) cmd.optDouble("speed", 0.0),
                            (float) cmd.optDouble("bearing", 0.0));
                    break;
                case "LOCATION_CLEAR":
                    error = location.clear();
                    break;
                case "DISPLAY0_FOCUS":
                    error = focusDisplay0();
                    break;
                case "DISPLAY_DENSITY":
                    error = setDisplayDensity(cmd.optInt("density", 0));
                    break;
                case "DISPLAY_SIZE":
                    error = setDisplaySize(cmd.optInt("width", 0), cmd.optInt("height", 0));
                    break;
                default:
                    error = "unknown_op:" + op;
            }
        } catch (IllegalStateException e) {
            Log.w(Agent.TAG, "command " + op + " failed", e);
            error = e.getMessage() != null ? e.getMessage() : String.valueOf(e);
        } catch (RuntimeException e) {
            Log.w(Agent.TAG, "command " + op + " failed", e);
            error = String.valueOf(e);
        }
        try {
            JSONObject res = new JSONObject().put("op", "CMD_RESULT").put("id", id)
                    .put("ok", error == null);
            if (error != null) {
                res.put("error", error);
            }
            if (resultWindowId > 0) {
                res.put("window_id", resultWindowId);
            }
            if (resultDisplayId > 0) {
                res.put("display_id", resultDisplayId);
            }
            if (reportInput) {
                // 输入注入不可用时窗口仍有画面，只会“点不动”；把状态带回宿主，
                // 让 windows.log 里能看到原因，而不是只能翻客机 logcat。
                res.put("input_ok", windowHost.inputAvailable());
            }
            Agent.CONTROL.call(res);
        } catch (JSONException ignored) {
        }
    }

    private String launch(String pkg, String activity, int displayId) {
        if (pkg.isEmpty()) {
            return "missing_package";
        }
        Intent intent;
        if (!activity.isEmpty()) {
            intent = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
                    .setComponent(new ComponentName(pkg, activity));
        } else {
            intent = ctx.getPackageManager().getLaunchIntentForPackage(pkg);
            if (intent == null) {
                return "no_launch_intent";
            }
        }
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_MULTIPLE_TASK
                | Intent.FLAG_ACTIVITY_RESET_TASK_IF_NEEDED);
        ActivityOptions opts = ActivityOptions.makeBasic();
        opts.setLaunchDisplayId(displayId);
        // Display 0 uses freeform (5) so the desktop product keeps windowed apps. A virtual
        // display is already a host window, so the app fills it (fullscreen, 1) instead of
        // drawing a second set of freeform decorations inside the display.
        try {
            Method m = ActivityOptions.class.getMethod("setLaunchWindowingMode", int.class);
            m.invoke(opts, displayId == 0 ? 5 : 1);
        } catch (ReflectiveOperationException | RuntimeException ignored) {
        }
        ctx.startActivity(intent, opts.toBundle());
        return null;
    }

    private String stop(String pkg) {
        if (pkg.isEmpty()) {
            return "missing_package";
        }
        try {
            Object am = ctx.getSystemService(Context.ACTIVITY_SERVICE);
            Method m = am.getClass().getMethod("forceStopPackage", String.class);
            m.invoke(am, pkg);
            return null;
        } catch (ReflectiveOperationException e) {
            return "force_stop_failed:" + e.getCause();
        }
    }

    private String focusDisplay0() {
        Intent home = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        ActivityOptions opts = ActivityOptions.makeBasic();
        opts.setLaunchDisplayId(0);
        ctx.startActivity(home, opts.toBundle());
        return null;
    }

    /**
     * Dynamic density for the main display, the same effect as {@code wm density <d>}:
     * {@code Settings.Secure.DISPLAY_DENSITY_FORCED} is the saved value (WindowManagerService
     * applies it at boot / display re-init), so persist it first and then apply it to the live
     * display through {@code IWindowManager.setForcedDisplayDensityForUser} — exactly what
     * {@code wm density} does (and it also writes the setting). {@code user} images have no
     * serial shell and no {@code su}, so this command is the only DPI path there. The agent is
     * platform-signed and hidden-API exempt (it reflectively injects input events already), and
     * {@code WRITE_SECURE_SETTINGS} is both the privileged-granted permission here and the check
     * WindowManagerService makes. Returns null on success, an error code otherwise.
     */
    private String setDisplayDensity(int density) {
        if (density <= 0) {
            return "invalid_density";
        }
        boolean saved = false;
        try {
            Settings.Secure.putInt(ctx.getContentResolver(), DISPLAY_DENSITY_FORCED, density);
            saved = true;
        } catch (RuntimeException e) {
            Log.w(Agent.TAG, "cannot persist display density: " + e);
        }
        String liveError = applyDisplayDensityLive(density);
        if (liveError == null) {
            return null;
        }
        // The value is saved and takes effect on the next boot, but the current session did not
        // change; say so instead of reporting a success the host cannot see.
        return saved ? liveError + ":saved_until_reboot" : liveError;
    }

    private String applyDisplayDensityLive(int density) {
        try {
            Object binder = Class.forName("android.os.ServiceManager")
                    .getMethod("getService", String.class).invoke(null, "window");
            if (binder == null) {
                return "display_density_no_window_service";
            }
            Object windowManager = Class.forName("android.view.IWindowManager$Stub")
                    .getMethod("asInterface", IBinder.class).invoke(null, binder);
            Method setDensity = Class.forName("android.view.IWindowManager")
                    .getMethod("setForcedDisplayDensityForUser",
                            int.class, int.class, int.class);
            // Pass the concrete user id (0 = system user) instead of
            // UserHandle.USER_CURRENT (-2): WindowManagerService routes the latter through
            // ActivityManager.handleIncomingUser, which requires INTERACT_ACROSS_USERS_FULL
            // for a non-system caller and failed on the user image. The image is single-user,
            // so resolving the current user on the host side of the call is unnecessary.
            int userId = android.os.Process.myUid() / 100000;
            setDensity.invoke(windowManager, Display.DEFAULT_DISPLAY, density, userId);
            Agent.log("info", "display density forced to " + density);
            return null;
        } catch (ReflectiveOperationException | RuntimeException e) {
            Throwable cause = e;
            while (cause.getCause() != null && cause.getCause() != cause) {
                cause = cause.getCause();
            }
            Log.w(Agent.TAG, "setForcedDisplayDensityForUser failed: " + e + " cause=" + cause);
            return "display_density:" + cause;
        }
    }

    /**
     * 动态分辨率，与 {@code wm size <宽>x<高>} 等价：{@code
     * IWindowManager.setForcedDisplaySize(displayId, width, height)}。启动器把宿主窗口的
     * 客户区尺寸发过来，客机按同一尺寸重新排版，宿主那边就能 1:1 显示、不会把整帧放大。
     *
     * <p>只改当前会话：{@code wm size} 默认也会写 {@code Settings.Secure.DISPLAY_SIZE_FORCED}，
     * 但这里不写，好让每次开机都从启动器请求的尺寸（窗口大小）开始，而不是上一次退出时的
     * 尺寸。返回 null 表示成功，否则是错误码。
     */
    private String setDisplaySize(int width, int height) {
        if (width < 200 || height < 200 || width > 8192 || height > 8192) {
            return "invalid_display_size";
        }
        try {
            Object binder = Class.forName("android.os.ServiceManager")
                    .getMethod("getService", String.class).invoke(null, "window");
            if (binder == null) {
                return "display_size_no_window_service";
            }
            Object windowManager = Class.forName("android.view.IWindowManager$Stub")
                    .getMethod("asInterface", IBinder.class).invoke(null, binder);
            Method setSize = Class.forName("android.view.IWindowManager")
                    .getMethod("setForcedDisplaySize", int.class, int.class, int.class);
            setSize.invoke(windowManager, Display.DEFAULT_DISPLAY, width, height);
            Agent.log("info", "display size forced to " + width + "x" + height);
            return null;
        } catch (ReflectiveOperationException | RuntimeException e) {
            Throwable cause = e;
            while (cause.getCause() != null && cause.getCause() != cause) {
                cause = cause.getCause();
            }
            Log.w(Agent.TAG, "setForcedDisplaySize failed: " + e + " cause=" + cause);
            return "display_size:" + cause;
        }
    }

    private String receiveDroppedFile(long dropId, String rawName, long size) {
        if (dropId <= 0) {
            return "missing_drop_id";
        }
        String name = sanitizeFileName(rawName, "drop.bin");
        ContentResolver resolver = ctx.getContentResolver();
        ContentValues values = new ContentValues();
        values.put(MediaStore.Downloads.DISPLAY_NAME, name);
        values.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
        values.put(MediaStore.Downloads.IS_PENDING, 1);
        Uri uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
        if (uri == null) {
            return "mediastore_insert_failed";
        }
        boolean success = false;
        try (OutputStream out = resolver.openOutputStream(uri)) {
            if (out == null) {
                return "mediastore_open_failed";
            }
            String err = streamDropToOutput(dropId, size, out);
            if (err != null) {
                return err;
            }
            out.flush();
            ContentValues done = new ContentValues();
            done.put(MediaStore.Downloads.IS_PENDING, 0);
            resolver.update(uri, done, null, null);
            success = true;
            Agent.log("info", "received dropped file: " + name + " (" + size + " bytes)");
            return null;
        } catch (IOException | RuntimeException e) {
            return "drop_write:" + e;
        } finally {
            if (!success) {
                try {
                    resolver.delete(uri, null, null);
                } catch (RuntimeException ignored) {
                }
            }
        }
    }

    static String streamDropToOutput(long dropId, long size, OutputStream out) {
        try {
            long off = 0;
            while (off < size) {
                int want = (int) Math.min(DataClient.CHUNK, size - off);
                DataClient.Reply r = Agent.DATA.dropRead(dropId, off, want);
                if (!r.ok() || r.payload == null || r.payload.length == 0) {
                    return "drop_read:" + r.error();
                }
                out.write(r.payload);
                off += r.payload.length;
            }
            return null;
        } catch (IOException | RuntimeException e) {
            return "drop_stream:" + e;
        }
    }

    static String sanitizeFileName(String raw, String fallback) {
        if (raw == null || raw.isEmpty()) {
            return fallback;
        }
        int slash = Math.max(raw.lastIndexOf('/'), raw.lastIndexOf('\\'));
        String base = slash >= 0 ? raw.substring(slash + 1) : raw;
        if (base.isEmpty() || ".".equals(base) || "..".equals(base)) {
            return fallback;
        }
        return base.replace('\0', '_');
    }

    static boolean packageInstalled(Context ctx, String pkg) {
        try {
            ctx.getPackageManager().getPackageInfo(pkg, 0);
            return true;
        } catch (PackageManager.NameNotFoundException e) {
            return false;
        }
    }
}

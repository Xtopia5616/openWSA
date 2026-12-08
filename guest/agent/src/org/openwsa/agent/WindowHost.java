package org.openwsa.agent;

import android.content.Context;
import android.hardware.display.DisplayManager;
import android.os.IBinder;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * Guest-side window sessions: trusted virtual display per host window, frame queue and input
 * injection. Protocol: docs/design/guest-agent.md section 3.1.
 */
final class WindowHost {
    private static final String TAG = Agent.TAG;

    private final Context ctx;
    private final DisplayManager displayManager;
    private final InputInjector input;
    private final Map<Long, WindowSession> sessions = new HashMap<>();
    /**
     * 单窗口模式：宿主通过 {@code input_ready} 通知它会把 crosvm 窗口的右键/中键/滚轮
     * 发给 {@code window_id=0}（Display 0）。收到后事件线程改为 20 ms 长轮询。
     */
    private volatile boolean display0Input;

    WindowHost(Context ctx) {
        this.ctx = ctx;
        displayManager = ctx.getSystemService(DisplayManager.class);
        InputInjector injector = null;
        try {
            injector = new InputInjector(ctx);
        } catch (ReflectiveOperationException | RuntimeException e) {
            Log.w(TAG, "input injector unavailable", e);
        }
        input = injector;
    }

    /**
     * Creates the virtual display for a host window and returns its display id.
     *
     * @throws IllegalStateException with {@code trusted_display_denied} when the platform
     *     permission or a trusted display is missing.
     */
    synchronized int create(long windowId, String packageName, int width, int height, int dpi) {
        WindowSession old = sessions.remove(windowId);
        if (old != null) {
            old.close();
        }
        WindowSession session = new WindowSession(ctx, displayManager, windowId,
                packageName, width, height, dpi);
        try {
            int displayId = session.open();
            sessions.put(windowId, session);
            return displayId;
        } catch (SecurityException e) {
            Log.w(TAG, "trusted display denied", e);
            session.close();
            throw new IllegalStateException("trusted_display_denied");
        } catch (RuntimeException e) {
            session.close();
            throw new IllegalStateException("display_create_failed:" + e);
        }
    }

    synchronized void resize(long windowId, int width, int height, int dpi) {
        WindowSession session = sessions.get(windowId);
        if (session != null) {
            session.resize(width, height, dpi);
        }
    }

    synchronized void close(long windowId) {
        WindowSession session = sessions.remove(windowId);
        if (session != null) {
            if (Agent.focusedWindowId == windowId) {
                Agent.focusedWindowId = 0;
                Agent.focusedDisplayId = 0;
            }
            session.close();
            Agent.log("info", "window " + windowId + " closed");
        }
    }

    synchronized boolean hasWindows() {
        return !sessions.isEmpty();
    }

    /** Whether input injection is available; reported with WINDOW_CREATE so the host can log it. */
    synchronized boolean inputAvailable() {
        return input != null;
    }

    /** Long-polls the host for input events and dispatches them to the matching session. */
    void pollEvents() {
        boolean active;
        synchronized (this) {
            active = display0Input || !sessions.isEmpty();
        }
        JSONObject request = new JSONObject();
        try {
            request.put("op", "EVENT_POLL").put("wait_ms", active ? 20 : 0);
        } catch (JSONException ignored) {
            return;
        }
        JSONObject response = Agent.EVENTS.call(request);
        if (response == null) {
            sleep(100);
            return;
        }
        JSONArray events = response.optJSONArray("events");
        if (events == null) {
            return;
        }
        for (int i = 0; i < events.length(); i++) {
            JSONObject event = events.optJSONObject(i);
            if (event != null) {
                dispatch(event);
            }
        }
    }

    private void dispatch(JSONObject event) {
        if (input == null) {
            return;
        }
        String kind = event.optString("kind");
        if ("input_ready".equals(kind)) {
            display0Input = true;
            return;
        }
        long windowId = event.optLong("window_id");
        int displayId;
        if (windowId == 0) {
            // 单窗口模式的主显示：没有 WindowSession，直接注入 Display 0。
            displayId = 0;
        } else {
            WindowSession session;
            synchronized (this) {
                session = sessions.get(windowId);
            }
            if (session == null) {
                return;
            }
            displayId = session.displayId();
        }
        switch (kind) {
            case "focus":
                Agent.focusedWindowId = windowId;
                Agent.focusedDisplayId = displayId;
                focusGuestDisplay(displayId);
                break;
            case "pointer": {
                String action = event.optString("action");
                if ("down".equals(action)) {
                    Agent.focusedWindowId = windowId;
                    Agent.focusedDisplayId = displayId;
                }
                input.pointer(displayId, action,
                        (float) event.optDouble("x"), (float) event.optDouble("y"),
                        event.optInt("button"), event.optInt("buttons"));
                break;
            }
            case "key":
                input.key(displayId, event.optInt("keycode"), event.optBoolean("down"));
                break;
            case "wheel":
                input.wheel(displayId, (float) event.optDouble("x"),
                        (float) event.optDouble("y"), event.optInt("delta"),
                        "x".equals(event.optString("axis")));
                break;
            default:
                break;
        }
    }

    private static void focusGuestDisplay(int displayId) {
        if (displayId <= 0) {
            return;
        }
        try {
            Object binder = Class.forName("android.os.ServiceManager")
                    .getMethod("getService", String.class).invoke(null, "activity_task");
            if (binder == null) {
                return;
            }
            Object atm = Class.forName("android.app.IActivityTaskManager$Stub")
                    .getMethod("asInterface", IBinder.class).invoke(null, binder);
            Method focusTop = atm.getClass().getMethod("focusTopTask", int.class);
            focusTop.invoke(atm, displayId);
        } catch (ReflectiveOperationException | RuntimeException ignored) {
            // Optional system API; pointer clicks with FLAG_OWN_FOCUS also focus the display.
        }
    }

    /** Whether the event thread should keep long-polling instead of sleeping 500 ms. */
    synchronized boolean needsPolling() {
        return display0Input || !sessions.isEmpty();
    }

    synchronized void closeAll() {
        List<Long> ids = new ArrayList<>(sessions.keySet());
        for (Long id : ids) {
            WindowSession session = sessions.remove(id);
            if (session != null) {
                session.close();
            }
        }
    }

    private static void sleep(long millis) {
        try {
            Thread.sleep(millis);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
    }
}

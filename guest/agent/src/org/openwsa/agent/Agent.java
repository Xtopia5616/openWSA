package org.openwsa.agent;

import android.content.Context;

/** Process-wide holder for the vsock clients shared by all agent components. */
final class Agent {
    static final String TAG = "OpenWSA";
    static final ControlClient CONTROL = new ControlClient();
    static final DataClient DATA = new DataClient();
    /** Dedicated long-poll connection for EVENT_POLL; must not block CMD_POLL/IME. */
    static final ControlClient EVENTS = new ControlClient();

    static volatile boolean imeReady;
    static volatile boolean accessibilityReady;
    static volatile boolean notificationReady;
    /** Target display/window currently focused on the host side; used to guard IME routing. */
    static volatile int focusedDisplayId;
    static volatile long focusedWindowId;

    private Agent() {}

    static void log(String level, String message) {
        try {
            CONTROL.call(new org.json.JSONObject().put("op", "EVENT_LOG")
                    .put("level", level).put("message", message));
        } catch (org.json.JSONException ignored) {
        }
    }

    static void start(Context ctx) {
        ctx.startForegroundService(new android.content.Intent(ctx, AgentService.class));
    }
}

package org.openwsa.agent;

import android.app.Dialog;
import android.inputmethodservice.InputMethodService;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.Display;
import android.view.View;
import android.view.Window;
import android.view.inputmethod.InputConnection;

import org.json.JSONArray;
import org.json.JSONObject;

/** Auxiliary IME with no soft keyboard; commits text the host IME composed (ADR-0014). */
public class ImeService extends InputMethodService {
    private static volatile ImeService current;
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static long lastSeq;

    @Override
    public void onCreate() {
        super.onCreate();
        current = this;
        Agent.imeReady = true;
        Agent.start(this);
    }

    @Override
    public void onDestroy() {
        if (current == this) {
            current = null;
            Agent.imeReady = false;
        }
        super.onDestroy();
    }

    @Override
    public View onCreateInputView() {
        return null;
    }

    @Override
    public boolean onEvaluateInputViewShown() {
        return false;
    }

    @Override
    public boolean onEvaluateFullscreenMode() {
        return false;
    }

    /** Called from the agent thread every 100 ms. */
    static void pollOnce() {
        if (current == null) {
            return;
        }
        JSONObject r = Agent.CONTROL.call("IME_POLL");
        if (r == null || !r.optBoolean("ok", false)) {
            return;
        }
        JSONArray events = r.optJSONArray("events");
        if (events == null) {
            return;
        }
        for (int i = 0; i < events.length(); i++) {
            JSONObject e = events.optJSONObject(i);
            if (e == null) {
                continue;
            }
            long seq = e.optLong("seq");
            if (seq != 0 && seq <= lastSeq) {
                continue;
            }
            lastSeq = Math.max(lastSeq, seq);
            final String text = e.optString("text");
            final int targetDisplayId = e.optInt("display_id", -1);
            final long targetWindowId = e.optLong("window_id", 0);
            MAIN.post(() -> {
                ImeService svc = current;
                if (svc == null || text.isEmpty()) {
                    return;
                }
                if (!matchesTargetDisplay(svc, targetDisplayId, targetWindowId)) {
                    return;
                }
                InputConnection ic = svc.getCurrentInputConnection();
                if (ic != null) {
                    ic.commitText(text, 1);
                }
            });
        }
    }

    private static boolean matchesTargetDisplay(ImeService svc, int targetDisplayId,
            long targetWindowId) {
        if (targetDisplayId >= 0) {
            int imeDisplayId = currentDisplayId(svc);
            if (imeDisplayId >= 0 && imeDisplayId != targetDisplayId) {
                Log.w(Agent.TAG, "dropping IME commit for display=" + targetDisplayId
                        + " (current IME display=" + imeDisplayId + ")");
                return false;
            }
            if (imeDisplayId < 0 && Agent.focusedDisplayId != targetDisplayId) {
                Log.w(Agent.TAG, "dropping IME commit for display=" + targetDisplayId
                        + " (focused display=" + Agent.focusedDisplayId + ")");
                return false;
            }
        }
        if (targetWindowId > 0 && Agent.focusedWindowId != 0
                && Agent.focusedWindowId != targetWindowId) {
            Log.w(Agent.TAG, "dropping IME commit for window=" + targetWindowId
                    + " (focused window=" + Agent.focusedWindowId + ")");
            return false;
        }
        return true;
    }

    private static int currentDisplayId(ImeService svc) {
        try {
            Dialog d = svc.getWindow();
            if (d != null) {
                Window w = d.getWindow();
                if (w != null && w.getDecorView() != null) {
                    Display disp = w.getDecorView().getDisplay();
                    if (disp != null) {
                        return disp.getDisplayId();
                    }
                }
            }
        } catch (RuntimeException ignored) {
        }
        try {
            Display disp = svc.getDisplay();
            if (disp != null) {
                return disp.getDisplayId();
            }
        } catch (RuntimeException ignored) {
        }
        return -1;
    }
}

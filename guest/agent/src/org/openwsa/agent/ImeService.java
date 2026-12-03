package org.openwsa.agent;

import android.inputmethodservice.InputMethodService;
import android.os.Handler;
import android.os.Looper;
import android.view.View;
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
            MAIN.post(() -> {
                ImeService svc = current;
                if (svc == null) {
                    return;
                }
                InputConnection ic = svc.getCurrentInputConnection();
                if (ic != null && !text.isEmpty()) {
                    ic.commitText(text, 1);
                }
            });
        }
    }
}

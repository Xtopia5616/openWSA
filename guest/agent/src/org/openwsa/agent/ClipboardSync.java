package org.openwsa.agent;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;

import org.json.JSONException;
import org.json.JSONObject;

/** Two-way clipboard sync; reads/writes the primary clip while the agent IME is default. */
final class ClipboardSync {
    private final Context ctx;
    private final ClipboardManager cm;
    private String lastGuest = "";
    private String lastHost = "";
    private boolean disabled;

    ClipboardSync(Context ctx) {
        this.ctx = ctx;
        cm = ctx.getSystemService(ClipboardManager.class);
    }

    void syncOnce() {
        if (disabled && !Agent.CONTROL.isConnected()) {
            disabled = false;
        }
        // Guest -> host when the guest clip changed.
        String guest = currentText();
        if (guest != null && !guest.equals(lastGuest)) {
            lastGuest = guest;
            if (!guest.equals(lastHost)) {
                try {
                    JSONObject r = Agent.CONTROL.call(new JSONObject()
                            .put("op", "CLIPBOARD_SET").put("text", guest));
                    if (r != null && !r.optBoolean("ok", true)) {
                        disabled = true;
                    }
                } catch (JSONException ignored) {
                }
            }
        }
        if (disabled) {
            return;
        }
        // Host -> guest when the host clip differs from what we last saw.
        JSONObject r = Agent.CONTROL.call("CLIPBOARD_GET");
        if (r == null) {
            return;
        }
        if (!r.optBoolean("ok", false)) {
            disabled = "clipboard_disabled".equals(r.optString("error"));
            return;
        }
        String host = r.optString("text", "");
        if (!host.isEmpty() && !host.equals(lastHost)) {
            lastHost = host;
            if (!host.equals(guest)) {
                cm.setPrimaryClip(ClipData.newPlainText("openwsa", host));
                lastGuest = host;
            }
        }
    }

    private String currentText() {
        try {
            ClipData d = cm.getPrimaryClip();
            if (d == null || d.getItemCount() == 0) {
                return null;
            }
            CharSequence t = d.getItemAt(0).coerceToText(ctx);
            return t == null ? null : t.toString();
        } catch (RuntimeException e) {
            return null;
        }
    }
}

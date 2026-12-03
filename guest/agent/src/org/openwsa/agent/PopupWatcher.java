package org.openwsa.agent;

import android.accessibilityservice.AccessibilityService;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;

import org.json.JSONException;
import org.json.JSONObject;

/** Detects system dialogs (permission prompts etc.) landing on Display 0 and reports them. */
public class PopupWatcher extends AccessibilityService {
    private static final String[] SYSTEM_PACKAGES = {
        "com.android.permissioncontroller",
        "com.google.android.permissioncontroller",
        "com.android.systemui",
        "android",
        "com.android.packageinstaller",
    };

    private String lastKey = "";

    @Override
    protected void onServiceConnected() {
        Agent.accessibilityReady = true;
        Agent.start(this);
    }

    @Override
    public boolean onUnbind(android.content.Intent intent) {
        Agent.accessibilityReady = false;
        return super.onUnbind(intent);
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {
        if (event.getEventType() != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) {
            return;
        }
        CharSequence pkgSeq = event.getPackageName();
        if (pkgSeq == null) {
            return;
        }
        String pkg = pkgSeq.toString();
        boolean system = false;
        for (String p : SYSTEM_PACKAGES) {
            if (p.equals(pkg)) {
                system = true;
                break;
            }
        }
        if (!system) {
            return;
        }
        AccessibilityNodeInfo root = getRootInActiveWindow();
        if (root == null || root.getWindow() == null) {
            return;
        }
        if (root.getWindow().getDisplayId() != 0) {
            return;
        }
        CharSequence cls = event.getClassName();
        // Skip the bare system UI shell windows; only dialogs are interesting.
        if (cls == null || !cls.toString().toLowerCase().contains("dialog")
                && !pkg.contains("permissioncontroller") && !pkg.contains("packageinstaller")) {
            return;
        }
        String title = "";
        if (!event.getText().isEmpty() && event.getText().get(0) != null) {
            title = event.getText().get(0).toString();
        }
        String key = pkg + "|" + title;
        if (key.equals(lastKey)) {
            return;
        }
        lastKey = key;
        try {
            Agent.CONTROL.call(new JSONObject().put("op", "DISPLAY0_ALERT")
                    .put("package", pkg).put("title", title));
        } catch (JSONException ignored) {
        }
    }

    @Override
    public void onInterrupt() {}
}

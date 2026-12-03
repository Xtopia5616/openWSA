package org.openwsa.agent;

import android.app.Notification;
import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;

import org.json.JSONException;
import org.json.JSONObject;

/** Forwards guest notifications to the host and withdraws them when dismissed. */
public class NotificationBridge extends NotificationListenerService {
    @Override
    public void onListenerConnected() {
        Agent.notificationReady = true;
        Agent.start(this);
    }

    @Override
    public void onListenerDisconnected() {
        Agent.notificationReady = false;
    }

    @Override
    public void onNotificationPosted(StatusBarNotification sbn) {
        if (sbn.getPackageName().equals(getPackageName()) || sbn.isOngoing()
                && (sbn.getNotification().flags & Notification.FLAG_FOREGROUND_SERVICE) != 0) {
            return;
        }
        Notification n = sbn.getNotification();
        CharSequence title = n.extras.getCharSequence(Notification.EXTRA_TITLE);
        CharSequence text = n.extras.getCharSequence(Notification.EXTRA_TEXT);
        try {
            Agent.CONTROL.call(new JSONObject()
                    .put("op", "NOTIFY_POST")
                    .put("id", sbn.getId() ^ sbn.getPackageName().hashCode())
                    .put("package", sbn.getPackageName())
                    .put("title", title == null ? "" : title.toString())
                    .put("text", text == null ? "" : text.toString()));
        } catch (JSONException ignored) {
        }
    }

    @Override
    public void onNotificationRemoved(StatusBarNotification sbn) {
        try {
            Agent.CONTROL.call(new JSONObject().put("op", "NOTIFY_REMOVE")
                    .put("id", sbn.getId() ^ sbn.getPackageName().hashCode()));
        } catch (JSONException ignored) {
        }
    }
}

package org.openwsa.agent;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;

/** Receives the PackageInstaller commit status and wakes the waiting install command. */
public class InstallResultReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        int session = intent.getIntExtra("session", -1);
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS,
                PackageInstaller.STATUS_FAILURE);
        String message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            // The agent is privileged, so this means installation is not silent here.
            status = PackageInstaller.STATUS_FAILURE_BLOCKED;
            message = "user_action_required";
        }
        ApkInstaller.Receiver.deliver(session, status, message);
    }
}

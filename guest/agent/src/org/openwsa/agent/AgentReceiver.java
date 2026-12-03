package org.openwsa.agent;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/** Starts the agent service at boot and after the package is replaced. */
public class AgentReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        Agent.start(context);
    }
}

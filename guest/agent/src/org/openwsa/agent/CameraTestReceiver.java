package org.openwsa.agent;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/**
 * Starts or stops the camera stream from the guest shell, for checking the guest half without a
 * host. Guarded by android.permission.DUMP in the manifest, so only shell and root can send it.
 *
 * <pre>
 * am broadcast -a org.openwsa.agent.CAMERA_STREAM -n org.openwsa.agent/.CameraTestReceiver \
 *     --es op start --ei width 640 --ei height 480 --es source test
 * am broadcast -a org.openwsa.agent.CAMERA_STREAM -n org.openwsa.agent/.CameraTestReceiver --es op stop
 * </pre>
 *
 * The result is the broadcast result data ("ok" or an error code) and a logcat line.
 */
public class CameraTestReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        String op = intent.getStringExtra("op");
        String result;
        if ("stop".equals(op)) {
            CameraStream.INSTANCE.stop();
            result = "ok";
        } else if ("start".equals(op)) {
            String err = CameraStream.INSTANCE.start(
                    intent.getIntExtra("width", 640),
                    intent.getIntExtra("height", 480),
                    orDefault(intent.getStringExtra("format"), "yuyv"),
                    intent.getIntExtra("fps", 30),
                    orDefault(intent.getStringExtra("source"), "test"));
            result = err == null ? "ok" : err;
        } else {
            result = "bad_op";
        }
        android.util.Log.i(Agent.TAG, "camera stream " + op + ": " + result);
        if (isOrderedBroadcast()) {
            setResultData(result);
        }
    }

    private static String orDefault(String v, String d) {
        return v == null || v.isEmpty() ? d : v;
    }
}

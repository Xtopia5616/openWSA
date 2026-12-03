package org.openwsa.arm64probe;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;
import android.widget.TextView;

/**
 * Minimal ARM64-only probe UI. Loading the native library is the point: if the
 * process is translating, the JIT cache shows up as memfd:exec in /proc/pid/maps.
 */
public class Probe extends Activity {
    private static final String TAG = "Arm64Probe";

    static {
        System.loadLibrary("arm64probe");
    }

    public static native String abi();

    public static native long workload(int rounds);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        TextView view = new TextView(this);
        StringBuilder sb = new StringBuilder();
        String reported = "native-load-failed";
        String acc = "n/a";
        try {
            reported = abi();
            acc = Long.toString(workload(200000));
        } catch (Throwable t) {
            Log.e(TAG, "probe failed", t);
            sb.append("error: ").append(t).append('\n');
        }
        sb.append("ABI: ").append(reported).append('\n');
        sb.append("WORKLOAD: ").append(acc).append('\n');
        view.setText(sb.toString());
        Log.i(TAG, sb.toString().replace('\n', ' '));
        setContentView(view);
    }
}

// Debug helper used once: install the repacked com.android.media.swcodec APEX and
// activate it without a serial console.
//
// `pm` runs the shell command inside system_server (system uid), so the APEX has to be
// readable by that uid: the app's private files dir is not. Write it into the public
// Downloads collection instead (MediaStore, same path the agent uses for dropped files)
// and hand that path to `pm install --apex`.
package org.openwsa.apexinstall;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.net.Uri;
import android.os.Bundle;
import android.os.Environment;
import android.provider.MediaStore;
import android.util.Log;

import java.io.BufferedReader;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;

public class InstallActivity extends Activity {
    private static final String TAG = "OpenWsaApexInstall";
    private static final String NAME = "swcodec.apex";

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        new Thread(this::install, "apex-install").start();
    }

    private void install() {
        try {
            ContentResolver resolver = getContentResolver();
            ContentValues values = new ContentValues();
            values.put(MediaStore.Downloads.DISPLAY_NAME, NAME);
            values.put(MediaStore.Downloads.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS);
            values.put(MediaStore.Downloads.IS_PENDING, 1);
            Uri uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values);
            if (uri == null) {
                Log.e(TAG, "MediaStore insert failed");
                return;
            }
            try (InputStream in = getAssets().open(NAME);
                 OutputStream out = resolver.openOutputStream(uri)) {
                byte[] buf = new byte[1 << 16];
                int n;
                while ((n = in.read(buf)) > 0) {
                    out.write(buf, 0, n);
                }
            }
            values.clear();
            values.put(MediaStore.Downloads.IS_PENDING, 0);
            resolver.update(uri, values, null, null);

            String path = "/data/media/0/" + Environment.DIRECTORY_DOWNLOADS + "/" + NAME;
            Log.i(TAG, "staged " + path + " uri=" + uri);

            ProcessBuilder pb = new ProcessBuilder(
                    "pm", "install", "--apex", "--force-non-staged", path);
            pb.redirectErrorStream(true);
            Process p = pb.start();
            StringBuilder sb = new StringBuilder();
            try (BufferedReader r = new BufferedReader(new InputStreamReader(p.getInputStream()))) {
                String line;
                while ((line = r.readLine()) != null) {
                    sb.append(line).append('\n');
                }
            }
            int rc = p.waitFor();
            Log.i(TAG, "pm rc=" + rc + " output=" + sb);
        } catch (Throwable t) {
            Log.e(TAG, "install failed", t);
        }
    }
}


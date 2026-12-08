package org.openwsa.safprobe;

import android.app.Activity;
import android.app.AppOpsManager;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.provider.Settings;
import android.content.ContentResolver;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;

import java.io.InputStream;
import java.io.OutputStream;

/**
 * SAF 读写探针：用平台签名拿到的 MANAGE_DOCUMENTS 直接访问 OpenWSA 的
 * DocumentsProvider，读出共享目录里的 hello.txt，再写回一行标记。
 *
 * <p>结果只写 logcat：{@code SAF_ROOTS}、{@code SAF_READ_OK}、{@code SAF_WRITE_OK}，
 * 失败时写 {@code *_FAILED}。这样宿主不需要在文件选择器里点选。
 */
public class Probe extends Activity {
    private static final String TAG = "OpenWSASaf";
    private static final Uri ROOT = Uri.parse("content://org.openwsa.agent.documents/root/share");
    private static final Uri DOC =
            Uri.parse("content://org.openwsa.agent.documents/document/share%2Fhello.txt");

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        ContentResolver cr = getContentResolver();
        try {
            int before = Settings.Secure.getInt(cr, "mirror_built_in_display", -1);
            Log.i(TAG, "MIRROR_BEFORE:" + before);
            Settings.Secure.putInt(cr, "mirror_built_in_display", 0);
            int after = Settings.Secure.getInt(cr, "mirror_built_in_display", -1);
            Log.i(TAG, "MIRROR_AFTER:" + after);
        } catch (Exception e) {
            Log.w(TAG, "MIRROR_SET_FAILED:" + e);
        }
        try (Cursor c = cr.query(ROOT, null, null, null, null)) {
            StringBuilder ids = new StringBuilder();
            while (c != null && c.moveToNext()) {
                ids.append(c.getString(0)).append(' ');
            }
            Log.i(TAG, "SAF_ROOTS:" + ids);
        } catch (Exception e) {
            Log.w(TAG, "SAF_ROOTS_FAILED:" + e);
        }
        try (InputStream in = cr.openInputStream(DOC)) {
            byte[] buf = new byte[4096];
            int n = in.read(buf);
            String text = n > 0 ? new String(buf, 0, n, "UTF-8") : "";
            Log.i(TAG, "SAF_READ_OK:" + text.replace("\n", "\\n"));
        } catch (Exception e) {
            Log.w(TAG, "SAF_READ_FAILED:" + e);
        }
        try (OutputStream out = cr.openOutputStream(DOC, "wt")) {
            String text = "OPENWSA_SAF_WRITE " + System.currentTimeMillis() + "\n";
            out.write(text.getBytes("UTF-8"));
            out.flush();
            Log.i(TAG, "SAF_WRITE_OK:" + text.trim());
        } catch (Exception e) {
            Log.w(TAG, "SAF_WRITE_FAILED:" + e);
        }
        reportRuntimePermissions();
        finish();
    }

    /** 记录代理的运行时权限与 mock location app-op，替代逐项 UI 授权验收。 */
    private void reportRuntimePermissions() {
        int agentUid = -1;
        try {
            PackageManager pm = getPackageManager();
            PackageInfo info = pm.getPackageInfo(
                    "org.openwsa.agent", PackageManager.GET_PERMISSIONS);
            ApplicationInfo ai = info.applicationInfo;
            agentUid = ai.uid;
            StringBuilder granted = new StringBuilder();
            for (String perm : info.requestedPermissions) {
                if (pm.checkPermission(perm, "org.openwsa.agent") == PackageManager.PERMISSION_GRANTED) {
                    granted.append(perm).append(' ');
                }
            }
            Log.i(TAG, "SAF_AGENT_PERMS: uid=" + ai.uid + " granted=" + granted);
        } catch (Exception e) {
            Log.w(TAG, "SAF_AGENT_PERMS_FAILED:" + e);
        }
        try {
            AppOpsManager ops = getSystemService(AppOpsManager.class);
            int mode = ops.unsafeCheckOpNoThrow("android:mock_location", agentUid,
                    "org.openwsa.agent");
            Log.i(TAG, "SAF_MOCK_LOCATION_MODE:" + mode);
        } catch (Exception e) {
            Log.w(TAG, "SAF_MOCK_LOCATION_FAILED:" + e);
        }
    }
}




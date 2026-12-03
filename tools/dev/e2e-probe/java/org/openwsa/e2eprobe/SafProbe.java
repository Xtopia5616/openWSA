package org.openwsa.e2eprobe;

import android.app.Activity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import android.util.Log;

import java.io.InputStream;
import java.io.OutputStream;

/**
 * SAF 探针：在 OpenWSA 共享根上打开一个文档，读回内容后再写回一行标记。
 *
 * <p>宿主用 `openwsa launch org.openwsa.e2eprobe --activity .SafProbe` 拉起它，
 * 文件选择器会直接落在 `content://org.openwsa.agent.documents/root/share`，
 * 选中文档后结果写进 logcat：`SAF_READ_OK` / `SAF_WRITE_OK`。
 */
public class SafProbe extends Activity {
    private static final String TAG = "OpenWSAE2E";
    private static final int PICK = 1001;
    private static final Uri ROOT = Uri.parse("content://org.openwsa.agent.documents/root/share");

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*")
                .putExtra(DocumentsContract.EXTRA_INITIAL_URI, ROOT)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
                        | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
        startActivityForResult(intent, PICK);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK || result != RESULT_OK || data == null || data.getData() == null) {
            Log.w(TAG, "SAF_CANCEL result=" + result);
            finish();
            return;
        }
        Uri uri = data.getData();
        Log.i(TAG, "SAF_URI:" + uri);
        try (Cursor c = getContentResolver().query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                Log.i(TAG, "SAF_NAME:" + c.getString(c.getColumnIndex(OpenableColumns.DISPLAY_NAME)));
            }
        } catch (RuntimeException e) {
            Log.w(TAG, "SAF_QUERY_FAILED:" + e);
        }
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            byte[] buf = new byte[8192];
            int n = in.read(buf);
            String text = n > 0 ? new String(buf, 0, n, "UTF-8") : "";
            Log.i(TAG, "SAF_READ_OK:" + text.replace("\n", "\\n"));
        } catch (Exception e) {
            Log.w(TAG, "SAF_READ_FAILED:" + e);
        }
        try (OutputStream out = getContentResolver().openOutputStream(uri, "wt")) {
            String text = "OPENWSA_SAF_WRITE " + System.currentTimeMillis() + "\n";
            out.write(text.getBytes("UTF-8"));
            out.flush();
            Log.i(TAG, "SAF_WRITE_OK:" + text.trim());
        } catch (Exception e) {
            Log.w(TAG, "SAF_WRITE_FAILED:" + e);
        }
        finish();
    }
}

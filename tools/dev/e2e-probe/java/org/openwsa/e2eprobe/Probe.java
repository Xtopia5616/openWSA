package org.openwsa.e2eprobe;

import android.app.Activity;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.TextWatcher;
import android.util.Log;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;

/**
 * 客机侧端到端探针：宿主通过命令管道安装并启动它，随后从 logcat 读取它记录的
 * 剪贴板、通知与输入法上屏结果。
 *
 * <p>它只依赖公开 API，随宿主 e2e 脚本一起使用，不进镜像。
 */
public class Probe extends Activity {
    private static final String TAG = "OpenWSAE2E";
    private static final String CHANNEL = "openwsa_e2e";
    private EditText input;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        Log.i(TAG, "PROBE_START");

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        TextView label = new TextView(this);
        label.setText("OpenWSA E2E probe");
        input = new EditText(this);
        input.setSingleLine(true);
        root.addView(label);
        root.addView(input);
        setContentView(root);
        input.requestFocus();

        input.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int st, int c, int a) {}
            @Override public void onTextChanged(CharSequence s, int st, int b, int c) {}
            @Override public void afterTextChanged(Editable s) {
                Log.i(TAG, "PROBE_TEXT:" + s.toString());
            }
        });

        postNotification();
        readClipboard();
        writeClipboard();
        watchClipboard();
    }

    private void postNotification() {
        try {
            NotificationManager nm = getSystemService(NotificationManager.class);
            nm.createNotificationChannel(new NotificationChannel(CHANNEL, "OpenWSA E2E",
                    NotificationManager.IMPORTANCE_DEFAULT));
            Intent open = new Intent(this, Probe.class)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            PendingIntent pending = PendingIntent.getActivity(this, 0, open,
                    PendingIntent.FLAG_IMMUTABLE);
            android.app.Notification n = new android.app.Notification.Builder(this, CHANNEL)
                    .setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
                    .setContentTitle("来自客机的通知")
                    .setContentText("OpenWSA e2e notification body")
                    .setContentIntent(pending)
                    .build();
            nm.notify(4242, n);
            Log.i(TAG, "PROBE_NOTIFY_SENT");
        } catch (RuntimeException e) {
            Log.w(TAG, "PROBE_NOTIFY_FAILED:" + e);
        }
    }

    private void readClipboard() {
        try {
            ClipboardManager cm = getSystemService(ClipboardManager.class);
            ClipData clip = cm.getPrimaryClip();
            String text = clip == null || clip.getItemCount() == 0
                    ? "<empty>" : String.valueOf(clip.getItemAt(0).coerceToText(this));
            Log.i(TAG, "PROBE_CLIP_READ:" + text);
        } catch (RuntimeException e) {
            Log.w(TAG, "PROBE_CLIP_READ_FAILED:" + e);
        }
    }

    private void writeClipboard() {
        try {
            ClipboardManager cm = getSystemService(ClipboardManager.class);
            long stamp = System.currentTimeMillis();
            cm.setPrimaryClip(ClipData.newPlainText("openwsa",
                    "PROBE-GUEST-CLIP-" + stamp));
            Log.i(TAG, "PROBE_CLIP_SET:PROBE-GUEST-CLIP-" + stamp);
        } catch (RuntimeException e) {
            Log.w(TAG, "PROBE_CLIP_SET_FAILED:" + e);
        }
    }

    private void watchClipboard() {
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        Handler main = new Handler(Looper.getMainLooper());
        cm.addPrimaryClipChangedListener(() -> {
            try {
                ClipData clip = cm.getPrimaryClip();
                String text = clip == null || clip.getItemCount() == 0
                        ? "<empty>" : String.valueOf(clip.getItemAt(0).coerceToText(this));
                Log.i(TAG, "PROBE_CLIP_CHANGED:" + text);
            } catch (RuntimeException e) {
                Log.w(TAG, "PROBE_CLIP_CHANGED_FAILED:" + e);
            }
        });
        // 每 2 秒记录一次输入框内容，避免 TextWatcher 未触发时漏判。
        Runnable tick = new Runnable() {
            @Override public void run() {
                if (input != null) {
                    Log.i(TAG, "PROBE_EDIT:" + input.getText());
                }
                main.postDelayed(this, 2000);
            }
        };
        main.postDelayed(tick, 2000);
    }

    static Context unused() {
        return null;
    }
}

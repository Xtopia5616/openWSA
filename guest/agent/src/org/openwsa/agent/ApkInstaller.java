package org.openwsa.agent;

import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInstaller;

import org.json.JSONObject;

import java.io.IOException;
import java.io.OutputStream;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** Pulls the host-staged APK over the data channel and installs it silently. */
final class ApkInstaller {
    private static final ConcurrentHashMap<Integer, Result> PENDING = new ConcurrentHashMap<>();

    static final class Result {
        final CountDownLatch done = new CountDownLatch(1);
        volatile int status;
        volatile String message;
    }

    private final Context ctx;

    ApkInstaller(Context ctx) {
        this.ctx = ctx;
    }

    /** Returns null on success, otherwise an error string. */
    String install(String name, long size) {
        DataClient.Reply info = Agent.DATA.call("APK_INFO");
        if (!info.ok()) {
            return "apk_info:" + info.error();
        }
        long total = info.header.optLong("size", size);
        PackageInstaller pi = ctx.getPackageManager().getPackageInstaller();
        PackageInstaller.SessionParams params =
                new PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL);
        params.setSize(total);
        int sessionId;
        try {
            sessionId = pi.createSession(params);
        } catch (IOException e) {
            return "create_session:" + e;
        }
        Result result = new Result();
        PENDING.put(sessionId, result);
        try (PackageInstaller.Session session = pi.openSession(sessionId)) {
            try (OutputStream out = session.openWrite(name.isEmpty() ? "base.apk" : name, 0, total)) {
                long off = 0;
                while (off < total) {
                    int want = (int) Math.min(DataClient.CHUNK, total - off);
                    DataClient.Reply r = Agent.DATA.apkRead(off, want);
                    if (!r.ok() || r.payload == null || r.payload.length == 0) {
                        session.abandon();
                        return "apk_read:" + r.error();
                    }
                    out.write(r.payload);
                    off += r.payload.length;
                }
                session.fsync(out);
            }
            Intent cb = new Intent(ctx, InstallResultReceiver.class)
                    .putExtra("session", sessionId).setPackage(ctx.getPackageName());
            PendingIntent pend = PendingIntent.getBroadcast(ctx, sessionId, cb,
                    PendingIntent.FLAG_MUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
            session.commit(pend.getIntentSender());
            if (!result.done.await(180, TimeUnit.SECONDS)) {
                return "install_timeout";
            }
            if (result.status == PackageInstaller.STATUS_SUCCESS) {
                return null;
            }
            return "install_failed:" + result.status + ":" + result.message;
        } catch (IOException | RuntimeException e) {
            return "install_error:" + e;
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return "interrupted";
        } finally {
            PENDING.remove(sessionId);
        }
    }

    /** Receives PackageInstaller commit results. */
    public static final class Receiver {
        private Receiver() {}

        static void deliver(int sessionId, int status, String message) {
            Result r = PENDING.get(sessionId);
            if (r != null) {
                r.status = status;
                r.message = message;
                r.done.countDown();
            }
        }
    }

    static JSONObject unused() {
        return null;
    }
}

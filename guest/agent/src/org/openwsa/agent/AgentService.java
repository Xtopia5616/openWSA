package org.openwsa.agent;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.hardware.display.DisplayManager;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/** Foreground service that drives every polling loop of the guest agent. */
public class AgentService extends Service {
    private static final String CHANNEL = "openwsa_agent";

    private HandlerThread thread;
    private Handler handler;
    private CommandRouter router;
    private ClipboardSync clipboard;
    private AppCatalog catalog;
    private Provisioner provisioner;
    private WindowHost windowHost;
    private Thread eventThread;
    private boolean reportedApps;
    private boolean lastReportedBoot;
    private long lastStatusMs;
    private long lastProxyMs;
    private volatile boolean running;

    private final BroadcastReceiver packageReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context c, Intent i) {
            // Re-report 1 s after the last package change.
            handler.removeCallbacks(reportApps);
            handler.postDelayed(reportApps, 1000);
        }
    };

    private final Runnable reportApps = new Runnable() {
        @Override
        public void run() {
            catalog.report();
            reportedApps = true;
        }
    };

    @Override
    public void onCreate() {
        super.onCreate();
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel(CHANNEL, "OpenWSA Agent",
                NotificationManager.IMPORTANCE_MIN));
        Notification n = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
                .setContentTitle("OpenWSA")
                .setContentText("Host integration active")
                .build();
        startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);

        thread = new HandlerThread("openwsa-agent");
        thread.start();
        handler = new Handler(thread.getLooper());
        windowHost = new WindowHost(this);
        router = new CommandRouter(this, windowHost);
        clipboard = new ClipboardSync(this);
        catalog = new AppCatalog(this);
        provisioner = new Provisioner(this);

        IntentFilter pf = new IntentFilter();
        pf.addAction(Intent.ACTION_PACKAGE_ADDED);
        pf.addAction(Intent.ACTION_PACKAGE_REMOVED);
        pf.addAction(Intent.ACTION_PACKAGE_CHANGED);
        pf.addAction(Intent.ACTION_PACKAGE_REPLACED);
        pf.addDataScheme("package");
        registerReceiver(packageReceiver, pf, Context.RECEIVER_EXPORTED);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (!running) {
            running = true;
            handler.post(provisionOnce);
            handler.post(cmdLoop);
            handler.post(imeLoop);
            handler.post(clipLoop);
            handler.post(statusLoop);
            startEventLoop();
        }
        return START_STICKY;
    }

    private void startEventLoop() {
        eventThread = new Thread(() -> {
            while (running) {
                try {
                    windowHost.pollEvents();
                } catch (RuntimeException e) {
                    Log.w(Agent.TAG, "event loop", e);
                }
                if (!windowHost.needsPolling()) {
                    try {
                        Thread.sleep(500);
                    } catch (InterruptedException e) {
                        return;
                    }
                }
            }
        }, "openwsa-events");
        eventThread.setDaemon(true);
        eventThread.start();
    }

    @Override
    public void onDestroy() {
        running = false;
        if (eventThread != null) {
            eventThread.interrupt();
        }
        if (windowHost != null) {
            windowHost.closeAll();
        }
        unregisterReceiver(packageReceiver);
        thread.quitSafely();
        Agent.CONTROL.close();
        Agent.DATA.close();
        Agent.EVENTS.close();
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private final Runnable provisionOnce = new Runnable() {
        @Override
        public void run() {
            try {
                provisioner.apply();
            } catch (RuntimeException e) {
                Log.w(Agent.TAG, "provision failed", e);
            }
        }
    };

    private final Runnable cmdLoop = new Runnable() {
        @Override
        public void run() {
            try {
                router.pollOnce();
            } catch (RuntimeException e) {
                Log.w(Agent.TAG, "cmd loop", e);
            }
            if (running) {
                handler.postDelayed(this, 250);
            }
        }
    };

    private final Runnable imeLoop = new Runnable() {
        @Override
        public void run() {
            try {
                ImeService.pollOnce();
            } catch (RuntimeException e) {
                Log.w(Agent.TAG, "ime loop", e);
            }
            if (running) {
                handler.postDelayed(this, 100);
            }
        }
    };

    private final Runnable clipLoop = new Runnable() {
        @Override
        public void run() {
            try {
                clipboard.syncOnce();
                long now = System.currentTimeMillis();
                if (now - lastProxyMs >= 5000) {
                    lastProxyMs = now;
                    provisioner.syncProxy();
                    provisioner.applyRegionOnce();
                }
            } catch (RuntimeException e) {
                Log.w(Agent.TAG, "clip loop", e);
            }
            if (running) {
                handler.postDelayed(this, 500);
            }
        }
    };

    private final Runnable statusLoop = new Runnable() {
        @Override
        public void run() {
            try {
                if (Agent.CONTROL.isConnected() || Agent.CONTROL.call("PING") != null) {
                    boolean booted = bootCompleted();
                    if (!reportedApps && booted) {
                        reportApps.run();
                    }
                    long now = System.currentTimeMillis();
                    boolean due = lastStatusMs == 0 || now - lastStatusMs >= 30000;
                    // The host uses STATUS_REPORT.boot_completed as the boot signal, so report the
                    // false->true edge at once instead of waiting for the next 30 s period; the
                    // regular period also carries image_version/build_type/decoders.
                    boolean bootEdge = booted && !lastReportedBoot;
                    if (due || bootEdge) {
                        lastStatusMs = now;
                        lastReportedBoot = booted;
                        reportStatus();
                    }
                }
            } catch (RuntimeException e) {
                Log.w(Agent.TAG, "status loop", e);
            }
            if (running) {
                handler.postDelayed(this, 1000);
            }
        }
    };

    private static boolean bootCompleted() {
        return "1".equals(Props.get("sys.boot_completed"));
    }

    /**
     * Decoder components registered by this image (`c2.openwsa.*`). Cached: the codec list is
     * static for the process lifetime, and STATUS_REPORT runs every 30 s.
     */
    private static String[] openWsaDecoders;

    private static synchronized String[] decoders() {
        if (openWsaDecoders != null) {
            return openWsaDecoders;
        }
        List<String> names = new ArrayList<>();
        try {
            MediaCodecList list = new MediaCodecList(MediaCodecList.ALL_CODECS);
            for (MediaCodecInfo info : list.getCodecInfos()) {
                String name = info.getName();
                if (!info.isEncoder() && name != null && name.startsWith("c2.openwsa.")) {
                    names.add(name);
                }
            }
        } catch (RuntimeException e) {
            Log.w(Agent.TAG, "codec list unavailable", e);
        }
        Collections.sort(names);
        openWsaDecoders = names.toArray(new String[0]);
        return openWsaDecoders;
    }

    private long agentVersion() {
        try {
            return getPackageManager().getPackageInfo(getPackageName(), 0).getLongVersionCode();
        } catch (PackageManager.NameNotFoundException | RuntimeException e) {
            return 0;
        }
    }

    private void reportStatus() {
        try {
            DisplayManager dm = getSystemService(DisplayManager.class);
            JSONObject req = new JSONObject()
                    .put("op", "STATUS_REPORT")
                    .put("boot_completed", bootCompleted())
                    .put("ime_ready", Agent.imeReady)
                    .put("accessibility", Agent.accessibilityReady)
                    .put("notification", Agent.notificationReady)
                    .put("display_count", dm.getDisplays().length)
                    .put("native_bridge", Props.get("ro.dalvik.vm.native.bridge", "0"))
                    .put("agent_version", agentVersion())
                    // Image identity (ADR-0025): the frozen image sets ro.openwsa.image.version;
                    // ro.build.type tells user from userdebug; decoders is the c2.openwsa.* set.
                    .put("image_version", Props.get("ro.openwsa.image.version"))
                    .put("build_type", Props.get("ro.build.type"))
                    .put("decoders", new JSONArray(decoders()));
            Agent.CONTROL.call(req);
        } catch (org.json.JSONException ignored) {
        }
    }
}

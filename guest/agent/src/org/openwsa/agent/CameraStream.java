package org.openwsa.agent;

import android.util.Log;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.IOException;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Continuous video into the v4l2loopback node, so Camera2 apps see a live camera.
 *
 * Two sources:
 *  - "host": pulls frames over the data channel with {@code CAMERA_PULL}. The host answers
 *    {@code {"ok":true,"bytes":N,"seq":S}} plus N payload bytes, or {@code bytes:0} when there is no
 *    frame newer than {@code seq}. Hosts that predate the op answer {@code unknown_op}, which ends
 *    the stream with a log line instead of retrying forever.
 *  - "test": a scrolling colour-bar pattern generated here (YUYV only). It needs no host support,
 *    so the guest half can be verified on its own.
 */
final class CameraStream {
    static final CameraStream INSTANCE = new CameraStream();
    static final String DEVICE = "/dev/video10";
    /** Trigger property watched by init.rc to restart vendor.camera.provider-ext once frames flow. */
    static final String PROP_STREAM = "sys.openwsa.camera.stream";

    private static final int MAX_MJPG_BYTES = 4 * 1024 * 1024;
    private static final int MAX_PULL_FAILURES = 50;

    private Thread worker;
    /** One flag per run, so a worker that is slow to wind down cannot be revived by a restart. */
    private AtomicBoolean stopFlag = new AtomicBoolean(true);

    private CameraStream() {}

    synchronized boolean running() {
        return worker != null && worker.isAlive();
    }

    /** Starts (or restarts) the stream. Returns null on success, otherwise an error code. */
    synchronized String start(int width, int height, String format, int fps, String source) {
        stop();
        final int fourcc;
        if ("yuyv".equalsIgnoreCase(format)) {
            fourcc = V4l2Sink.YUYV;
        } else if ("mjpg".equalsIgnoreCase(format) || "mjpeg".equalsIgnoreCase(format)) {
            fourcc = V4l2Sink.MJPG;
        } else {
            return "bad_format:" + format;
        }
        final boolean test = "test".equalsIgnoreCase(source);
        if (!test && !"host".equalsIgnoreCase(source)) {
            return "bad_source:" + source;
        }
        if (test && fourcc != V4l2Sink.YUYV) {
            return "test_requires_yuyv";
        }
        if (width < 16 || height < 16 || width > 4096 || height > 4096 || (width & 1) != 0) {
            return "bad_size:" + width + "x" + height;
        }
        final int rate = fps <= 0 ? 30 : Math.min(fps, 60);
        final V4l2Sink sink;
        try {
            sink = V4l2Sink.open(DEVICE, width, height, fourcc, rate);
        } catch (IOException | UnsatisfiedLinkError e) {
            return "v4l2_open:" + e.getMessage();
        }
        final AtomicBoolean flag = new AtomicBoolean(false);
        stopFlag = flag;
        worker = new Thread(() -> run(sink, rate, test, flag), "openwsa-camera-stream");
        worker.setDaemon(true);
        worker.start();
        Agent.log("info", "camera stream started " + width + "x" + height + "@" + rate + " "
                + (fourcc == V4l2Sink.YUYV ? "yuyv" : "mjpg") + " source=" + (test ? "test" : "host"));
        return null;
    }

    synchronized void stop() {
        Thread t = worker;
        if (t == null) {
            if ("1".equals(Props.get(PROP_STREAM))) {
                Props.set(PROP_STREAM, "0");
            }
            return;
        }
        stopFlag.set(true);
        t.interrupt();
        try {
            t.join(2000);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        worker = null;
        Props.set(PROP_STREAM, "0");
    }

    private void run(V4l2Sink sink, int fps, boolean test, AtomicBoolean stop) {
        try {
            if (test) {
                runTestPattern(sink, fps, stop);
            } else {
                runHostPull(sink, fps, stop);
            }
        } catch (IOException e) {
            Log.w(Agent.TAG, "camera stream ended: " + e.getMessage());
        } catch (InterruptedException e) {
            // stop() asked for it
        } finally {
            sink.close();
            Props.set(PROP_STREAM, "0");
            Agent.log("info", "camera stream stopped");
        }
    }

    private void runTestPattern(V4l2Sink sink, int fps, AtomicBoolean stop) throws IOException, InterruptedException {
        final int w = sink.width;
        final int h = sink.height;
        final byte[] frame = new byte[w * h * 2];
        final long periodNs = 1_000_000_000L / fps;
        long next = System.nanoTime();
        boolean signaled = false;
        for (int n = 0; !stop.get(); n++) {
            fillBars(frame, w, h, (n * 4) % w);
            sink.writeFrame(frame, 0, frame.length);
            if (!signaled) {
                signaled = true;
                signalStreamReady();
            }
            next += periodNs;
            long wait = next - System.nanoTime();
            if (wait > 0) {
                Thread.sleep(wait / 1_000_000L, (int) (wait % 1_000_000L));
            } else if (wait < -periodNs * 4) {
                next = System.nanoTime(); // fell behind; do not burst
            }
        }
    }

    private void runHostPull(V4l2Sink sink, int fps, AtomicBoolean stop) throws IOException, InterruptedException {
        final int expectRaw = sink.rawFrameBytes();
        // 拉帧间隔按目标帧率算：以前写的是 2000/fps（30fps → 66ms），实际只能拉到约 15 帧/秒，
        // 预览明显发涩。CAMERA_PULL 的 wait_ms 只是最长等待，有帧时立刻返回，所以 1:1 拉不会空转。
        final int waitMs = Math.max(10, 1000 / fps);
        long seq = 0;
        int failures = 0;
        boolean warnedSize = false;
        boolean signaled = false;
        while (!stop.get()) {
            DataClient.Reply r;
            try {
                r = Agent.DATA.call(new JSONObject().put("op", "CAMERA_PULL").put("seq", seq)
                        .put("wait_ms", waitMs), null);
            } catch (JSONException e) {
                throw new IOException(e);
            }
            if (!r.ok()) {
                String err = r.error();
                if (err.startsWith("unknown_op")) {
                    Log.w(Agent.TAG, "host has no CAMERA_PULL; stopping camera stream");
                    return;
                }
                if (++failures >= MAX_PULL_FAILURES) {
                    Log.w(Agent.TAG, "camera pull failing (" + err + "); stopping");
                    return;
                }
                Thread.sleep(200);
                continue;
            }
            failures = 0;
            byte[] p = r.payload;
            if (p == null || p.length == 0) {
                Thread.sleep(5);
                continue;
            }
            seq = r.header.optLong("seq", seq + 1);
            boolean sizeOk = expectRaw > 0 ? p.length == expectRaw : p.length <= MAX_MJPG_BYTES;
            if (!sizeOk) {
                if (!warnedSize) {
                    Log.w(Agent.TAG, "dropping frame of " + p.length + " bytes, expected "
                            + (expectRaw > 0 ? String.valueOf(expectRaw) : "<= " + MAX_MJPG_BYTES));
                    warnedSize = true;
                }
                continue;
            }
            sink.writeFrame(p, 0, p.length);
            if (!signaled) {
                signaled = true;
                signalStreamReady();
            }
        }
    }

    private static void signalStreamReady() {
        if (!Props.set(PROP_STREAM, "1")) {
            Log.w(Agent.TAG, "failed to set " + PROP_STREAM + "=1");
        }
    }

    // BT.601 limited-range Y, U, V for white, yellow, cyan, green, magenta, red, blue, black.
    private static final int[][] BARS = {
            {235, 128, 128}, {210, 16, 146}, {170, 166, 16}, {145, 54, 34},
            {106, 202, 222}, {81, 90, 240}, {41, 240, 110}, {16, 128, 128},
    };

    /** Eight vertical bars scrolled left by {@code shift} pixels, in YUYV (Y0 U Y1 V). */
    static void fillBars(byte[] frame, int w, int h, int shift) {
        final int stride = w * 2;
        for (int p = 0; p < w / 2; p++) {
            int[] c = BARS[(((p * 2 + shift) % w) * 8 / w) % 8];
            int o = p * 4;
            frame[o] = (byte) c[0];
            frame[o + 1] = (byte) c[1];
            frame[o + 2] = (byte) c[0];
            frame[o + 3] = (byte) c[2];
        }
        for (int y = 1; y < h; y++) {
            System.arraycopy(frame, 0, frame, y * stride, stride);
        }
    }
}

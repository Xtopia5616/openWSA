package org.openwsa.agent;

import android.content.Context;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.hardware.display.VirtualDisplayConfig;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.util.Log;

import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * One application window: a trusted virtual display rendered into an {@link ImageReader}, a
 * dirty-rectangle frame queue, and a pump thread that pushes frames to the host.
 *
 * <p>The display is private (no {@code VIRTUAL_DISPLAY_FLAG_PUBLIC}) and owns its content, so it
 * neither mirrors {@code Display 0} nor requires MediaProjection. {@code VIRTUAL_DISPLAY_FLAG_TRUSTED}
 * (0x400) lets the agent launch activities on it with {@code ADD_TRUSTED_DISPLAY}; the flag is a
 * platform value not present in the public SDK, hence the literal.
 */
final class WindowSession {
    private static final String TAG = Agent.TAG;

    /** DisplayManager.VIRTUAL_DISPLAY_FLAG_TRUSTED (@SystemApi, 1 << 10). */
    private static final int FLAG_TRUSTED = 1 << 10;
    /** DisplayManager.VIRTUAL_DISPLAY_FLAG_SUPPORTS_TOUCH (1 << 6). */
    private static final int FLAG_SUPPORTS_TOUCH = 1 << 6;
    /** DisplayManager.VIRTUAL_DISPLAY_FLAG_OWN_CONTENT_ONLY (1 << 3). */
    private static final int FLAG_OWN_CONTENT_ONLY = 1 << 3;
    /** DisplayManager.VIRTUAL_DISPLAY_FLAG_OWN_FOCUS (1 << 14); requires TRUSTED. */
    private static final int FLAG_OWN_FOCUS = 1 << 14;
    /** DisplayManager.VIRTUAL_DISPLAY_FLAG_STEAL_TOP_FOCUS_DISABLED (1 << 16). */
    private static final int FLAG_STEAL_TOP_FOCUS_DISABLED = 1 << 16;

    private static final int MAX_IMAGES = 3;
    /** 脏区超过整屏这个比例时直接发整帧。 */
    private static final int FULL_FRAME_PERCENT = 60;
    /** 虚拟显示尺寸上限；宿主窗口更大时由宿主把帧缩放到客户区。 */
    private static final int MAX_WIDTH = 1920;
    private static final int MAX_HEIGHT = 1200;

    private final Context ctx;
    private final DisplayManager displayManager;
    private final long windowId;
    private final String packageName;
    private final Object lock = new Object();

    private int width;
    private int height;
    private int dpi;
    private int displayId;
    private VirtualDisplay display;
    private ImageReader reader;
    private HandlerThread captureThread;
    private Handler captureHandler;
    private Thread pumpThread;
    private volatile boolean running;
    private int[] previous;
    private long seq;
    private Frame pending;
    /** 上一帧被宿主拒绝时置位；下一帧必须发整帧，否则宿主会缺一块像素。 */
    private final AtomicBoolean forceFull = new AtomicBoolean(true);

    WindowSession(Context ctx, DisplayManager displayManager, long windowId, String packageName,
            int width, int height, int dpi) {
        this.ctx = ctx;
        this.displayManager = displayManager;
        this.windowId = windowId;
        this.packageName = packageName;
        this.width = Math.max(1, Math.min(MAX_WIDTH, width));
        this.height = Math.max(1, Math.min(MAX_HEIGHT, height));
        this.dpi = dpi > 0 ? dpi : 240;
    }

    long windowId() {
        return windowId;
    }

    int displayId() {
        return displayId;
    }

    /**
     * Creates the virtual display. Throws {@link SecurityException} when the trusted-display
     * permission is missing; the caller turns that into {@code trusted_display_denied}.
     */
    int open() {
        running = true;
        captureThread = new HandlerThread("openwsa-window-" + windowId);
        captureThread.start();
        captureHandler = new Handler(captureThread.getLooper());
        reader = newReader(width, height);
        try {
            VirtualDisplayConfig config = new VirtualDisplayConfig.Builder(
                    "OpenWSA-" + windowId, width, height, dpi)
                    .setFlags(FLAG_TRUSTED | FLAG_SUPPORTS_TOUCH | FLAG_OWN_CONTENT_ONLY
                            | FLAG_OWN_FOCUS | FLAG_STEAL_TOP_FOCUS_DISABLED)
                    .setSurface(reader.getSurface())
                    .build();
            display = displayManager.createVirtualDisplay(config);
            if (display == null) {
                throw new IllegalStateException("virtual_display_null");
            }
            displayId = display.getDisplay().getDisplayId();
            enableLocalIme(displayId);
        } catch (RuntimeException e) {
            cleanupDisplay();
            throw e;
        }
        startPump();
        Agent.log("info", "window " + windowId + " " + packageName + " display=" + displayId
                + " " + width + "x" + height + "@" + dpi);
        return displayId;
    }

    /**
     * Enables the guest IME on this virtual display (DISPLAY_IME_POLICY_LOCAL = 0) so
     * InputMethodManagerService attaches ImeService to EditTexts on the virtual display instead
     * of falling back to Display 0. Requires INTERNAL_SYSTEM_WINDOW (already granted).
     */
    private static void enableLocalIme(int displayId) {
        try {
            Object binder = Class.forName("android.os.ServiceManager")
                    .getMethod("getService", String.class).invoke(null, "window");
            if (binder == null) {
                return;
            }
            Object windowManager = Class.forName("android.view.IWindowManager$Stub")
                    .getMethod("asInterface", IBinder.class).invoke(null, binder);
            Method setPolicy = Class.forName("android.view.IWindowManager")
                    .getMethod("setDisplayImePolicy", int.class, int.class);
            setPolicy.invoke(windowManager, displayId, 0);
        } catch (ReflectiveOperationException | RuntimeException e) {
            Log.w(TAG, "setDisplayImePolicy(" + displayId + ", LOCAL) skipped: " + e);
        }
    }

    void resize(int newWidth, int newHeight, int newDpi) {
        if (!running || newWidth <= 0 || newHeight <= 0) {
            return;
        }
        int clampedWidth = Math.min(MAX_WIDTH, newWidth);
        int clampedHeight = Math.min(MAX_HEIGHT, newHeight);
        captureHandler.post(() -> {
            if (!running) {
                return;
            }
            try {
                display.resize(clampedWidth, clampedHeight, newDpi > 0 ? newDpi : dpi);
                ImageReader old = reader;
                reader = newReader(clampedWidth, clampedHeight);
                display.setSurface(reader.getSurface());
                if (old != null) {
                    old.close();
                }
                width = clampedWidth;
                height = clampedHeight;
                if (newDpi > 0) {
                    dpi = newDpi;
                }
                previous = null;
                Agent.log("info",
                        "window " + windowId + " resize " + clampedWidth + "x" + clampedHeight);
            } catch (RuntimeException e) {
                Log.w(TAG, "resize window " + windowId + " failed", e);
            }
        });
    }

    void close() {
        if (!running) {
            return;
        }
        running = false;
        synchronized (lock) {
            pending = null;
            lock.notifyAll();
        }
        if (pumpThread != null) {
            pumpThread.interrupt();
        }
        if (captureHandler != null) {
            captureHandler.post(this::cleanupDisplay);
        }
        if (captureThread != null) {
            captureThread.quitSafely();
        }
    }

    private void cleanupDisplay() {
        if (reader != null) {
            try {
                reader.close();
            } catch (RuntimeException ignored) {
            }
            reader = null;
        }
        if (display != null) {
            try {
                display.release();
            } catch (RuntimeException ignored) {
            }
            display = null;
        }
    }

    private ImageReader newReader(int w, int h) {
        ImageReader created = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, MAX_IMAGES);
        created.setOnImageAvailableListener(this::onImageAvailable, captureHandler);
        return created;
    }

    private void onImageAvailable(ImageReader source) {
        Image image = null;
        try {
            image = source.acquireLatestImage();
            if (image != null && running) {
                capture(image);
            }
        } catch (IllegalStateException | IllegalArgumentException e) {
            Log.w(TAG, "image " + windowId + " unavailable", e);
        } finally {
            if (image != null) {
                image.close();
            }
        }
    }

    private void capture(Image image) {
        int w = image.getWidth();
        int h = image.getHeight();
        if (w <= 0 || h <= 0) {
            return;
        }
        Image.Plane plane = image.getPlanes()[0];
        if (plane.getPixelStride() != 4) {
            return;
        }
        int rowStride = plane.getRowStride();
        int rowBytes = w * 4;
        if (rowStride < rowBytes) {
            return;
        }
        ByteBuffer buffer = plane.getBuffer();
        byte[] current = new byte[rowBytes * h];
        for (int y = 0; y < h; y++) {
            buffer.position(y * rowStride);
            buffer.get(current, y * rowBytes, rowBytes);
        }

        int[] currentInts = new int[w * h];
        ByteBuffer.wrap(current).order(ByteOrder.LITTLE_ENDIAN).asIntBuffer().get(currentInts);
        int x0 = w;
        int y0 = h;
        int x1 = -1;
        int y1 = -1;
        int[] last = previous;
        boolean fullFrame = forceFull.getAndSet(false);
        synchronized (lock) {
            if (pending != null) {
                // 上一帧还没发出去就被新帧顶掉：新帧必须发整帧，否则被顶掉那一帧的
                // 脏区永远不会到宿主。
                fullFrame = true;
            }
        }
        if (fullFrame || last == null || last.length != currentInts.length) {
            x0 = 0;
            y0 = 0;
            x1 = w - 1;
            y1 = h - 1;
        } else {
            for (int y = 0; y < h; y++) {
                int row = y * w;
                for (int x = 0; x < w; x++) {
                    if (currentInts[row + x] != last[row + x]) {
                        if (x < x0) {
                            x0 = x;
                        }
                        if (x > x1) {
                            x1 = x;
                        }
                        if (y < y0) {
                            y0 = y;
                        }
                        if (y > y1) {
                            y1 = y;
                        }
                    }
                }
            }
        }
        previous = currentInts;
        if (x1 < x0 || y1 < y0) {
            return; // 全静态画面：没有新帧，不占带宽。
        }
        int rectW = x1 - x0 + 1;
        int rectH = y1 - y0 + 1;
        if ((long) rectW * rectH * 100 >= (long) w * h * FULL_FRAME_PERCENT) {
            x0 = 0;
            y0 = 0;
            rectW = w;
            rectH = h;
        }
        byte[] payload = new byte[rectW * rectH * 4];
        int rectRowBytes = rectW * 4;
        for (int row = 0; row < rectH; row++) {
            System.arraycopy(current, ((y0 + row) * w + x0) * 4, payload, row * rectRowBytes,
                    rectRowBytes);
        }
        Frame frame = new Frame(++seq, w, h, x0, y0, rectW, rectH, payload);
        synchronized (lock) {
            pending = frame;
            lock.notifyAll();
        }
    }

    private void startPump() {
        pumpThread = new Thread(() -> {
            while (running) {
                Frame frame;
                synchronized (lock) {
                    while (running && pending == null) {
                        try {
                            lock.wait(500);
                        } catch (InterruptedException e) {
                            return;
                        }
                    }
                    frame = pending;
                    pending = null;
                }
                if (frame == null) {
                    continue;
                }
                DataClient.Reply reply = Agent.DATA.framePoll(windowId, frame.seq, frame.width,
                        frame.height, frame.rectW * 4, frame.x, frame.y, frame.rectW, frame.rectH,
                        frame.payload);
                boolean accepted = reply != null && reply.ok()
                        && reply.header.optBoolean("accepted", false);
                if (!accepted) {
                    // 宿主未接收（窗口未挂载/背压）：丢掉这一帧，不重发；下一帧改发整帧，
                    // 否则宿主帧缓冲会永久缺掉这一块。
                    forceFull.set(true);
                    try {
                        Thread.sleep(50);
                    } catch (InterruptedException e) {
                        return;
                    }
                }
            }
        }, "openwsa-window-pump-" + windowId);
        pumpThread.setDaemon(true);
        pumpThread.start();
    }

    private static final class Frame {
        final long seq;
        final int width;
        final int height;
        final int x;
        final int y;
        final int rectW;
        final int rectH;
        final byte[] payload;

        Frame(long seq, int width, int height, int x, int y, int rectW, int rectH, byte[] payload) {
            this.seq = seq;
            this.width = width;
            this.height = height;
            this.x = x;
            this.y = y;
            this.rectW = rectW;
            this.rectH = rectH;
            this.payload = payload;
        }
    }
}

package org.openwsa.videotest;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.pm.PackageManager;
import android.media.Image;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaExtractor;
import android.media.MediaFormat;
import android.os.Bundle;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.zip.CRC32;

/**
 * 客机视频解码验收工具（b12：四种编码 + 强制失败回退）。
 *
 * <p>对 AVC / HEVC / VP9 / AV1 各跑一遍，候选组件固定为
 * {@code c2.openwsa.<codec>.decoder} 与系统软解（按 {@link MediaCodecList} 的实际名字找）。
 * 先试 OpenWSA 组件；组件 configure 失败、或跑完一帧未出，就落到系统软解，并在结果行记
 * {@code fallback=true}。宿主用 {@code OPENWSA_VIDEO_FORCE_FAIL=1} 让 VIDEO_CONFIGURE 失败时
 * App 不需要知道自己被强制失败，行为与真实回退一致。
 *
 * <p>AVC 沿用现有 {@code hd60.h264}（1080p60 Annex-B），解码路径、CSD、PTS 与 b11 完全一致，
 * 首帧 CRC 仍可与 b11 基线 {@code 19cf45c8} 对比；HEVC/VP9/AV1 用 ffmpeg 生成的 30 帧
 * 1280×720 MP4（MediaExtractor 读 track 与 MediaFormat，CSD 随格式带出），再喂 MediaCodec。
 *
 * <p>每个编码在 {@code videotest.txt} 里写一行（logcat tag {@code OpenWsaVideoTest} 同步）：
 * <pre>
 * codec=c2.openwsa.hevc.decoder frames=30 first_frame_ms=214 first_y_crc=07531065 \
 *     fallback=false video=hevc size=1280x720 monotonic=true ok=true
 * </pre>
 * 末尾再写一行 {@code RESULT ok} 或 {@code RESULT fail}（四个编码都至少解出一帧才算 ok）。
 * 以 {@code #} 开头的行是诊断信息，验收脚本可以忽略。
 *
 * <p>每条编码结果同时发一条通知（channel 自建、IMPORTANCE_LOW、非 ongoing），title 固定
 * {@code OpenWSAVideoTest}，text 与结果行逐字相同。{@code user} 镜像没有串口 shell、
 * 也不能 adb/logcat 回读，验收从宿主的 notifications.log 读取；因此写文件失败不影响通知。
 */
public final class VideoTestActivity extends Activity {
    private static final String TAG = "OpenWsaVideoTest";
    private static final String NOTIFY_TITLE = "OpenWSAVideoTest";
    private static final String CHANNEL_ID = "openwsa_videotest";
    private static final int REQUEST_NOTIFICATIONS = 1;
    private static final int NOTIFY_BASE_ID = 100;
    private static final long PTS_STEP_US = 33_333L;
    /** 单个候选解码器一次尝试的上限；超过就当作失败换下一个候选。 */
    private static final long DECODE_TIMEOUT_MS = 45_000L;
    /** EOS 已经送进去却一直没有新帧时，提前结束这次尝试。 */
    private static final long IDLE_AFTER_EOS_MS = 6_000L;

    private static final Encoding[] ENCODINGS = new Encoding[]{
            // AVC 保持 b11 的 raw Annex-B 样本与解码路径，供首帧 CRC 与基线直接对比。
            new Encoding("avc", "video/avc", "c2.openwsa.avc.decoder",
                    "c2.android.avc.decoder", "hd60.h264", false, 60),
            new Encoding("hevc", "video/hevc", "c2.openwsa.hevc.decoder",
                    "c2.android.hevc.decoder", "hd30.hevc.mp4", true, 30),
            new Encoding("vp9", "video/x-vnd.on2.vp9", "c2.openwsa.vp9.decoder",
                    "c2.android.vp9.decoder", "hd30.vp9.mp4", true, 30),
            new Encoding("av1", "video/av01", "c2.openwsa.av1.decoder",
                    "c2.android.av1.decoder", "hd30.av1.mp4", true, 30),
    };

    private final StringBuilder mReport = new StringBuilder();

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        createNotificationChannel();
        requestNotificationPermission();
        final Thread worker = new Thread(this::run, "videotest");
        worker.start();
    }

    private void createNotificationChannel() {
        try {
            final NotificationManager manager = getSystemService(NotificationManager.class);
            final NotificationChannel channel = new NotificationChannel(CHANNEL_ID,
                    "OpenWSA video test", NotificationManager.IMPORTANCE_LOW);
            channel.setDescription("Video decode acceptance results");
            manager.createNotificationChannel(channel);
        } catch (Throwable error) {
            Log.w(TAG, "cannot create notification channel", error);
        }
    }

    /**
     * Android 13+ 发通知需要 POST_NOTIFICATIONS 运行时权限。申请与解码并行：即使权限弹窗
     * 还没被处理，解码也会继续，结果仍写文件与 logcat；通知在系统允许时补发。
     */
    private void requestNotificationPermission() {
        try {
            if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                    != PackageManager.PERMISSION_GRANTED) {
                requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS},
                        REQUEST_NOTIFICATIONS);
            }
        } catch (Throwable error) {
            Log.w(TAG, "cannot request notification permission", error);
        }
    }

    /** 每个编码一条通知，text 与写进 videotest.txt 的结果行逐字一致。 */
    private void postResultNotifications(List<String> resultLines) {
        try {
            waitForNotificationPermission(5_000);
            final NotificationManager manager = getSystemService(NotificationManager.class);
            int id = NOTIFY_BASE_ID;
            for (String text : resultLines) {
                try {
                    final Notification notification = new Notification.Builder(this, CHANNEL_ID)
                            .setSmallIcon(android.R.drawable.stat_notify_sync)
                            .setContentTitle(NOTIFY_TITLE)
                            .setContentText(text)
                            .build();
                    manager.notify(id++, notification);
                    Log.i(TAG, "notification sent: " + NOTIFY_TITLE + " | " + text);
                } catch (Throwable error) {
                    Log.w(TAG, "cannot post notification: " + text, error);
                }
            }
        } catch (Throwable error) {
            Log.w(TAG, "cannot post result notifications", error);
        }
    }

    private void waitForNotificationPermission(long timeoutMs) {
        final long deadline = System.currentTimeMillis() + timeoutMs;
        while (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                != PackageManager.PERMISSION_GRANTED
                && System.currentTimeMillis() < deadline) {
            try {
                Thread.sleep(100);
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
                return;
            }
        }
    }

    private synchronized void line(String text) {
        Log.i(TAG, text);
        mReport.append(text).append('\n');
    }

    private void run() {
        final List<String> resultLines = new ArrayList<>();
        boolean allOk = true;
        try {
            for (Encoding encoding : ENCODINGS) {
                final Result result;
                try {
                    result = testEncoding(encoding);
                } catch (Throwable error) {
                    line("# " + encoding.id + " fatal: " + Log.getStackTraceString(error));
                    final String failed = resultLine(encoding, new Result());
                    line(failed);
                    resultLines.add(failed);
                    allOk = false;
                    continue;
                }
                final String resultLine = resultLine(encoding, result);
                line(resultLine);
                resultLines.add(resultLine);
                if (result.frames <= 0) {
                    allOk = false;
                }
            }
        } catch (Throwable error) {
            line("fatal: " + Log.getStackTraceString(error));
            allOk = false;
        }
        line(allOk ? "RESULT ok" : "RESULT fail");
        // 写文件与发通知互相独立：user 镜像里文件写不进去时要靠通知带回结果。
        writeReport();
        postResultNotifications(resultLines);
        runOnUiThread(this::finish);
    }

    /** 跑一个编码：OpenWSA 组件优先，失败或零帧再落到系统软解。 */
    private Result testEncoding(Encoding encoding) throws Exception {
        final List<String> candidates = candidates(encoding);
        line("# " + encoding.id + " asset=" + encoding.asset + " mime=" + encoding.mime
                + " expected_frames=" + encoding.expectedFrames
                + " candidates=" + candidates);

        final Prepared prepared = encoding.container
                ? loadContainer(encoding)
                : loadRawAvc(encoding);
        line("# " + encoding.id + " samples=" + prepared.samples.size()
                + " format=" + prepared.format);

        final Result result = new Result();
        boolean anyAttempt = false;
        for (String name : candidates) {
            anyAttempt = true;
            try {
                final Result attempt = decode(name, prepared.format, prepared.samples);
                line("# " + encoding.id + " attempt codec=" + name
                        + " frames=" + attempt.frames
                        + " size=" + attempt.width + "x" + attempt.height
                        + " first_frame_ms=" + attempt.firstFrameMs
                        + " first_y_crc=" + attempt.crc);
                if (attempt.frames > 0) {
                    result.selected = name;
                    result.frames = attempt.frames;
                    result.width = attempt.width;
                    result.height = attempt.height;
                    result.monotonic = attempt.monotonic;
                    result.firstFrameMs = attempt.firstFrameMs;
                    result.crc = attempt.crc;
                    result.fallback = !name.equals(encoding.openWsaComponent);
                    return result;
                }
                // 解码器活着但一帧没出（例如宿主桥接断流）：当作失败，继续下一个候选。
                line("# " + encoding.id + " codec=" + name + " produced no frame");
            } catch (Throwable error) {
                line("# " + encoding.id + " codec=" + name + " failed: " + error);
            }
        }
        // 没有可用候选或全部失败。
        result.selected = anyAttempt ? "none" : "none";
        result.fallback = true;
        return result;
    }

    /** 某编码的候选解码器：OpenWSA 组件最先，然后是按 MediaCodecList 找到的系统软解。 */
    private List<String> candidates(Encoding encoding) {
        final List<String> listed = decodersFor(encoding.mime);
        line("# " + encoding.id + " decoders=" + listed);
        final List<String> ordered = new ArrayList<>();
        addUnique(ordered, encoding.openWsaComponent);
        // 首选 c2.android.<codec>.decoder；系统名字不同（如 av1 的 dav1d 实现）时按清单找。
        String soft = null;
        if (listed.contains(encoding.preferredSoft)) {
            soft = encoding.preferredSoft;
        } else {
            for (String name : listed) {
                if (name.startsWith("c2.android.") || name.startsWith("OMX.")) {
                    soft = name;
                    break;
                }
            }
        }
        if (soft != null) {
            addUnique(ordered, soft);
        }
        for (String name : listed) {
            addUnique(ordered, name);
        }
        return ordered;
    }

    private static void addUnique(List<String> list, String name) {
        if (!list.contains(name)) {
            list.add(name);
        }
    }

    /** 本机所有支持该 MIME 的解码器（按 MediaCodecList 顺序）。 */
    private static List<String> decodersFor(String mime) {
        final List<String> found = new ArrayList<>();
        final MediaCodecList list = new MediaCodecList(MediaCodecList.REGULAR_CODECS);
        for (MediaCodecInfo info : list.getCodecInfos()) {
            if (info.isEncoder()) {
                continue;
            }
            for (String type : info.getSupportedTypes()) {
                if (mime.equalsIgnoreCase(type)) {
                    found.add(info.getName());
                    break;
                }
            }
        }
        return found;
    }

    private Prepared loadRawAvc(Encoding encoding) throws IOException {
        final byte[] stream = readAsset(encoding.asset);
        final List<AccessUnit> units = splitAccessUnits(stream);
        final byte[] sps = findNal(stream, 7);
        final byte[] pps = findNal(stream, 8);
        line("# avc asset_bytes=" + stream.length + " access_units=" + units.size()
                + " sps=" + (sps == null ? 0 : sps.length)
                + " pps=" + (pps == null ? 0 : pps.length));
        if (sps == null || pps == null) {
            throw new IOException("no SPS/PPS in " + encoding.asset);
        }
        final MediaFormat format = MediaFormat.createVideoFormat(encoding.mime, 1920, 1080);
        format.setByteBuffer("csd-0", ByteBuffer.wrap(sps));
        format.setByteBuffer("csd-1", ByteBuffer.wrap(pps));
        final List<Sample> samples = new ArrayList<>();
        for (AccessUnit unit : units) {
            samples.add(new Sample(unit.data, unit.ptsUs, 0));
        }
        return new Prepared(format, samples);
    }

    /** 把 assets 里的 MP4 拷到缓存目录，用 MediaExtractor 读出 track format 与全部样本。 */
    private Prepared loadContainer(Encoding encoding) throws IOException {
        final File cached = new File(getCacheDir(), encoding.asset.replace('/', '_'));
        copyAsset(encoding.asset, cached);

        final MediaExtractor extractor = new MediaExtractor();
        try {
            extractor.setDataSource(cached.getAbsolutePath());
            int trackIndex = -1;
            MediaFormat format = null;
            for (int i = 0; i < extractor.getTrackCount(); i++) {
                final MediaFormat candidate = extractor.getTrackFormat(i);
                final String mime = candidate.getString(MediaFormat.KEY_MIME);
                if (mime != null && encoding.mime.equalsIgnoreCase(mime)) {
                    trackIndex = i;
                    format = candidate;
                    break;
                }
            }
            if (trackIndex < 0 || format == null) {
                throw new IOException("no " + encoding.mime + " track in " + encoding.asset);
            }
            extractor.selectTrack(trackIndex);

            final int maxInput = format.containsKey(MediaFormat.KEY_MAX_INPUT_SIZE)
                    ? format.getInteger(MediaFormat.KEY_MAX_INPUT_SIZE)
                    : 2 * 1024 * 1024;
            // MediaExtractor.readSampleData 要求 direct ByteBuffer（它走 JNI 直接地址）。
            final ByteBuffer buffer =
                    ByteBuffer.allocateDirect(Math.max(maxInput, 1024 * 1024));
            final List<Sample> samples = new ArrayList<>();
            while (true) {
                buffer.clear();
                final int size = extractor.readSampleData(buffer, 0);
                if (size < 0) {
                    break;
                }
                final byte[] data = new byte[size];
                buffer.position(0);
                buffer.get(data);
                samples.add(new Sample(data, extractor.getSampleTime(),
                        extractor.getSampleFlags()));
                if (!extractor.advance()) {
                    break;
                }
            }
            if (samples.isEmpty()) {
                throw new IOException("extractor read no samples from " + encoding.asset);
            }
            return new Prepared(format, samples);
        } finally {
            extractor.release();
        }
    }

    private void copyAsset(String asset, File target) throws IOException {
        try (InputStream in = getAssets().open(asset);
             FileOutputStream out = new FileOutputStream(target)) {
            final byte[] buffer = new byte[64 * 1024];
            int read;
            while ((read = in.read(buffer)) > 0) {
                out.write(buffer, 0, read);
            }
        }
    }

    /** 用一个指定名字的 MediaCodec 解 prepared 里的全部样本，返回帧数与首帧信息。 */
    private Result decode(String name, MediaFormat format, List<Sample> samples)
            throws Exception {
        final MediaCodec codec = MediaCodec.createByCodecName(name);
        final Result result = new Result();
        try {
            final long startedNs = System.nanoTime();
            codec.configure(format, null, null, 0);
            codec.start();

            final MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            int fed = 0;
            int frames = 0;
            long lastPts = -1;
            boolean eosQueued = false;
            long lastProgressMs = System.currentTimeMillis();
            final long deadlineMs = System.currentTimeMillis() + DECODE_TIMEOUT_MS;
            while (System.currentTimeMillis() < deadlineMs) {
                if (!eosQueued) {
                    final int inputIndex = codec.dequeueInputBuffer(2_000);
                    if (inputIndex >= 0) {
                        final ByteBuffer input = codec.getInputBuffer(inputIndex);
                        if (input != null) {
                            input.clear();
                            if (fed < samples.size()) {
                                final Sample sample = samples.get(fed);
                                if (sample.data.length > input.capacity()) {
                                    throw new IllegalStateException("sample " + fed
                                            + " (" + sample.data.length
                                            + " B) exceeds input buffer capacity "
                                            + input.capacity());
                                }
                                input.put(sample.data);
                                codec.queueInputBuffer(inputIndex, 0, sample.data.length,
                                        sample.ptsUs, sample.flags);
                                fed++;
                            } else {
                                codec.queueInputBuffer(inputIndex, 0, 0,
                                        samples.get(samples.size() - 1).ptsUs + PTS_STEP_US,
                                        MediaCodec.BUFFER_FLAG_END_OF_STREAM);
                                eosQueued = true;
                                lastProgressMs = System.currentTimeMillis();
                            }
                        }
                    }
                }
                // 还有样本要送的时候不要在输出上阻塞：先让输入持续流动（b11 的 frames=0
                // 就是被逐帧阻塞喂不进去造成的），样本送完后再等 EOS 的输出。
                final int outputIndex = codec.dequeueOutputBuffer(info,
                        fed < samples.size() ? 20 : 2_000);
                if (outputIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    final MediaFormat output = codec.getOutputFormat();
                    result.width = output.getInteger("width", result.width);
                    result.height = output.getInteger("height", result.height);
                    continue;
                }
                if (outputIndex < 0) {
                    if (eosQueued
                            && System.currentTimeMillis() - lastProgressMs > IDLE_AFTER_EOS_MS) {
                        // 解码器不再吐帧：结束这次尝试，交给调用方决定是否回退。
                        break;
                    }
                    continue;
                }
                if (info.size > 0) {
                    frames++;
                    lastProgressMs = System.currentTimeMillis();
                    if (frames == 1) {
                        result.firstFrameMs = (System.nanoTime() - startedNs) / 1_000_000L;
                        try {
                            final Image image = codec.getOutputImage(outputIndex);
                            if (image != null) {
                                result.width = image.getWidth();
                                result.height = image.getHeight();
                                result.crc = crcOfNv12(image);
                            }
                        } catch (Throwable error) {
                            // 某个解码器不暴露 Image 时仍算它解出了帧，只是没有 CRC 可报。
                            line("# first frame image unavailable: " + error);
                        }
                    }
                    if (lastPts >= 0 && info.presentationTimeUs < lastPts) {
                        result.monotonic = false;
                    }
                    lastPts = info.presentationTimeUs;
                }
                final boolean endOfStream =
                        (info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0;
                codec.releaseOutputBuffer(outputIndex, false);
                if (endOfStream) {
                    break;
                }
            }
            result.frames = frames;
            if (result.width <= 0 || result.height <= 0) {
                result.width = format.getInteger("width", result.width);
                result.height = format.getInteger("height", result.height);
            }
            return result;
        } finally {
            try {
                codec.stop();
            } catch (Throwable ignored) {
                // configure/start 失败时 stop 会抛 IllegalStateException，忽略即可。
            }
            codec.release();
        }
    }

    /**
     * 结果行：先按验收约定的顺序给 codec/frames/first_frame_ms/first_y_crc/fallback，
     * 再补 video（编码名）/size/monotonic/ok，解析端按空格切 key=value 即可。
     */
    private String resultLine(Encoding encoding, Result result) {
        return "codec=" + result.selected
                + " frames=" + result.frames
                + " first_frame_ms=" + result.firstFrameMs
                + " first_y_crc=" + result.crc
                + " fallback=" + result.fallback
                + " video=" + encoding.id
                + " size=" + result.width + "x" + result.height
                + " monotonic=" + result.monotonic
                + " ok=" + (result.frames > 0);
    }

    private void writeReport() {
        final File dir = getExternalFilesDir(null);
        if (dir == null) {
            return;
        }
        final File target = new File(dir, "videotest.txt");
        try (FileOutputStream out = new FileOutputStream(target)) {
            out.write(mReport.toString().getBytes("UTF-8"));
            Log.i(TAG, "report: " + target.getAbsolutePath());
        } catch (Throwable error) {
            Log.w(TAG, "cannot write " + target, error);
        }
    }

    /**
     * 把输出画面重排成规范的 NV12（亮度在前、UV 交织），与宿主
     * `ffmpeg -f rawvideo -pix_fmt nv12` 的字节序一致，便于跨端比 CRC。
     * YV12 块与带行宽填充的块都按 width/height 取可见区域（去掉 stride 填充）。
     *
     * <p>与 b11 的实现保持一致：CRC 覆盖整帧 NV12（Y 平面 + UV 交织），因此 AVC 的首帧值
     * 仍是 {@code 19cf45c8}，可直接与 b11 基线比较。
     */
    private static String crcOfNv12(Image image) {
        final int width = image.getWidth();
        final int height = image.getHeight();
        final CRC32 crc = new CRC32();
        final Image.Plane[] planes = image.getPlanes();
        final byte[] row = new byte[width];
        final Image.Plane yPlane = planes[0];
        for (int y = 0; y < height; y++) {
            readRow(yPlane, y, width, row);
            crc.update(row, 0, width);
        }
        final int chromaHeight = (height + 1) / 2;
        final int chromaWidth = (width + 1) / 2;
        final Image.Plane uPlane = planes[1];
        final Image.Plane vPlane = planes[2];
        final byte[] uRow = new byte[chromaWidth];
        final byte[] vRow = new byte[chromaWidth];
        final byte[] uv = new byte[chromaWidth * 2];
        for (int y = 0; y < chromaHeight; y++) {
            readRow(uPlane, y, chromaWidth, uRow);
            readRow(vPlane, y, chromaWidth, vRow);
            for (int x = 0; x < chromaWidth; x++) {
                uv[2 * x] = uRow[x];
                uv[2 * x + 1] = vRow[x];
            }
            crc.update(uv, 0, uv.length);
        }
        return String.format("%08x", crc.getValue());
    }

    private static void readRow(Image.Plane plane, int row, int width, byte[] out) {
        final ByteBuffer buffer = plane.getBuffer();
        final int rowStride = plane.getRowStride();
        final int pixelStride = plane.getPixelStride();
        buffer.position(row * rowStride);
        if (pixelStride == 1) {
            buffer.get(out, 0, width);
            return;
        }
        for (int x = 0; x < width; x++) {
            out[x] = buffer.get(x * pixelStride);
        }
    }

    private byte[] readAsset(String name) throws IOException {
        try (InputStream in = getAssets().open(name);
             ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            final byte[] buffer = new byte[64 * 1024];
            int read;
            while ((read = in.read(buffer)) > 0) {
                out.write(buffer, 0, read);
            }
            return out.toByteArray();
        }
    }

    /** 一个编码的片源与候选组件。 */
    private static final class Encoding {
        final String id;
        final String mime;
        final String openWsaComponent;
        final String preferredSoft;
        final String asset;
        final boolean container;
        final int expectedFrames;

        Encoding(String id, String mime, String openWsaComponent, String preferredSoft,
                 String asset, boolean container, int expectedFrames) {
            this.id = id;
            this.mime = mime;
            this.openWsaComponent = openWsaComponent;
            this.preferredSoft = preferredSoft;
            this.asset = asset;
            this.container = container;
            this.expectedFrames = expectedFrames;
        }
    }

    /** 送给 MediaCodec 的一个样本（容器：extractor 原样样本；AVC：Annex-B 访问单元）。 */
    private static final class Sample {
        final byte[] data;
        final long ptsUs;
        final int flags;

        Sample(byte[] data, long ptsUs, int flags) {
            this.data = data;
            this.ptsUs = ptsUs;
            this.flags = flags;
        }
    }

    private static final class Prepared {
        final MediaFormat format;
        final List<Sample> samples;

        Prepared(MediaFormat format, List<Sample> samples) {
            this.format = format;
            this.samples = samples;
        }
    }

    private static final class Result {
        String selected = "none";
        int frames;
        int width;
        int height;
        boolean monotonic = true;
        long firstFrameMs = -1;
        String crc = "none";
        boolean fallback;
    }

    /** 一个访问单元（Annex-B，可能含 AUD/SPS/PPS/SEI 前缀）。 */
    private static final class AccessUnit {
        final byte[] data;
        final long ptsUs;

        AccessUnit(byte[] data, long ptsUs) {
            this.data = data;
            this.ptsUs = ptsUs;
        }
    }

    private static final class Nal {
        final int offset;
        final int type;

        Nal(int offset, int type) {
            this.offset = offset;
            this.type = type;
        }
    }

    /** 按起始码切 NAL，再按 `first_mb_in_slice` 与 AUD 归并成访问单元。 */
    private static List<AccessUnit> splitAccessUnits(byte[] data) {
        final List<Nal> nals = new ArrayList<>();
        for (int i = 0; i + 3 < data.length; i++) {
            if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1) {
                nals.add(new Nal(i, data[i + 3] & 0x1f));
                i += 2;
            }
        }
        final List<AccessUnit> units = new ArrayList<>();
        if (nals.isEmpty()) {
            return units;
        }
        int unitStart = nals.get(0).offset;
        boolean seenVcl = false;
        for (int index = 0; index < nals.size(); index++) {
            final Nal nal = nals.get(index);
            final boolean vcl = nal.type >= 1 && nal.type <= 5;
            boolean beginsNewPicture = false;
            if (index > 0) {
                if (nal.type == 9) {
                    beginsNewPicture = true;
                } else if (nal.type >= 6 && nal.type <= 8) {
                    beginsNewPicture = seenVcl;
                } else if (vcl) {
                    beginsNewPicture = seenVcl && firstMbZero(data, nal.offset + 4);
                }
            }
            if (beginsNewPicture) {
                units.add(new AccessUnit(
                        Arrays.copyOfRange(data, unitStart, nal.offset),
                        units.size() * PTS_STEP_US));
                unitStart = nal.offset;
                seenVcl = false;
            }
            if (vcl) {
                seenVcl = true;
            }
        }
        units.add(new AccessUnit(Arrays.copyOfRange(data, unitStart, data.length),
                units.size() * PTS_STEP_US));
        return units;
    }

    private static boolean firstMbZero(byte[] data, int offset) {
        return offset < data.length && (data[offset] & 0x80) != 0;
    }

    /** 取某个 NAL 类型（含起始码），SPS=7、PPS=8。 */
    private static byte[] findNal(byte[] data, int wanted) {
        final List<Nal> nals = new ArrayList<>();
        for (int i = 0; i + 3 < data.length; i++) {
            if (data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1) {
                nals.add(new Nal(i, data[i + 3] & 0x1f));
                i += 2;
            }
        }
        for (int index = 0; index < nals.size(); index++) {
            final Nal nal = nals.get(index);
            if (nal.type != wanted) {
                continue;
            }
            final int end = index + 1 < nals.size() ? nals.get(index + 1).offset : data.length;
            return Arrays.copyOfRange(data, nal.offset, end);
        }
        return null;
    }
}

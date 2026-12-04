package org.openwsa.videotest;

import android.app.Activity;
import android.media.Image;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.os.Bundle;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.zip.CRC32;

/**
 * 客机视频解码验收工具（会话 4）。
 *
 * 解 assets 里的 1080p H.264（与宿主 video probe 用的是同一个样本），报告：
 * 候选解码器、实际使用的解码器、帧数、输出尺寸、时间戳是否单调、首帧延迟、
 * 首帧 Y 平面 CRC32。宿主侧对同一文件跑 `openwsa video probe --hwaccel none`
 * 可以得到参考 CRC，两条相等就说明客机拿到的像素与宿主解出的一致。
 *
 * 先试 c2.openwsa.avc.decoder，失败（宿主没有解码器时组件返回 C2_NOT_FOUND）
 * 再按 MediaCodecList 的顺序试下一个候选，用来验证“宿主不可用时落到系统软解”。
 */
public final class VideoTestActivity extends Activity {
    private static final String TAG = "OpenWsaVideoTest";
    private static final String COMPONENT = "c2.openwsa.avc.decoder";
    private static final String MIME = "video/avc";
    private static final long PTS_STEP_US = 33_333L;

    private final StringBuilder mReport = new StringBuilder();

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        final Thread worker = new Thread(this::run, "videotest");
        worker.start();
    }

    private synchronized void line(String text) {
        Log.i(TAG, text);
        mReport.append(text).append('\n');
    }

    private void run() {
        boolean succeeded = false;
        try {
            final byte[] stream = readAsset("hd60.h264");
            final List<AccessUnit> units = splitAccessUnits(stream);
            final byte[] sps = findNal(stream, 7);
            final byte[] pps = findNal(stream, 8);
            line("asset bytes=" + stream.length + " access_units=" + units.size()
                    + " sps=" + (sps == null ? 0 : sps.length)
                    + " pps=" + (pps == null ? 0 : pps.length));
            if (sps == null || pps == null) {
                line("RESULT failed: no SPS/PPS in the sample");
                return;
            }
            for (String name : candidates()) {
                try {
                    final Result result = decode(name, units, sps, pps);
                    line("codec " + name + " ok: frames=" + result.frames
                            + " size=" + result.width + "x" + result.height
                            + " monotonic=" + result.monotonic
                            + " first_frame_ms=" + result.firstFrameMs
                            + " first_y_crc=" + result.crc);
                    succeeded = result.frames > 0;
                    if (succeeded) {
                        line("RESULT ok codec=" + name);
                        break;
                    }
                } catch (Throwable error) {
                    line("codec " + name + " failed: " + error);
                }
            }
            if (!succeeded) {
                line("RESULT failed: no candidate decoded a frame");
            }
        } catch (Throwable error) {
            line("fatal: " + Log.getStackTraceString(error));
            line("RESULT failed");
        } finally {
            writeReport();
            runOnUiThread(this::finish);
        }
    }

    private void writeReport() {
        final File dir = getExternalFilesDir(null);
        if (dir == null) {
            return;
        }
        final File target = new File(dir, "videotest.txt");
        try (FileOutputStream out = new FileOutputStream(target)) {
            out.write(mReport.toString().getBytes("UTF-8"));
            line("report: " + target.getAbsolutePath());
        } catch (Throwable error) {
            Log.w(TAG, "cannot write " + target, error);
        }
    }

    /** 本机所有 H.264 解码器，c2.openwsa.avc.decoder 优先，其余按清单顺序。 */
    private List<String> candidates() {
        final List<String> found = new ArrayList<>();
        final MediaCodecList list = new MediaCodecList(MediaCodecList.REGULAR_CODECS);
        for (MediaCodecInfo info : list.getCodecInfos()) {
            if (info.isEncoder()) {
                continue;
            }
            for (String type : info.getSupportedTypes()) {
                if (MIME.equalsIgnoreCase(type)) {
                    found.add(info.getName());
                    break;
                }
            }
        }
        line("avc decoders=" + found);
        final List<String> ordered = new ArrayList<>();
        if (found.contains(COMPONENT)) {
            ordered.add(COMPONENT);
        }
        for (String name : found) {
            if (!name.equals(COMPONENT)) {
                ordered.add(name);
            }
        }
        return ordered;
    }

    private Result decode(String name, List<AccessUnit> units, byte[] sps, byte[] pps)
            throws Exception {
        final MediaCodec codec = MediaCodec.createByCodecName(name);
        final Result result = new Result();
        try {
            final MediaFormat format = MediaFormat.createVideoFormat(MIME, 1920, 1080);
            format.setByteBuffer("csd-0", ByteBuffer.wrap(sps));
            format.setByteBuffer("csd-1", ByteBuffer.wrap(pps));
            final long startedNs = System.nanoTime();
            codec.configure(format, null, null, 0);
            codec.start();

            final MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            int fed = 0;
            int frames = 0;
            long lastPts = -1;
            boolean eosQueued = false;
            final long deadlineMs = System.currentTimeMillis() + 60_000;
            while (System.currentTimeMillis() < deadlineMs) {
                if (!eosQueued) {
                    final int inputIndex = codec.dequeueInputBuffer(2_000);
                    if (inputIndex >= 0) {
                        final ByteBuffer input = codec.getInputBuffer(inputIndex);
                        if (input != null) {
                            input.clear();
                            if (fed < units.size()) {
                                final AccessUnit unit = units.get(fed);
                                input.put(unit.data);
                                codec.queueInputBuffer(inputIndex, 0, unit.data.length,
                                        unit.ptsUs, 0);
                                fed++;
                            } else {
                                codec.queueInputBuffer(inputIndex, 0, 0,
                                        units.get(units.size() - 1).ptsUs + PTS_STEP_US,
                                        MediaCodec.BUFFER_FLAG_END_OF_STREAM);
                                eosQueued = true;
                            }
                        }
                    }
                }
                final int outputIndex = codec.dequeueOutputBuffer(info, 2_000);
                if (outputIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    final MediaFormat output = codec.getOutputFormat();
                    result.width = output.getInteger("width", result.width);
                    result.height = output.getInteger("height", result.height);
                    continue;
                }
                if (outputIndex < 0) {
                    if (eosQueued && fed >= units.size()) {
                        // 给解码器留出吐完缓存帧的时间。
                        continue;
                    }
                    continue;
                }
                if (info.size > 0) {
                    frames++;
                    if (frames == 1) {
                        result.firstFrameMs = (System.nanoTime() - startedNs) / 1_000_000L;
                        final Image image = codec.getOutputImage(outputIndex);
                        if (image != null) {
                            result.width = image.getWidth();
                            result.height = image.getHeight();
                            result.crc = crcOfNv12(image);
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
     * 把输出画面重排成规范的 NV12（亮度在前、UV 交织），与宿主
     * `ffmpeg -f rawvideo -pix_fmt nv12` 的字节序一致，便于跨端比 CRC。
     * YV12 块与带行宽填充的块都按 width/height 取可见区域。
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

    private byte[] readAsset(String name) throws Exception {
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

    /** 一个访问单元（Annex-B，可能含 AUD/SPS/PPS/SEI 前缀）。 */
    private static final class AccessUnit {
        final byte[] data;
        final long ptsUs;

        AccessUnit(byte[] data, long ptsUs) {
            this.data = data;
            this.ptsUs = ptsUs;
        }
    }

    private static final class Result {
        int frames;
        int width;
        int height;
        boolean monotonic = true;
        long firstFrameMs = -1;
        String crc = "none";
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

package org.openwsa.audiotest;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.pm.PackageManager;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.AudioTimestamp;
import android.media.AudioTrack;
import android.media.MediaRecorder;
import android.os.Bundle;
import android.util.Log;

import java.io.File;
import java.io.FileOutputStream;

/**
 * 客机音频播放/录音验收工具（b12）。
 *
 * <p>播放：{@link AudioTrack} 以 PCM16 / 48 kHz / 立体声播 1 s 440 Hz 正弦，记录写入与
 * 消耗的帧数、isPlaying、耗时、underrun 与 {@link AudioTimestamp}。
 *
 * <p>录音：{@link AudioRecord} 从 {@code MIC} 录 1 s（PCM16 / 48 kHz / 单声道），统计
 * 最大/平均幅度与样本数；无麦克风、权限被拒或全零样本时写 {@code record_error}。
 *
 * <p>结果写到 {@code /sdcard/Android/data/org.openwsa.audiotest/files/audiotest.txt}，
 * logcat tag {@code OpenWsaAudioTest} 同步打印：
 * <pre>
 * play_ok=true play_frames=48000 record_ok=true record_peak=9123 record_samples=48000 \
 *     play_consumed=48000 play_is_playing=true play_ms=1041 play_underruns=0 play_ts_ok=true \
 *     record_avg=1201 record_error= ok=true
 * RESULT ok
 * </pre>
 * 播放与录音都通过才算 {@code RESULT ok}。结果行同时通过一条通知发出（channel 自建、
 * IMPORTANCE_LOW、非 ongoing）：title 固定 {@code OpenWsaAudioTest}，text 与结果行逐字相同。
 * {@code user} 镜像没有串口 shell、也不能 adb/logcat 回读，验收从宿主的 notifications.log
 * 读取；写文件失败不影响通知。
 */
public final class AudioTestActivity extends Activity {
    private static final String TAG = "OpenWsaAudioTest";
    private static final String NOTIFY_TITLE = "OpenWsaAudioTest";
    private static final String CHANNEL_ID = "openwsa_audiotest";
    private static final int REQUEST_PERMISSIONS = 1;
    private static final int NOTIFY_ID = 200;
    /** 等 RECORD_AUDIO / POST_NOTIFICATIONS 授权回调的上限。 */
    private static final long PERMISSION_WAIT_MS = 5_000L;
    private static final int SAMPLE_RATE = 48_000;
    private static final int SECONDS = 1;
    private static final int PLAY_FRAMES = SAMPLE_RATE * SECONDS;
    private static final int RECORD_SAMPLES = SAMPLE_RATE * SECONDS;
    private static final double TONE_HZ = 440.0;
    private static final double TONE_AMPLITUDE = 0.25;

    private final StringBuilder mReport = new StringBuilder();
    private boolean mWorkerStarted;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        createNotificationChannel();
        requestRuntimePermissions();
        // 先跑起来：权限弹窗未处理时播放仍可完成，录音侧会等待授权或报告 record_error。
        startWorker();
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions,
                                           int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        // 结果由 worker 里轮询权限得到，不在这里启动；保留回调以便系统认为已处理。
    }

    private void createNotificationChannel() {
        try {
            final NotificationManager manager = getSystemService(NotificationManager.class);
            final NotificationChannel channel = new NotificationChannel(CHANNEL_ID,
                    "OpenWSA audio test", NotificationManager.IMPORTANCE_LOW);
            channel.setDescription("Audio playback and recording acceptance results");
            manager.createNotificationChannel(channel);
        } catch (Throwable error) {
            Log.w(TAG, "cannot create notification channel", error);
        }
    }

    private void requestRuntimePermissions() {
        try {
            final boolean record = checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                    == PackageManager.PERMISSION_GRANTED;
            final boolean notify = checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                    == PackageManager.PERMISSION_GRANTED;
            if (!record || !notify) {
                requestPermissions(new String[]{
                        Manifest.permission.RECORD_AUDIO,
                        Manifest.permission.POST_NOTIFICATIONS,
                }, REQUEST_PERMISSIONS);
            }
        } catch (Throwable error) {
            Log.w(TAG, "cannot request runtime permissions", error);
        }
    }

    private void waitForPermission(String permission, long timeoutMs) {
        final long deadline = System.currentTimeMillis() + timeoutMs;
        while (checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED
                && System.currentTimeMillis() < deadline) {
            try {
                Thread.sleep(100);
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
                return;
            }
        }
    }

    private void postResultNotification(String text) {
        try {
            waitForPermission(Manifest.permission.POST_NOTIFICATIONS, PERMISSION_WAIT_MS);
            final NotificationManager manager = getSystemService(NotificationManager.class);
            final Notification notification = new Notification.Builder(this, CHANNEL_ID)
                    .setSmallIcon(android.R.drawable.stat_notify_sync)
                    .setContentTitle(NOTIFY_TITLE)
                    .setContentText(text)
                    .build();
            manager.notify(NOTIFY_ID, notification);
            Log.i(TAG, "notification sent: " + NOTIFY_TITLE + " | " + text);
        } catch (Throwable error) {
            Log.w(TAG, "cannot post result notification", error);
        }
    }

    private void startWorker() {
        if (mWorkerStarted) {
            return;
        }
        mWorkerStarted = true;
        final Thread worker = new Thread(this::run, "audiotest");
        worker.start();
    }

    private synchronized void line(String text) {
        Log.i(TAG, text);
        mReport.append(text).append('\n');
    }

    private void run() {
        final TrackResult play = playTest();
        final RecordResult record = recordTest();
        final boolean ok = play.ok && record.ok;
        // 先按验收约定的顺序给 play_ok/play_frames/record_ok/record_peak/record_samples，
        // 再补播放细节与 ok，解析端按空格切 key=value 即可。
        final String resultLine = "play_ok=" + play.ok
                + " play_frames=" + play.framesWritten
                + " record_ok=" + record.ok
                + " record_peak=" + record.peak
                + " record_samples=" + record.samples
                + " play_consumed=" + play.framesConsumed
                + " play_is_playing=" + play.isPlaying
                + " play_ms=" + play.elapsedMs
                + " play_underruns=" + play.underruns
                + " play_ts_ok=" + play.timestampOk
                + " record_avg=" + record.average
                + " record_error=" + (record.error == null ? "" : record.error)
                + " ok=" + ok;
        line(resultLine);
        line(ok ? "RESULT ok" : "RESULT fail");
        // 写文件与发通知互相独立：user 镜像里文件写不进去时要靠通知带回结果。
        writeReport();
        postResultNotification(resultLine);
        runOnUiThread(this::finish);
    }

    private void writeReport() {
        final File dir = getExternalFilesDir(null);
        if (dir == null) {
            return;
        }
        final File target = new File(dir, "audiotest.txt");
        try (FileOutputStream out = new FileOutputStream(target)) {
            out.write(mReport.toString().getBytes("UTF-8"));
            Log.i(TAG, "report: " + target.getAbsolutePath());
        } catch (Throwable error) {
            Log.w(TAG, "cannot write " + target, error);
        }
    }

    /** 1 s 440 Hz 正弦，立体声（左右相同），PCM16 / 48 kHz。 */
    private TrackResult playTest() {
        final TrackResult result = new TrackResult();
        AudioTrack track = null;
        try {
            final int minBuffer = AudioTrack.getMinBufferSize(SAMPLE_RATE,
                    AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT);
            final int bufferBytes = Math.max(minBuffer, PLAY_FRAMES * 2 * 2);
            track = new AudioTrack.Builder()
                    .setAudioAttributes(new AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                            .build())
                    .setAudioFormat(new AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(SAMPLE_RATE)
                            .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                            .build())
                    .setBufferSizeInBytes(bufferBytes)
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .build();
            if (track.getState() != AudioTrack.STATE_INITIALIZED) {
                result.error = "init";
                return result;
            }
            final short[] pcm = new short[PLAY_FRAMES * 2];
            for (int i = 0; i < PLAY_FRAMES; i++) {
                final short sample = (short) Math.round(
                        Math.sin(2.0 * Math.PI * TONE_HZ * i / SAMPLE_RATE)
                                * TONE_AMPLITUDE * Short.MAX_VALUE);
                pcm[2 * i] = sample;
                pcm[2 * i + 1] = sample;
            }
            track.play();
            final long startedMs = System.currentTimeMillis();
            // 用非阻塞写 + 截止时间：virtio-snd 后端异常时阻塞写会永远挂住，结果与通知都发不出去。
            int written = 0;
            final long writeDeadline = startedMs + 5_000;
            long lastWriteMs = startedMs;
            while (written < pcm.length && System.currentTimeMillis() < writeDeadline) {
                final int count = track.write(pcm, written, pcm.length - written,
                        AudioTrack.WRITE_NON_BLOCKING);
                if (count < 0) {
                    result.error = "write_" + count;
                    break;
                }
                if (count == 0) {
                    sleepQuietly(10);
                } else {
                    written += count;
                    lastWriteMs = System.currentTimeMillis();
                }
            }
            // write() 返回的是 short 数（立体声 2 个/帧）；对外按音频帧（每声道样本）报告。
            result.framesWritten = Math.max(0, written) / 2;
            // 等播放头走完 1 s（最多 3 s），确认真的被音频设备消耗而不是只写进缓冲。
            long head = 0;
            final long deadline = System.currentTimeMillis() + 3_000;
            while (System.currentTimeMillis() < deadline) {
                head = track.getPlaybackHeadPosition() & 0xFFFFFFFFL;
                if (head >= PLAY_FRAMES) {
                    break;
                }
                sleepQuietly(50);
            }
            result.elapsedMs = System.currentTimeMillis() - startedMs;
            result.framesConsumed = Math.max(0, head);
            result.underruns = track.getUnderrunCount();
            final AudioTimestamp timestamp = new AudioTimestamp();
            if (track.getTimestamp(timestamp)) {
                result.timestampOk = true;
                result.framesConsumed = Math.max(result.framesConsumed, timestamp.framePosition);
            }
            // 公开 SDK 没有 AudioTrack.isPlaying()/getPlayState()，用播放头是否前进作为
            // 等价判据：播放头 > 0 说明音频设备确实在消耗 Written 的帧。
            result.isPlaying = result.framesConsumed > 0;
            result.ok = written == pcm.length && result.framesConsumed > 0;
            if (!result.ok && result.error == null) {
                result.error = written != pcm.length ? "write" : "not_consumed";
            }
            Log.i(TAG, "play: written=" + written + " shorts in "
                    + (lastWriteMs - startedMs) + " ms, consumed=" + result.framesConsumed
                    + " frames");
        } catch (Throwable error) {
            result.error = String.valueOf(error);
            Log.w(TAG, "play failed", error);
        } finally {
            if (track != null) {
                try {
                    track.pause();
                } catch (Throwable ignored) {
                    // 状态异常时 pause/stop 可能抛，忽略即可。
                }
                try {
                    track.stop();
                } catch (Throwable ignored) {
                }
                track.release();
            }
        }
        return result;
    }

    /** 从 MIC 录 1 s，统计峰值与平均幅度。 */
    private RecordResult recordTest() {
        final RecordResult result = new RecordResult();
        // 权限弹窗可能还在处理/由宿主导入授权：最多等 PERMISSION_WAIT_MS，再按实际状态录。
        waitForPermission(Manifest.permission.RECORD_AUDIO, PERMISSION_WAIT_MS);
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                != PackageManager.PERMISSION_GRANTED) {
            result.error = "permission";
            return result;
        }
        AudioRecord record = null;
        try {
            final int minBuffer = AudioRecord.getMinBufferSize(SAMPLE_RATE,
                    AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
            final int bufferBytes = Math.max(minBuffer, RECORD_SAMPLES * 2 * 2);
            record = new AudioRecord.Builder()
                    .setAudioSource(MediaRecorder.AudioSource.MIC)
                    .setAudioFormat(new AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(SAMPLE_RATE)
                            .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                            .build())
                    .setBufferSizeInBytes(bufferBytes)
                    .build();
            if (record.getState() != AudioRecord.STATE_INITIALIZED) {
                result.error = "init";
                return result;
            }
            final short[] pcm = new short[RECORD_SAMPLES];
            record.startRecording();
            int total = 0;
            long peak = 0;
            long sumAbs = 0;
            final long deadline = System.currentTimeMillis() + 3_000;
            while (total < pcm.length && System.currentTimeMillis() < deadline) {
                // 非阻塞读 + 截止时间：录音设备异常时阻塞 read 会永远挂住，结果与通知都发不出去。
                final int read = record.read(pcm, total,
                        Math.min(4_096, pcm.length - total), AudioRecord.READ_NON_BLOCKING);
                if (read < 0) {
                    result.error = "read_" + read;
                    break;
                }
                if (read == 0) {
                    sleepQuietly(10);
                    continue;
                }
                for (int i = 0; i < read; i++) {
                    final long magnitude = Math.abs((int) pcm[total + i]);
                    peak = Math.max(peak, magnitude);
                    sumAbs += magnitude;
                }
                total += read;
            }
            result.samples = total;
            result.peak = peak;
            result.average = total > 0 ? sumAbs / total : 0;
            result.ok = total > 0 && peak > 0;
            if (!result.ok && result.error == null) {
                result.error = total <= 0 ? "no_samples" : "no_signal";
            }
            try {
                record.stop();
            } catch (Throwable ignored) {
            }
        } catch (SecurityException denied) {
            result.error = "permission";
            Log.w(TAG, "record permission denied", denied);
        } catch (Throwable error) {
            result.error = String.valueOf(error);
            Log.w(TAG, "record failed", error);
        } finally {
            if (record != null) {
                record.release();
            }
        }
        return result;
    }

    private static void sleepQuietly(long millis) {
        try {
            Thread.sleep(millis);
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
        }
    }

    private static final class TrackResult {
        boolean ok;
        int framesWritten;
        long framesConsumed;
        boolean isPlaying;
        long elapsedMs;
        int underruns;
        boolean timestampOk;
        String error;
    }

    private static final class RecordResult {
        boolean ok;
        long peak;
        long average;
        int samples;
        String error;
    }
}

package org.openwsa.agent;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.net.Uri;
import android.os.Environment;
import android.provider.MediaStore;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;

/** Receives single host camera frames (via DataClient) and stages them in MediaStore. */
final class CameraBridge {
    private final Context ctx;

    CameraBridge(Context ctx) {
        this.ctx = ctx;
    }

    String receiveFrame(long dropId, String rawName, long size, int width, int height) {
        if (dropId <= 0) {
            return "missing_drop_id";
        }
        String name = CommandRouter.sanitizeFileName(rawName, "camera_frame.jpg");
        ByteArrayOutputStream bytes = new ByteArrayOutputStream((int) Math.min(Math.max(size, 0), 8 * 1024 * 1024));
        String err = CommandRouter.streamDropToOutput(dropId, size, bytes);
        if (err != null) {
            return err;
        }
        byte[] payload = bytes.toByteArray();

        // Keep an internal latest snapshot for quick inspection. A still image is not a V4L2
        // frame (no format negotiation, wrong size), so it is never written to a video node;
        // continuous video goes through CameraStream.
        File cacheFile = new File(ctx.getCacheDir(), "camera_latest.bin");
        try (FileOutputStream fos = new FileOutputStream(cacheFile)) {
            fos.write(payload);
        } catch (IOException ignored) {
        }

        ContentResolver resolver = ctx.getContentResolver();
        ContentValues values = new ContentValues();
        values.put(MediaStore.Images.Media.DISPLAY_NAME, name);
        values.put(MediaStore.Images.Media.MIME_TYPE,
                name.endsWith(".png") ? "image/png" : "image/jpeg");
        values.put(MediaStore.Images.Media.RELATIVE_PATH,
                Environment.DIRECTORY_PICTURES + "/OpenWSA");
        values.put(MediaStore.Images.Media.IS_PENDING, 1);
        Uri uri = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values);
        if (uri == null) {
            return "mediastore_camera_insert_failed";
        }
        boolean success = false;
        try (OutputStream out = resolver.openOutputStream(uri)) {
            if (out == null) {
                return "mediastore_camera_open_failed";
            }
            out.write(payload);
            out.flush();
            ContentValues done = new ContentValues();
            done.put(MediaStore.Images.Media.IS_PENDING, 0);
            resolver.update(uri, done, null, null);
            success = true;
            Agent.log("info", "camera frame received: " + name + " (" + width + "x" + height
                    + ", " + payload.length + " bytes)");
            return null;
        } catch (IOException | RuntimeException e) {
            return "camera_write:" + e;
        } finally {
            if (!success) {
                try {
                    resolver.delete(uri, null, null);
                } catch (RuntimeException ignored) {
                }
            }
        }
    }
}

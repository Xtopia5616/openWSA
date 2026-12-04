package org.openwsa.agent;

import android.util.Log;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.IOException;

/** Data channel (vsock port 5001): file chunks and APK transfer. */
final class DataClient {
    private static final String TAG = "OpenWSA";
    static final int CHUNK = 1024 * 1024;

    /** A response header plus its optional binary payload. */
    static final class Reply {
        final JSONObject header;
        final byte[] payload;

        Reply(JSONObject header, byte[] payload) {
            this.header = header;
            this.payload = payload;
        }

        boolean ok() {
            return header != null && header.optBoolean("ok", false);
        }

        String error() {
            return header == null ? "unreachable" : header.optString("error", "error");
        }
    }

    private Vsock.Conn conn;
    private long backoffMs = 500;
    private long nextAttemptMs;

    /** Sends a header (and optional payload); reads a header and {@code bytes} payload if present. */
    synchronized Reply call(JSONObject header, byte[] payload) {
        for (int attempt = 0; attempt < 2; attempt++) {
            if (!ensureConnected()) {
                return new Reply(null, null);
            }
            try {
                conn.writeLine(header.toString());
                if (payload != null && payload.length > 0) {
                    conn.out.write(payload);
                    conn.out.flush();
                }
                String line = conn.readLine(1024 * 1024);
                if (line == null) {
                    throw new IOException("eof");
                }
                JSONObject resp = new JSONObject(line);
                byte[] body = null;
                boolean expectsBody = resp.optBoolean("ok", false)
                        && resp.has("bytes")
                        && !"FS_WRITE".equals(header.optString("op"));
                if (expectsBody) {
                    int n = resp.optInt("bytes", 0);
                    body = new byte[n];
                    conn.readFully(body, n);
                }
                return new Reply(resp, body);
            } catch (IOException | JSONException e) {
                Log.w(TAG, "data call failed: " + e);
                drop();
            }
        }
        return new Reply(null, null);
    }

    Reply call(String op) {
        try {
            return call(new JSONObject().put("op", op), null);
        } catch (JSONException e) {
            return new Reply(null, null);
        }
    }

    Reply fsRead(String path, long offset, int len) {
        try {
            return call(new JSONObject().put("op", "FS_READ").put("path", path)
                    .put("offset", offset).put("len", len), null);
        } catch (JSONException e) {
            return new Reply(null, null);
        }
    }

    Reply fsWrite(String path, long offset, byte[] data) {
        try {
            return call(new JSONObject().put("op", "FS_WRITE").put("path", path)
                    .put("offset", offset).put("bytes", data.length), data);
        } catch (JSONException e) {
            return new Reply(null, null);
        }
    }

    Reply apkRead(long offset, int len) {
        try {
            return call(new JSONObject().put("op", "APK_READ").put("offset", offset)
                    .put("len", len), null);
        } catch (JSONException e) {
            return new Reply(null, null);
        }
    }

    Reply dropRead(long dropId, long offset, int len) {
        try {
            return call(new JSONObject().put("op", "DROP_READ").put("drop_id", dropId)
                    .put("offset", offset).put("len", len), null);
        } catch (JSONException e) {
            return new Reply(null, null);
        }
    }

    /**
     * Offers one captured frame (header + payload) to the host. The response's {@code accepted}
     * says whether the host consumed it; a rejected frame is dropped, never resent.
     */
    Reply framePoll(long windowId, long seq, int width, int height, int stride, int x, int y,
            int rectWidth, int rectHeight, byte[] payload) {
        try {
            JSONObject header = new JSONObject()
                    .put("op", "FRAME_POLL")
                    .put("window_id", windowId)
                    .put("seq", seq)
                    .put("width", width)
                    .put("height", height)
                    .put("stride", stride)
                    .put("rect", new JSONArray().put(x).put(y).put(rectWidth).put(rectHeight))
                    .put("bytes", payload.length);
            return call(header, payload);
        } catch (JSONException e) {
            return new Reply(null, null);
        }
    }

    private boolean ensureConnected() {
        if (conn != null) {
            return true;
        }
        long now = System.currentTimeMillis();
        if (now < nextAttemptMs) {
            return false;
        }
        try {
            conn = Vsock.connect(Vsock.DATA_PORT);
            backoffMs = 500;
            return true;
        } catch (IOException e) {
            nextAttemptMs = now + backoffMs;
            backoffMs = Math.min(backoffMs * 2, 5000);
            return false;
        }
    }

    private void drop() {
        if (conn != null) {
            conn.close();
            conn = null;
        }
    }

    synchronized void close() {
        drop();
    }
}

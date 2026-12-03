package org.openwsa.agent;

import android.util.Log;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.IOException;

/** Control channel (vsock port 5000): synchronous NDJSON request/response with auto-reconnect. */
final class ControlClient {
    private static final String TAG = "OpenWSA";
    private static final int MAX_LINE = 8 * 1024 * 1024;

    private Vsock.Conn conn;
    private long backoffMs = 500;
    private long nextAttemptMs;

    /** Sends {@code req}; returns the parsed response or null if the host is unreachable. */
    synchronized JSONObject call(JSONObject req) {
        for (int attempt = 0; attempt < 2; attempt++) {
            if (!ensureConnected()) {
                return null;
            }
            try {
                conn.writeLine(req.toString());
                String line = conn.readLine(MAX_LINE);
                if (line == null) {
                    throw new IOException("eof");
                }
                return new JSONObject(line);
            } catch (IOException | JSONException e) {
                Log.w(TAG, "control call failed: " + e);
                drop();
            }
        }
        return null;
    }

    JSONObject call(String op) {
        try {
            return call(new JSONObject().put("op", op));
        } catch (JSONException e) {
            return null;
        }
    }

    boolean callOk(JSONObject req) {
        JSONObject r = call(req);
        return r != null && r.optBoolean("ok", false);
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
            conn = Vsock.connect(Vsock.CONTROL_PORT);
            backoffMs = 500;
            Log.i(TAG, "control channel connected");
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

    synchronized boolean isConnected() {
        return conn != null;
    }

    synchronized void close() {
        drop();
    }
}

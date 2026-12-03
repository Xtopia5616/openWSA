package org.openwsa.agent;

import android.os.ParcelFileDescriptor;

import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;

/** JNI wrapper for AF_VSOCK client connections to the host VMM (CID 2). */
final class Vsock {
    static final int HOST_CID = 2;
    static final int CONTROL_PORT = 5000;
    static final int DATA_PORT = 5001;

    private static boolean loaded;

    private Vsock() {}

    static synchronized void ensureLoaded() {
        if (!loaded) {
            System.loadLibrary("openwsa_agent");
            loaded = true;
        }
    }

    private static native int nativeConnect(int cid, int port);

    private static native void nativeClose(int fd);

    /** An open vsock connection with buffered line reads and raw writes. */
    static final class Conn implements AutoCloseable {
        private final ParcelFileDescriptor pfd;
        final FileInputStream in;
        final FileOutputStream out;

        Conn(ParcelFileDescriptor pfd) {
            this.pfd = pfd;
            this.in = new FileInputStream(pfd.getFileDescriptor());
            this.out = new FileOutputStream(pfd.getFileDescriptor());
        }

        /** Reads one line (without the newline) as UTF-8; null on EOF. */
        String readLine(int maxBytes) throws IOException {
            java.io.ByteArrayOutputStream buf = new java.io.ByteArrayOutputStream(256);
            while (true) {
                int b = in.read();
                if (b < 0) {
                    return buf.size() == 0 ? null : buf.toString("UTF-8");
                }
                if (b == '\n') {
                    return buf.toString("UTF-8");
                }
                if (b != '\r') {
                    buf.write(b);
                }
                if (buf.size() > maxBytes) {
                    throw new IOException("line too long");
                }
            }
        }

        void readFully(byte[] dst, int len) throws IOException {
            int off = 0;
            while (off < len) {
                int n = in.read(dst, off, len - off);
                if (n < 0) {
                    throw new IOException("unexpected EOF");
                }
                off += n;
            }
        }

        void writeLine(String json) throws IOException {
            out.write((json + "\n").getBytes("UTF-8"));
            out.flush();
        }

        @Override
        public void close() {
            try {
                pfd.close();
            } catch (IOException ignored) {
            }
        }
    }

    static Conn connect(int port) throws IOException {
        ensureLoaded();
        int fd = nativeConnect(HOST_CID, port);
        if (fd < 0) {
            throw new IOException("vsock connect port " + port + " failed errno=" + (-fd));
        }
        return new Conn(ParcelFileDescriptor.adoptFd(fd));
    }
}

package org.openwsa.agent;

import android.os.ParcelFileDescriptor;

import java.io.IOException;

/**
 * Write side of a v4l2loopback node. Opening it negotiates the output format with VIDIOC_S_FMT,
 * which is what makes the external camera provider list the node as a camera; every
 * {@link #writeFrame} then has to be exactly one frame.
 */
final class V4l2Sink implements AutoCloseable {
    static final int YUYV = fourcc('Y', 'U', 'Y', 'V');
    static final int MJPG = fourcc('M', 'J', 'P', 'G');

    private static native int nativeOpen(String path, int width, int height, int fourcc, int fps);

    private static native int nativeWrite(int fd, byte[] data, int off, int len);

    private static native long nativeMapBuffers(int fd);

    private static native void nativeUnmapBuffers(long mapHandle);

    private final ParcelFileDescriptor pfd;
    private long mapHandle;
    final int width;
    final int height;
    final int fourcc;

    private V4l2Sink(ParcelFileDescriptor pfd, long mapHandle, int width, int height, int fourcc) {
        this.pfd = pfd;
        this.mapHandle = mapHandle;
        this.width = width;
        this.height = height;
        this.fourcc = fourcc;
    }

    static int fourcc(char a, char b, char c, char d) {
        return a | (b << 8) | (c << 16) | (d << 24);
    }

    static V4l2Sink open(String path, int width, int height, int fourcc, int fps)
            throws IOException {
        Vsock.ensureLoaded();
        int fd = nativeOpen(path, width, height, fourcc, fps);
        if (fd < 0) {
            throw new IOException("v4l2 open " + path + " " + width + "x" + height + " failed errno="
                    + (-fd));
        }
        long mapHandle = nativeMapBuffers(fd);
        return new V4l2Sink(ParcelFileDescriptor.adoptFd(fd), mapHandle, width, height, fourcc);
    }

    /** Size of one raw frame, or 0 for a compressed format whose frames vary in size. */
    int rawFrameBytes() {
        return fourcc == YUYV ? width * height * 2 : 0;
    }

    void writeFrame(byte[] data, int off, int len) throws IOException {
        int rc = nativeWrite(pfd.getFd(), data, off, len);
        if (rc < 0) {
            throw new IOException("v4l2 write failed errno=" + (-rc));
        }
    }

    @Override
    public void close() {
        if (mapHandle != 0) {
            nativeUnmapBuffers(mapHandle);
            mapHandle = 0;
        }
        try {
            pfd.close();
        } catch (IOException ignored) {
        }
    }
}

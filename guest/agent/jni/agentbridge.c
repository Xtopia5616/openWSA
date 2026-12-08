/*
 * OpenWSA 客机桌面集成代理的 vsock 客户端 JNI。
 *
 * vsock 只暴露两个入口：nativeConnect(cid, port) 与 nativeClose(fd)；
 * 摄像头桥另有 V4l2Sink.nativeOpen / nativeWrite（见文件末尾）。
 * 连接永远由客机发起（crosvm 侧把 host 上的命名管道当作 vsock 连接目标），
 * 因此这里只有 socket/connect，没有任何 listen/accept。
 *
 * 失败时返回负 errno（Java 侧据此打印可读错误并退避重连），成功返回可用的
 * 阻塞态 fd，由 Java 侧 ParcelFileDescriptor.adoptFd(fd) 接管所有权。
 */

#include <jni.h>

#include <android/log.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>

#define LOG_TAG "OpenWsaAgent"
#define LOGW(...) __android_log_print(ANDROID_LOG_WARN, LOG_TAG, __VA_ARGS__)

/* AF_VSOCK 在 bionic 的 <sys/socket.h> 里未必可见，显式兜底为 Linux 的 40。 */
#ifndef AF_VSOCK
#define AF_VSOCK 40
#endif

/* 单次 connect 的等待上限；宿主管道服务端在 `openwsa run` 内常驻，正常应远快于此。 */
#define CONNECT_TIMEOUT_MS 2000

/*
 * struct sockaddr_vm 的完整布局（uapi/linux/vm_sockets.h）。
 * 手工展开而不 include 该头文件，避免不同 NDK 头文件版本差异。
 * 总长必须等于 sizeof(struct sockaddr)：2 + 2 + 4 + 4 + 4 = 16。
 */
struct openwsa_sockaddr_vm {
    sa_family_t svm_family;
    unsigned short svm_reserved1;
    unsigned int svm_port;
    unsigned int svm_cid;
    unsigned char svm_zero[sizeof(struct sockaddr) - sizeof(sa_family_t) -
                           sizeof(unsigned short) - sizeof(unsigned int) - sizeof(unsigned int)];
};

/* 设置/清除 O_NONBLOCK。返回 0 或负 errno。 */
static int set_nonblocking(int fd, int on) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) {
        return -errno;
    }
    int want = on ? (flags | O_NONBLOCK) : (flags & ~O_NONBLOCK);
    if (want == flags) {
        return 0;
    }
    if (fcntl(fd, F_SETFL, want) < 0) {
        return -errno;
    }
    return 0;
}

/*
 * 非阻塞 connect + poll 超时，避免宿主管道未就绪时在 connect(2) 上永久挂死。
 * 成功返回 0 并把 fd 恢复为阻塞态；失败返回负 errno 且不关闭 fd（由调用方关闭）。
 */
static int connect_with_timeout(int fd, const struct sockaddr *addr, socklen_t addrlen) {
    int rc = set_nonblocking(fd, 1);
    if (rc < 0) {
        return rc;
    }
    int result = 0;
    if (connect(fd, addr, addrlen) != 0) {
        int err = errno;
        if (err == EAGAIN || err == EINPROGRESS || err == EALREADY) {
            struct pollfd pfd;
            memset(&pfd, 0, sizeof(pfd));
            pfd.fd = fd;
            pfd.events = POLLOUT;
            int prc;
            do {
                prc = poll(&pfd, 1, CONNECT_TIMEOUT_MS);
            } while (prc < 0 && errno == EINTR);
            if (prc == 0) {
                result = -ETIMEDOUT;
            } else if (prc < 0) {
                result = -errno;
            } else {
                int soerr = 0;
                socklen_t slen = sizeof(soerr);
                if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &soerr, &slen) != 0) {
                    result = -errno;
                } else if (soerr != 0) {
                    result = -soerr;
                }
            }
        } else {
            result = -err;
        }
    }
    if (result == 0) {
        result = set_nonblocking(fd, 0);
    }
    return result;
}

JNIEXPORT jint JNICALL
Java_org_openwsa_agent_Vsock_nativeConnect(JNIEnv *env, jclass clazz, jint cid, jint port) {
    (void) env;
    (void) clazz;
    if (cid <= 0 || port <= 0) {
        return -EINVAL;
    }

    int fd = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0) {
        return -errno;
    }

    struct openwsa_sockaddr_vm addr;
    memset(&addr, 0, sizeof(addr));
    addr.svm_family = AF_VSOCK;
    addr.svm_cid = (unsigned int) cid;
    addr.svm_port = (unsigned int) port;

    int rc = connect_with_timeout(fd, (const struct sockaddr *) &addr, (socklen_t) sizeof(addr));
    if (rc < 0) {
        LOGW("vsock connect cid=%d port=%d 失败: errno=%d", (int) cid, (int) port, -rc);
        close(fd);
        return rc;
    }
    LOGW("vsock 已连接 cid=%d port=%d fd=%d", (int) cid, (int) port, fd);
    return fd;
}

JNIEXPORT void JNICALL
Java_org_openwsa_agent_Vsock_nativeClose(JNIEnv *env, jclass clazz, jint fd) {
    (void) env;
    (void) clazz;
    if (fd >= 0) {
        close(fd);
    }
}

/*
 * 摄像头桥：把帧写进 v4l2loopback 的输出端（/dev/video10，见 BoardConfig.mk 的
 * v4l2loopback.video_nr=10）。loopback 的写端必须先用 VIDIOC_S_FMT 声明格式，
 * 读端（外接摄像头 HAL）才会在 exclusive_caps=1 下把节点当作采集设备枚举出来；
 * 之后每次 write(2) 必须恰好是一整帧。
 */

/* 打开设备并协商输出格式。成功返回可写 fd，失败返回负 errno。 */
JNIEXPORT jint JNICALL
Java_org_openwsa_agent_V4l2Sink_nativeOpen(JNIEnv *env, jclass clazz, jstring path,
                                           jint width, jint height, jint fourcc, jint fps) {
    (void) clazz;
    if (path == NULL || width <= 0 || height <= 0 || width > 4096 || height > 4096) {
        return -EINVAL;
    }
    const char *cpath = (*env)->GetStringUTFChars(env, path, NULL);
    if (cpath == NULL) {
        return -ENOMEM;
    }
    int fd = open(cpath, O_RDWR | O_CLOEXEC);
    int open_errno = errno;
    (*env)->ReleaseStringUTFChars(env, path, cpath);
    if (fd < 0) {
        return -open_errno;
    }

    struct v4l2_format fmt;
    memset(&fmt, 0, sizeof(fmt));
    fmt.type = V4L2_BUF_TYPE_VIDEO_OUTPUT;
    fmt.fmt.pix.width = (unsigned int) width;
    fmt.fmt.pix.height = (unsigned int) height;
    fmt.fmt.pix.pixelformat = (unsigned int) fourcc;
    fmt.fmt.pix.field = V4L2_FIELD_NONE;
    fmt.fmt.pix.colorspace = V4L2_COLORSPACE_SRGB;
    if (fourcc == (jint) V4L2_PIX_FMT_YUYV) {
        fmt.fmt.pix.bytesperline = (unsigned int) width * 2;
        fmt.fmt.pix.sizeimage = (unsigned int) width * (unsigned int) height * 2;
    } else if (fourcc == (jint) V4L2_PIX_FMT_MJPEG) {
        /* 压缩帧大小可变，sizeimage 只是上限。 */
        fmt.fmt.pix.sizeimage = (unsigned int) width * (unsigned int) height * 2;
    } else {
        close(fd);
        return -EINVAL;
    }
    if (ioctl(fd, VIDIOC_S_FMT, &fmt) != 0) {
        int err = errno;
        LOGW("VIDIOC_S_FMT %dx%d 失败: errno=%d", (int) width, (int) height, err);
        close(fd);
        return -err;
    }
    /* 帧率只是提示；失败不影响出图。 */
    if (fps > 0) {
        struct v4l2_streamparm parm;
        memset(&parm, 0, sizeof(parm));
        parm.type = V4L2_BUF_TYPE_VIDEO_OUTPUT;
        parm.parm.output.timeperframe.numerator = 1;
        parm.parm.output.timeperframe.denominator = (unsigned int) fps;
        (void) ioctl(fd, VIDIOC_S_PARM, &parm);
    }
    LOGW("v4l2 输出已就绪 %dx%d fourcc=0x%08x sizeimage=%u fd=%d", (int) width, (int) height,
         (unsigned int) fourcc, fmt.fmt.pix.sizeimage, fd);
    return fd;
}

/* 写入 data[off, off+len) 作为一帧。返回写入字节数或负 errno；短写视为失败。 */
JNIEXPORT jint JNICALL
Java_org_openwsa_agent_V4l2Sink_nativeWrite(JNIEnv *env, jclass clazz, jint fd,
                                            jbyteArray data, jint off, jint len) {
    (void) clazz;
    if (fd < 0 || data == NULL || off < 0 || len <= 0) {
        return -EINVAL;
    }
    if ((*env)->GetArrayLength(env, data) - off < len) {
        return -EINVAL;
    }
    jbyte *buf = (*env)->GetPrimitiveArrayCritical(env, data, NULL);
    if (buf == NULL) {
        return -ENOMEM;
    }
    ssize_t n;
    do {
        n = write(fd, buf + off, (size_t) len);
    } while (n < 0 && errno == EINTR);
    int err = errno;
    (*env)->ReleasePrimitiveArrayCritical(env, data, buf, JNI_ABORT);
    if (n < 0) {
        return -err;
    }
    return n == len ? (jint) n : -EIO;
}

#define OPENWSA_V4L2_MAX_BUFS 8

struct openwsa_v4l2_mmap {
    int count;
    void *ptrs[OPENWSA_V4L2_MAX_BUFS];
    size_t lens[OPENWSA_V4L2_MAX_BUFS];
};

/*
 * 为 v4l2loopback 的共享环形缓冲打上 V4L2_BUF_FLAG_MAPPED 标记，并保持映射直到
 * sink 关闭：ExternalCameraDeviceSession 在 STREAMON 后会先丢一帧调用
 * VIDIOC_DQBUF，而 v4l2loopback 0.12.7 要求目标 buffer 已被 mmap，否则返回 -EINVAL。
 */
JNIEXPORT jlong JNICALL
Java_org_openwsa_agent_V4l2Sink_nativeMapBuffers(JNIEnv *env, jclass clazz, jint fd) {
    (void) env;
    (void) clazz;
    if (fd < 0) {
        return 0;
    }
    struct v4l2_requestbuffers req;
    memset(&req, 0, sizeof(req));
    req.count = 4;
    req.type = V4L2_BUF_TYPE_VIDEO_OUTPUT;
    req.memory = V4L2_MEMORY_MMAP;
    if (ioctl(fd, VIDIOC_REQBUFS, &req) != 0 || req.count == 0) {
        LOGW("VIDIOC_REQBUFS 失败: errno=%d count=%u", errno, req.count);
        return 0;
    }
    struct openwsa_v4l2_mmap *ctx =
            (struct openwsa_v4l2_mmap *) calloc(1, sizeof(struct openwsa_v4l2_mmap));
    if (ctx == NULL) {
        return 0;
    }
    unsigned int limit = req.count > OPENWSA_V4L2_MAX_BUFS ? OPENWSA_V4L2_MAX_BUFS : req.count;
    for (unsigned int i = 0; i < limit; i++) {
        struct v4l2_buffer buf;
        memset(&buf, 0, sizeof(buf));
        buf.type = V4L2_BUF_TYPE_VIDEO_OUTPUT;
        buf.memory = V4L2_MEMORY_MMAP;
        buf.index = i;
        if (ioctl(fd, VIDIOC_QUERYBUF, &buf) != 0 || buf.length == 0) {
            LOGW("VIDIOC_QUERYBUF index=%u 失败: errno=%d", i, errno);
            continue;
        }
        void *ptr = mmap(NULL, buf.length, PROT_READ | PROT_WRITE, MAP_SHARED, fd,
                         (off_t) buf.m.offset);
        if (ptr == MAP_FAILED) {
            LOGW("v4l2 mmap index=%u len=%u 失败: errno=%d", i, buf.length, errno);
            continue;
        }
        ctx->ptrs[ctx->count] = ptr;
        ctx->lens[ctx->count] = buf.length;
        ctx->count++;
    }
    if (ctx->count == 0) {
        free(ctx);
        return 0;
    }
    LOGW("v4l2 已映射 %d 个共享 buffer (fd=%d)", ctx->count, fd);
    return (jlong) (intptr_t) ctx;
}

JNIEXPORT void JNICALL
Java_org_openwsa_agent_V4l2Sink_nativeUnmapBuffers(JNIEnv *env, jclass clazz, jlong handle) {
    (void) env;
    (void) clazz;
    if (handle == 0) {
        return;
    }
    struct openwsa_v4l2_mmap *ctx = (struct openwsa_v4l2_mmap *) (intptr_t) handle;
    for (int i = 0; i < ctx->count; i++) {
        if (ctx->ptrs[i] != NULL && ctx->lens[i] > 0) {
            munmap(ctx->ptrs[i], ctx->lens[i]);
        }
    }
    free(ctx);
}

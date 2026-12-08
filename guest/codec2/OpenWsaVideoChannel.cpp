/*
 * Copyright 2026 The OpenWSA Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

// 客机侧的 vsock 5002 客户端。只做三件事：连上宿主的解码管道、按协议收发
// NDJSON 头与裸载荷、把应答里的字段解析出来。协议定义在
// docs/design/guest-agent.md 3.2，宿主实现是 crates/launcher/src/vm/video.rs
// 与 video_ffmpeg.rs；两边字段名必须一致。

#define LOG_TAG "OpenWsaVideoChannel"

#include <log/log.h>

#include <errno.h>
#include <poll.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#include <algorithm>
#include <cstdio>
#include <cstdlib>

#include "OpenWsaVideoChannel.h"

// AF_VSOCK 在 bionic 的 <sys/socket.h> 里未必可见；Linux 固定为 40。
#ifndef AF_VSOCK
#define AF_VSOCK 40
#endif
#ifndef VMADDR_CID_HOST
#define VMADDR_CID_HOST 2
#endif

namespace android {
namespace {

// 宿主 vsock 端口：控制 5000、数据 5001、视频 5002。
constexpr unsigned int kVideoPort = 5002;
// 单条应答行与单个二进制载荷的上限。1080p 的 NV12 约 3 MiB，4K 约 12 MiB。
constexpr size_t kMaxLineBytes = 64 * 1024;
constexpr size_t kMaxPayloadBytes = 64 * 1024 * 1024;
// 一次读/写调用最多等多久。宿主的 VIDEO_POLL 自己最多等 200 ms，5 秒足够。
constexpr int kIoTimeoutMs = 5000;

// struct sockaddr_vm 的最小布局；手工展开，免得依赖 NDK 头文件版本。
struct SockaddrVm {
    sa_family_t family;
    unsigned short reserved1;
    unsigned int port;
    unsigned int cid;
    unsigned char zero[sizeof(struct sockaddr) - sizeof(sa_family_t) - sizeof(unsigned short) -
                       sizeof(unsigned int) - sizeof(unsigned int)];
};

void sleepMs(int ms) {
    usleep(static_cast<useconds_t>(ms) * 1000);
}

// 以下三个解析器只处理宿主自己写出来的 JSON：没有嵌套对象，字符串是转义过的
// 双引号串。找不到字段时保持调用方给的默认值。
bool findValue(const std::string& json, const char* key, size_t* pos) {
    const std::string needle = std::string("\"") + key + "\"";
    size_t at = json.find(needle);
    if (at == std::string::npos) {
        return false;
    }
    at = json.find(':', at + needle.size());
    if (at == std::string::npos) {
        return false;
    }
    at += 1;
    while (at < json.size() && (json[at] == ' ' || json[at] == '\t')) {
        ++at;
    }
    *pos = at;
    return true;
}

bool jsonBool(const std::string& json, const char* key, bool* value) {
    size_t pos = 0;
    if (!findValue(json, key, &pos)) {
        return false;
    }
    if (json.compare(pos, 4, "true") == 0) {
        *value = true;
        return true;
    }
    if (json.compare(pos, 5, "false") == 0) {
        *value = false;
        return true;
    }
    return false;
}

bool jsonInt(const std::string& json, const char* key, int64_t* value) {
    size_t pos = 0;
    if (!findValue(json, key, &pos)) {
        return false;
    }
    char* end = nullptr;
    const long long parsed = strtoll(json.c_str() + pos, &end, 10);
    if (end == json.c_str() + pos) {
        return false;
    }
    *value = static_cast<int64_t>(parsed);
    return true;
}

std::string jsonString(const std::string& json, const char* key) {
    size_t pos = 0;
    if (!findValue(json, key, &pos) || pos >= json.size() || json[pos] != '"') {
        return std::string();
    }
    std::string out;
    for (++pos; pos < json.size(); ++pos) {
        const char c = json[pos];
        if (c == '\\' && pos + 1 < json.size()) {
            const char next = json[++pos];
            switch (next) {
                case 'n': out.push_back('\n'); break;
                case 'r': out.push_back('\r'); break;
                case 't': out.push_back('\t'); break;
                case 'u': pos += 4; out.push_back('?'); break;
                default: out.push_back(next); break;
            }
            continue;
        }
        if (c == '"') {
            return out;
        }
        out.push_back(c);
    }
    return out;
}

// 宿主返回 {"ok":false,"error":"..."} 时把 error 转成可读字符串。
std::string errorOf(const std::string& line) {
    std::string error = jsonString(line, "error");
    return error.empty() ? line : error;
}

}  // namespace

OpenWsaVideoChannel::OpenWsaVideoChannel() = default;

OpenWsaVideoChannel::~OpenWsaVideoChannel() {
    close();
}

bool OpenWsaVideoChannel::connect(int timeoutMs) {
    close();
    // vsock 的 connect 到没有监听者的端口会立刻返回 ECONNREFUSED；宿主解码桥在
    // `openwsa run` 启动时就建好管道服务端，正常情况下第一次就能连上。启动早期
    // 可能还没就绪，因此在这段时间里小步重试，而不是让第一家应用解码失败。
    const int64_t deadlineMs = timeoutMs;
    int waited = 0;
    while (true) {
        const int fd = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if (fd < 0) {
            ALOGE("socket(AF_VSOCK) failed: %s", strerror(errno));
            return false;
        }
        SockaddrVm addr;
        memset(&addr, 0, sizeof(addr));
        addr.family = AF_VSOCK;
        addr.port = kVideoPort;
        addr.cid = VMADDR_CID_HOST;
        if (::connect(fd, reinterpret_cast<struct sockaddr*>(&addr), sizeof(addr)) == 0) {
            mFd = fd;
            mIn.clear();
            ALOGI("connected to host vsock %u", kVideoPort);
            return true;
        }
        const int err = errno;
        ::close(fd);
        if (err != ECONNREFUSED && err != ENODEV && err != ETIMEDOUT) {
            ALOGE("connect(AF_VSOCK, %u) failed: %s", kVideoPort, strerror(err));
            return false;
        }
        if (waited >= deadlineMs) {
            ALOGW("host vsock %u not accepting connections after %d ms: %s", kVideoPort, waited,
                  strerror(err));
            return false;
        }
        sleepMs(50);
        waited += 50;
    }
}

void OpenWsaVideoChannel::close() {
    if (mFd >= 0) {
        // 尽力告诉宿主释放解码器；VIDEO_CLOSE 的应答不改变本地状态。
        const char kClose[] = "{\"op\":\"VIDEO_CLOSE\"}\n";
        (void)::write(mFd, kClose, sizeof(kClose) - 1);
        ::close(mFd);
        mFd = -1;
    }
    mIn.clear();
}

bool OpenWsaVideoChannel::writeAll(const char* data, size_t size) {
    size_t written = 0;
    while (written < size) {
        const ssize_t n = ::write(mFd, data + written, size - written);
        if (n > 0) {
            written += static_cast<size_t>(n);
            continue;
        }
        if (n < 0 && errno == EINTR) {
            continue;
        }
        if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            struct pollfd pfd = {mFd, POLLOUT, 0};
            const int rc = ::poll(&pfd, 1, kIoTimeoutMs);
            if (rc > 0) {
                continue;
            }
        }
        ALOGE("write to host failed at %zu/%zu: %s", written, size, strerror(errno));
        return false;
    }
    return true;
}

bool OpenWsaVideoChannel::readFromSocket(char* data, size_t size, int timeoutMs) {
    size_t got = 0;
    while (got < size) {
        struct pollfd pfd = {mFd, POLLIN, 0};
        int rc;
        do {
            rc = ::poll(&pfd, 1, timeoutMs);
        } while (rc < 0 && errno == EINTR);
        if (rc == 0) {
            ALOGE("timed out reading %zu bytes from host", size - got);
            return false;
        }
        if (rc < 0) {
            ALOGE("poll on host channel failed: %s", strerror(errno));
            return false;
        }
        const ssize_t n = ::read(mFd, data + got, size - got);
        if (n > 0) {
            got += static_cast<size_t>(n);
            continue;
        }
        if (n < 0 && errno == EINTR) {
            continue;
        }
        ALOGE("read from host failed at %zu/%zu: %s", got, size,
              n == 0 ? "eof" : strerror(errno));
        return false;
    }
    return true;
}

bool OpenWsaVideoChannel::readLine(std::string* line) {
    while (true) {
        const size_t newline = mIn.find('\n');
        if (newline != std::string::npos) {
            *line = mIn.substr(0, newline);
            mIn.erase(0, newline + 1);
            if (!line->empty() && line->back() == '\r') {
                line->pop_back();
            }
            return true;
        }
        if (mIn.size() > kMaxLineBytes) {
            ALOGE("response line exceeds %zu bytes", kMaxLineBytes);
            return false;
        }
        struct pollfd pfd = {mFd, POLLIN, 0};
        int rc;
        do {
            rc = ::poll(&pfd, 1, kIoTimeoutMs);
        } while (rc < 0 && errno == EINTR);
        if (rc == 0) {
            ALOGE("timed out waiting for a response line");
            return false;
        }
        if (rc < 0) {
            ALOGE("poll on host channel failed: %s", strerror(errno));
            return false;
        }
        char buffer[4096];
        const ssize_t n = ::read(mFd, buffer, sizeof(buffer));
        if (n > 0) {
            mIn.append(buffer, static_cast<size_t>(n));
            continue;
        }
        if (n < 0 && errno == EINTR) {
            continue;
        }
        ALOGE("host channel closed while reading a response line");
        return false;
    }
}

bool OpenWsaVideoChannel::readExact(char* data, size_t size) {
    size_t done = 0;
    if (!mIn.empty()) {
        const size_t take = std::min(size, mIn.size());
        memcpy(data, mIn.data(), take);
        mIn.erase(0, take);
        done = take;
    }
    if (done == size) {
        return true;
    }
    return readFromSocket(data + done, size - done, kIoTimeoutMs);
}

bool OpenWsaVideoChannel::configure(const char* codec, uint32_t width, uint32_t height,
                                    uint32_t inputDelay, bool* hardware, std::string* backend,
                                    OpenWsaCodecTuning* tuning, std::string* error) {
    char request[320];
    snprintf(request, sizeof(request),
             "{\"op\":\"VIDEO_CONFIGURE\",\"codec\":\"%s\",\"width\":%u,\"height\":%u,"
             "\"input_delay\":%u}\n",
             codec, width, height, inputDelay);
    if (!writeAll(request, strlen(request))) {
        *error = "写 VIDEO_CONFIGURE 失败";
        return false;
    }
    std::string line;
    if (!readLine(&line)) {
        *error = "读 VIDEO_CONFIGURE 应答失败";
        return false;
    }
    bool ok = false;
    if (!jsonBool(line, "ok", &ok) || !ok) {
        *error = errorOf(line);
        return false;
    }
    if (hardware != nullptr) {
        jsonBool(line, "hardware", hardware);
    }
    if (backend != nullptr) {
        *backend = jsonString(line, "backend");
    }
    if (tuning != nullptr) {
        int64_t val = -1;
        if (jsonInt(line, "input_delay", &val)) {
            tuning->inputDelay = static_cast<int>(val);
        }
        if (jsonInt(line, "poll_wait_ms", &val)) {
            tuning->pollWaitMs = static_cast<int>(val);
        }
        if (jsonInt(line, "poll_attempts", &val)) {
            tuning->pollAttempts = static_cast<int>(val);
        }
        if (jsonInt(line, "submit_retries", &val)) {
            tuning->submitRetries = static_cast<int>(val);
        }
        if (jsonInt(line, "drain_poll_wait_ms", &val)) {
            tuning->drainPollWaitMs = static_cast<int>(val);
        }
    }
    return true;
}

bool OpenWsaVideoChannel::submit(const uint8_t* data, size_t size, int64_t ptsUs, bool key,
                                 uint32_t width, uint32_t height, bool* retryable,
                                 std::string* error) {
    *retryable = false;
    // width/height 只是提示：vp9/av1 的宿主解码器必须知道分辨率才能起 rawvideo
    // 读线程，0×0 表示“等码流里的头”。AVC/HEVC 的宿主仍以 SPS 为准；老版本宿主
    // 忽略这两个字段（JSON 解析按 key 取值，多出来的键不影响）。
    char header[224];
    snprintf(header, sizeof(header),
             "{\"op\":\"VIDEO_SUBMIT\",\"size\":%zu,\"pts_us\":%lld,\"width\":%u,"
             "\"height\":%u,\"key\":%d}\n",
             size, static_cast<long long>(ptsUs), width, height, key ? 1 : 0);
    if (!writeAll(header, strlen(header)) ||
        !writeAll(reinterpret_cast<const char*>(data), size)) {
        *error = "写 VIDEO_SUBMIT 失败";
        return false;
    }
    std::string line;
    if (!readLine(&line)) {
        *error = "读 VIDEO_SUBMIT 应答失败";
        return false;
    }
    bool ok = false;
    if (jsonBool(line, "ok", &ok) && ok) {
        return true;
    }
    *error = errorOf(line);
    if (*error == "busy") {
        *retryable = true;
    }
    return false;
}

int OpenWsaVideoChannel::poll(int waitMs, OpenWsaFrame* frame, std::string* error) {
    char request[96];
    if (waitMs < 0) {
        waitMs = 0;
    }
    if (waitMs > 200) {
        waitMs = 200;
    }
    snprintf(request, sizeof(request), "{\"op\":\"VIDEO_POLL\",\"wait_ms\":%d}\n", waitMs);
    if (!writeAll(request, strlen(request))) {
        *error = "写 VIDEO_POLL 失败";
        return -1;
    }
    std::string line;
    if (!readLine(&line)) {
        *error = "读 VIDEO_POLL 应答失败";
        return -1;
    }
    bool ok = false;
    if (!jsonBool(line, "ok", &ok) || !ok) {
        *error = errorOf(line);
        return -1;
    }
    int64_t bytes = 0;
    if (!jsonInt(line, "bytes", &bytes) || bytes < 0) {
        *error = "VIDEO_POLL 应答缺 bytes";
        return -1;
    }
    if (bytes == 0) {
        return 0;
    }
    if (static_cast<size_t>(bytes) > kMaxPayloadBytes) {
        *error = "VIDEO_POLL 载荷过大";
        return -1;
    }
    int64_t width = 0;
    int64_t height = 0;
    int64_t stride = 0;
    int64_t pts = 0;
    jsonInt(line, "width", &width);
    jsonInt(line, "height", &height);
    jsonInt(line, "stride", &stride);
    jsonInt(line, "pts_us", &pts);
    if (width <= 0 || height <= 0 || stride < width) {
        *error = "VIDEO_POLL 帧参数非法";
        return -1;
    }
    const size_t need = static_cast<size_t>(stride) * static_cast<size_t>(height) * 3 / 2;
    if (need > static_cast<size_t>(bytes)) {
        *error = "VIDEO_POLL 帧尺寸与载荷不符";
        return -1;
    }
    frame->ptsUs = pts;
    frame->width = static_cast<uint32_t>(width);
    frame->height = static_cast<uint32_t>(height);
    frame->stride = static_cast<uint32_t>(stride);
    frame->data.resize(static_cast<size_t>(bytes));
    if (!readExact(reinterpret_cast<char*>(frame->data.data()), frame->data.size())) {
        *error = "读 VIDEO_POLL 载荷失败";
        return -1;
    }
    return 1;
}

bool OpenWsaVideoChannel::flush(std::string* error) {
    const char request[] = "{\"op\":\"VIDEO_FLUSH\"}\n";
    if (!writeAll(request, sizeof(request) - 1)) {
        *error = "写 VIDEO_FLUSH 失败";
        return false;
    }
    std::string line;
    if (!readLine(&line)) {
        *error = "读 VIDEO_FLUSH 应答失败";
        return false;
    }
    bool ok = false;
    if (!jsonBool(line, "ok", &ok) || !ok) {
        *error = errorOf(line);
        return false;
    }
    return true;
}

bool OpenWsaVideoChannel::drain(std::string* error) {
    const char request[] = "{\"op\":\"VIDEO_DRAIN\"}\n";
    if (!writeAll(request, sizeof(request) - 1)) {
        *error = "写 VIDEO_DRAIN 失败";
        return false;
    }
    std::string line;
    if (!readLine(&line)) {
        *error = "读 VIDEO_DRAIN 应答失败";
        return false;
    }
    bool ok = false;
    if (!jsonBool(line, "ok", &ok) || !ok) {
        *error = errorOf(line);
        return false;
    }
    return true;
}

std::string OpenWsaVideoChannel::stats() {
    if (mFd < 0) {
        return std::string();
    }
    const char request[] = "{\"op\":\"VIDEO_STATS\"}\n";
    if (!writeAll(request, sizeof(request) - 1)) {
        return std::string();
    }
    std::string line;
    if (!readLine(&line)) {
        return std::string();
    }
    return line;
}

}  // namespace android

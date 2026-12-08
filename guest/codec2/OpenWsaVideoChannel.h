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

#ifndef OPENWSA_VIDEO_CHANNEL_H_
#define OPENWSA_VIDEO_CHANNEL_H_

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace android {

/**
 * 一帧宿主解出的 NV12 画面。
 *
 * 载荷布局固定为亮度平面在前、色度半平面紧随其后：亮度占
 * `stride * height` 字节，色度占 `stride * ((height + 1) / 2)` 字节。
 * 宿主给出的 `height` 是显示高度（1080p 就是 1080），`stride` 可能大于
 * 画面宽度（硬件解码器按 16/32 对齐）。
 */
struct OpenWsaFrame {
    int64_t ptsUs = 0;
    uint32_t width = 0;
    uint32_t height = 0;
    uint32_t stride = 0;
    std::vector<uint8_t> data;
};

/**
 * 可由宿主 VIDEO_CONFIGURE 应答或系统属性覆盖的运行时调优参数；负值表示未覆盖，
 * 组件沿用编译期默认值。
 */
struct OpenWsaCodecTuning {
    int inputDelay = -1;
    int pollWaitMs = -1;
    int pollAttempts = -1;
    int submitRetries = -1;
    int drainPollWaitMs = -1;
};

/**
 * vsock 5002 的客机客户端（协议见 docs/design/guest-agent.md 3.2）。
 *
 * 一个 Codec2 组件实例一条连接：客机发起，一行 NDJSON 请求/应答，帧与
 * 访问单元作为请求或应答之后的裸载荷。所有调用都在调用线程上同步完成；
 * 连接断开后不自动重连，组件下一次 start 时重新建立。
 *
 * 套接字保持阻塞态，读操作用 poll() 限时；这与宿主“请求-应答”的形状一致：
 * 每次请求之后宿主必然会回一行，只有在宿主进程消失时才会等满超时。
 */
class OpenWsaVideoChannel {
public:
    OpenWsaVideoChannel();
    ~OpenWsaVideoChannel();

    OpenWsaVideoChannel(const OpenWsaVideoChannel&) = delete;
    OpenWsaVideoChannel& operator=(const OpenWsaVideoChannel&) = delete;

    /** 连接宿主 vsock 5002；`timeoutMs` 只限制握手，连接由客机发起。 */
    bool connect(int timeoutMs = 2000);
    void close();
    bool connected() const { return mFd >= 0; }

    /** VIDEO_CONFIGURE；失败时 `error` 带宿主返回的原因。 */
    bool configure(const char* codec, uint32_t width, uint32_t height, uint32_t inputDelay,
                   bool* hardware, std::string* backend, OpenWsaCodecTuning* tuning,
                   std::string* error);

    /**
     * VIDEO_SUBMIT。宿主输入队列满时返回 false 并置 `retryable`：
     * 调用方应稍后重送同一访问单元，不能跳帧。
     *
     * `width`/`height` 是当前 picture-size 的尺寸提示：宿主 vp9/av1 要靠它起
     * rawvideo 读线程，传 0×0 表示“还不知道，等码流里的头自行解析”。宿主老版本
     * 会忽略这两个字段，所以加字段保持向后兼容。
     */
    bool submit(const uint8_t* data, size_t size, int64_t ptsUs, bool key, uint32_t width,
                uint32_t height, bool* retryable, std::string* error);

    /**
     * VIDEO_POLL。返回 1 表示 `frame` 有效，0 表示 `waitMs` 内没有帧，
     * -1 表示通道错误。
     */
    int poll(int waitMs, OpenWsaFrame* frame, std::string* error);

    bool flush(std::string* error);
    bool drain(std::string* error);

    /** VIDEO_STATS 的原始应答，只在调试日志里用；失败返回空串。 */
    std::string stats();

private:
    bool writeAll(const char* data, size_t size);
    bool readLine(std::string* line);
    bool readExact(char* data, size_t size);
    bool readFromSocket(char* data, size_t size, int timeoutMs);

    int mFd = -1;
    // readLine 会多读，落在载荷前面的字节留在这里给 readExact 消费。
    std::string mIn;
};

}  // namespace android

#endif  // OPENWSA_VIDEO_CHANNEL_H_

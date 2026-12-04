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

#ifndef OPENWSA_AVC_DECODER_H_
#define OPENWSA_AVC_DECODER_H_

#include <deque>
#include <memory>
#include <string>
#include <vector>

#include <SimpleC2Component.h>
#include <util/C2InterfaceHelper.h>

#include "OpenWsaVideoChannel.h"

namespace android {

/**
 * c2.openwsa.avc.decoder：把 H.264 访问单元经 vsock 5002 交给宿主解码，
 * 再把宿主解出的 NV12 帧拷进 Codec2 的 GraphicBlock。
 *
 * 见 docs/adr/0023-guest-codec2-vsock-host-decode.md 与
 * docs/design/guest-agent.md 3.2。组件本身不做解码：宿主建不出解码器
 * （没有 ffmpeg、也没有可用的 Media Foundation MFT）时 onInit 返回
 * C2_NOT_FOUND，MediaCodec 的候选列表由应用逐个尝试，系统软解仍是兜底。
 */
class OpenWsaAvcDec : public SimpleC2Component {
public:
    class IntfImpl;

    OpenWsaAvcDec(const char* name, c2_node_id_t id, const std::shared_ptr<IntfImpl>& intfImpl);
    OpenWsaAvcDec(const char* name, c2_node_id_t id,
                  const std::shared_ptr<C2ReflectorHelper>& helper);
    ~OpenWsaAvcDec() override;

    // 来自 SimpleC2Component
    c2_status_t onInit() override;
    c2_status_t onStop() override;
    void onReset() override;
    void onRelease() override;
    c2_status_t onFlush_sm() override;
    void process(const std::unique_ptr<C2Work>& work,
                 const std::shared_ptr<C2BlockPool>& pool) override;
    c2_status_t drain(uint32_t drainMode, const std::shared_ptr<C2BlockPool>& pool) override;

private:
    struct Pending {
        uint64_t frameIndex;
        int64_t ptsUs;
    };

    // 把一帧解出的 NV12 交给 mPending 里最早的工作项。`current` 是本次 process()
    // 正在处理、尚未回到待完成表里的工作项；命中它时直接填它，否则用 finish()
    // 完成一个更早的工作项。返回 false 表示这一帧没能交付（掉帧或取块失败）。
    bool deliverFrame(const OpenWsaFrame& frame, const std::shared_ptr<C2BlockPool>& pool,
                      const std::unique_ptr<C2Work>& current);
    // 取一个 GraphicBlock 并把 NV12 拷进去；失败返回空指针。
    std::shared_ptr<C2GraphicBlock> fillOutputBlock(const std::shared_ptr<C2BlockPool>& pool,
                                                    const OpenWsaFrame& frame);
    // drain 之后把宿主缓存的帧全部取回；剩余 pending 以空输出收尾。
    void drainHost(const std::shared_ptr<C2BlockPool>& pool,
                   const std::unique_ptr<C2Work>& current);
    void failChannel(const std::string& error);
    void completeEmpty(const std::unique_ptr<C2Work>& work, uint32_t flags);

    std::shared_ptr<IntfImpl> mIntf;
    std::unique_ptr<OpenWsaVideoChannel> mChannel;
    std::deque<Pending> mPending;
    // Codec2 把 CSD（SPS/PPS）作为单独的工作项送进来，宿主解码器需要它和第一个
    // 访问单元在同一个流里；这里先攒着，附到第一帧前面一起发，避免多一次
    // VIDEO_SUBMIT 把宿主的时间戳队列顶偏。
    std::vector<uint8_t> mCsd;
    uint64_t mFramesDelivered = 0;
    bool mHardware = false;
    std::string mBackend;
    bool mSignalledError = false;
    bool mSignalledOutputEos = false;

    C2_DO_NOT_COPY(OpenWsaAvcDec);
};

}  // namespace android

#endif  // OPENWSA_AVC_DECODER_H_

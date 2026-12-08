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

#ifndef OPENWSA_VIDEO_DECODER_H_
#define OPENWSA_VIDEO_DECODER_H_

#include <deque>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include <SimpleC2Component.h>
#include <util/C2InterfaceHelper.h>

#include "OpenWsaBitstreamNormalizer.h"
#include "OpenWsaVideoChannel.h"

namespace android {

/**
 * CSD（`C2FrameData::FLAG_CODEC_CONFIG` 工作项）的处理策略。
 *
 * Codec2 会把 SPS/PPS 一类的配置作为独立工作项单独送进来。宿主解码器的输入队列
 * 是“一次 submit 排一个 pts”，所以 CSD 不能单独提交：那会让后续每个访问单元
 * 的时间戳整体错一位（见 `crates/launcher/src/vm/video_ffmpeg.rs`）。组件因此
 * 按编码各自处理，再附到第一个访问单元前面一起提交。
 */
enum class OpenWsaCsdPolicy {
    // AVC/HEVC：CSD 先归一化成 Annex-B（avcC/hvcC 记录会拆成 VPS/SPS/PPS），
    // 缓存后附到第一个访问单元前。
    kPrepend,
    // VP9：Codec2 也可能送 CSD（可选），宿主 ffmpeg 的 VP9 解码器不需要，直接丢弃。
    kDrop,
    // AV1：CSD 通常是 av1C（首字节 0x81），原样附到第一个访问单元前，由宿主剥掉
    // 4 字节 av1C 头后把其中的配置 OBU 拼进首个访问单元（ADR-0025）。
    kPrependRaw,
};

/**
 * 一个客机 Codec2 视频组件的静态描述。
 *
 * 四个 `.so`（AVC/HEVC/VP9/AV1）编同一份 `OpenWsaVideoDecoder.cpp`，由模块的
 * `-DOPENWSA_CODEC_*` 编译宏选中其中一个描述；组件名、MIME、协议 codec 串与
 * profile/level 声明都来自这里。
 */
struct OpenWsaCodecDesc {
    // Codec2 组件名，如 "c2.openwsa.avc.decoder"。
    const char* componentName;
    // 接口 MIME，如 MEDIA_MIMETYPE_VIDEO_AVC。
    const char* mime;
    // 协议 `VIDEO_CONFIGURE.codec` 字符串："avc"/"hevc"/"vp9"/"av1"。
    const char* protocolCodec;
    // C2StreamProfileLevelInfo::input 的默认 profile/level。默认值用接口自己的枚举：
    // C2ProfileLevelStruct 的构造函数只接受 C2Config::profile_t/level_t（uint32_t
    // 不会隐式转成枚举）。允许集合用 uint32_t，因为 C2F(...).oneOf() 会把字段的
    // 枚举类型归一到 underlying type。
    C2Config::profile_t defaultProfile;
    C2Config::level_t defaultLevel;
    // 接口允许的 profile/level 集合；只声明 8 位 profile（ADR-0025）。
    std::vector<uint32_t> profiles;
    std::vector<uint32_t> levels;
    OpenWsaCsdPolicy csdPolicy;
    // 输入封装：AVC/HEVC 可能是 avcC/hvcC CSD + 长度前缀 NAL（MP4），提交前要转
    // 成 Annex-B；VP9/AV1 不做归一化（AV1 的 av1C 由宿主剥头）。
    OpenWsaNalConfigKind nalConfig;
};

/**
 * c2.openwsa.{avc,hevc,vp9,av1}.decoder：把访问单元经 vsock 5002 交给宿主解码，
 * 再把宿主解出的 NV12 帧拷进 Codec2 的 GraphicBlock。
 *
 * 组件本身不做解码：宿主建不出解码器（没有 ffmpeg、也没有可用的 Media
 * Foundation MFT）时 onInit 返回 C2_NOT_FOUND，应用落到系统软解。协议见
 * docs/adr/0023-guest-codec2-vsock-host-decode.md、
 * docs/adr/0025-image-freeze-scope.md 与 docs/design/guest-agent.md 3.2。
 */
class OpenWsaVideoDecoder : public SimpleC2Component {
public:
    class IntfImpl;

    OpenWsaVideoDecoder(const char* name, c2_node_id_t id,
                        const std::shared_ptr<IntfImpl>& intfImpl);
    OpenWsaVideoDecoder(const char* name, c2_node_id_t id,
                        const std::shared_ptr<C2ReflectorHelper>& helper);
    ~OpenWsaVideoDecoder() override;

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

    // 把一帧解出的 NV12 交给 mPending 里与它时间戳对应的工作项（宿主按显示序交帧，
    // 工作项是解码序，B 帧码流两者不同）。`current` 是本次 process() 正在处理、
    // 尚未回到待完成表里的工作项；命中它时直接填它，否则用 finish() 完成一个
    // 更早（或更晚）的工作项。返回 false 表示这一帧没能交付（掉帧或取块失败）。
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
    // 按 CSD 策略处理一个 FLAG_CODEC_CONFIG 工作项（`data`/`size` 是映射后的输入）。
    void handleCodecConfig(const uint8_t* data, size_t size,
                           const std::unique_ptr<C2Work>& work);
    // 读当前 picture-size 作为 VIDEO_SUBMIT 的尺寸提示；仍是默认值就返回 0×0。
    void submitSizeHint(uint32_t* width, uint32_t* height);

    // 当前 .so 对应的编码描述（静态生命周期，由编译宏选中）。
    const OpenWsaCodecDesc& mCodec;
    std::shared_ptr<IntfImpl> mIntf;
    std::unique_ptr<OpenWsaVideoChannel> mChannel;
    // AVC/HEVC 的 avcC/hvcC CSD 与长度前缀访问单元归一化；其他编码不使用。
    OpenWsaBitstreamNormalizer mNormalizer;
    std::deque<Pending> mPending;
    // 按描述里的 CSD 策略缓存的配置数据，附到第一个访问单元前一起发。
    std::vector<uint8_t> mCsd;
    uint64_t mFramesDelivered = 0;
    int mPollWaitMs = 10;
    int mPollAttempts = 4;
    int mSubmitRetries = 20;
    int mDrainPollWaitMs = 50;
    bool mHardware = false;
    std::string mBackend;
    bool mSignalledError = false;
    bool mSignalledOutputEos = false;

    C2_DO_NOT_COPY(OpenWsaVideoDecoder);
};

// 每个 libcodec2_soft_openwsa_*dec.so 的 factory 薄壳用这两个函数构造组件/接口；
// 具体编码由编译宏在 OpenWsaVideoDecoder.cpp 里选中。
std::shared_ptr<C2Component> CreateOpenWsaVideoDecoderComponent(
        c2_node_id_t id, const std::shared_ptr<C2ReflectorHelper>& helper,
        const std::function<void(C2Component*)>& deleter);
std::shared_ptr<C2ComponentInterface> CreateOpenWsaVideoDecoderInterface(
        c2_node_id_t id, const std::shared_ptr<C2ReflectorHelper>& helper,
        const std::function<void(C2ComponentInterface*)>& deleter);

}  // namespace android

#endif  // OPENWSA_VIDEO_DECODER_H_

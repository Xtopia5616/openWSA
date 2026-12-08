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

// c2.openwsa.{avc,hevc,vp9,av1}.decoder 的通用实现。结构照搬 AOSP 的
// C2SoftAvcDec（同一个 SimpleC2Component 骨架），只把“解码”换成“把访问单元发给
// 宿主、把 NV12 帧收回来”。四个编码编同一份源码，由模块的编译宏选中一个
// OpenWsaCodecDesc；四个 .so 各自导出一份 CreateCodec2Factory（见
// OpenWsaVideoDecoderFactory.cpp）。
//
// 输出缓冲用 YV12 取块（与 AOSP 软解一致），因为宿主只回 NV12：亮度逐行拷，
// 色度把交织的 UV 拆到 U/V 两个平面。声明给框架的仍是灵活的 YCBCR_420_888。
// 只声明 8 位 profile（HEVC Main、VP9 Profile 0、AV1 Main 8-bit），10 位内容
// 交给系统软解（ADR-0025）。

#define LOG_TAG "OpenWsaVideoDecoder"

#include <log/log.h>

#include <system/graphics.h>

#include <C2Config.h>
#include <C2Debug.h>
#include <C2PlatformSupport.h>
#include <SimpleC2Interface.h>
#include <media/stagefright/foundation/MediaDefs.h>

#include <algorithm>
#include <cstddef>
#include <cstdlib>
#include <cstring>
#include <sys/system_properties.h>
#include <unistd.h>
#include <vector>

#include "OpenWsaVideoDecoder.h"
#include "OpenWsaVideoChannel.h"

// 每个模块恰好定义一个 OPENWSA_CODEC_* 宏；多定义或都不定义都编不过，
// 免得某个 .so 悄悄变成别的编码。
#if ((defined(OPENWSA_CODEC_AVC) ? 1 : 0) + (defined(OPENWSA_CODEC_HEVC) ? 1 : 0) + \
     (defined(OPENWSA_CODEC_VP9) ? 1 : 0) + (defined(OPENWSA_CODEC_AV1) ? 1 : 0)) != 1
#error "Exactly one of OPENWSA_CODEC_AVC/HEVC/VP9/AV1 must be defined"
#endif

namespace android {

namespace {
constexpr size_t kMinInputBufferSize = 2 * 1024 * 1024;
constexpr uint32_t kDefaultOutputDelay = 0;
constexpr uint32_t kDefaultInputDelay = 8;
constexpr uint32_t kMaxInputDelay = 16;
constexpr uint32_t kMaxOutputDelay = 34;
constexpr uint32_t kMaxDimension = 4096;
constexpr uint32_t kDefaultWidth = 1920;
constexpr uint32_t kDefaultHeight = 1080;
// Codec2 在 configure 对齐 picture-size 之前用的占位值；这个尺寸不是真实分辨率，
// 不能当尺寸提示发给宿主（2026-12-05 的 frames=0 就是宿主按 320×240 切 1080p 帧）。
constexpr uint32_t kPlaceholderWidth = 320;
constexpr uint32_t kPlaceholderHeight = 240;

inline uint32_t align128(uint32_t value) {
    return (value + 127u) & ~127u;
}

int readIntProp(const char* name, int minVal, int maxVal, int fallback) {
    char buf[PROP_VALUE_MAX] = {};
    const int len = __system_property_get(name, buf);
    if (len <= 0) {
        return fallback;
    }
    char* end = nullptr;
    const long parsed = std::strtol(buf, &end, 10);
    if (end == buf || *end != '\0') {
        return fallback;
    }
    return std::clamp(static_cast<int>(parsed), minVal, maxVal);
}

bool hasIntProp(const char* name) {
    char buf[PROP_VALUE_MAX] = {};
    return __system_property_get(name, buf) > 0;
}

#if defined(OPENWSA_CODEC_AVC)
const OpenWsaCodecDesc kCurrentCodec = {
        "c2.openwsa.avc.decoder",
        MEDIA_MIMETYPE_VIDEO_AVC,
        "avc",
        C2Config::PROFILE_AVC_CONSTRAINED_BASELINE,
        C2Config::LEVEL_AVC_5_2,
        {C2Config::PROFILE_AVC_CONSTRAINED_BASELINE,
         C2Config::PROFILE_AVC_BASELINE,
         C2Config::PROFILE_AVC_MAIN,
         C2Config::PROFILE_AVC_CONSTRAINED_HIGH,
         C2Config::PROFILE_AVC_PROGRESSIVE_HIGH,
         C2Config::PROFILE_AVC_HIGH},
        {C2Config::LEVEL_AVC_1,
         C2Config::LEVEL_AVC_1B,
         C2Config::LEVEL_AVC_1_1,
         C2Config::LEVEL_AVC_1_2,
         C2Config::LEVEL_AVC_1_3,
         C2Config::LEVEL_AVC_2,
         C2Config::LEVEL_AVC_2_1,
         C2Config::LEVEL_AVC_2_2,
         C2Config::LEVEL_AVC_3,
         C2Config::LEVEL_AVC_3_1,
         C2Config::LEVEL_AVC_3_2,
         C2Config::LEVEL_AVC_4,
         C2Config::LEVEL_AVC_4_1,
         C2Config::LEVEL_AVC_4_2,
         C2Config::LEVEL_AVC_5,
         C2Config::LEVEL_AVC_5_1,
         C2Config::LEVEL_AVC_5_2},
        OpenWsaCsdPolicy::kPrepend,
        OpenWsaNalConfigKind::kAvcC,
};
#elif defined(OPENWSA_CODEC_HEVC)
// 只声明 HEVC Main（8 位）。Main Still Picture 也是 8 位，但宿主 ffmpeg 的
// 流式解码路径不针对它做特别处理，按 ADR-0025 的口径只声明 Main。
const OpenWsaCodecDesc kCurrentCodec = {
        "c2.openwsa.hevc.decoder",
        MEDIA_MIMETYPE_VIDEO_HEVC,
        "hevc",
        C2Config::PROFILE_HEVC_MAIN,
        C2Config::LEVEL_HEVC_MAIN_5_1,
        {C2Config::PROFILE_HEVC_MAIN},
        {C2Config::LEVEL_HEVC_MAIN_1,
         C2Config::LEVEL_HEVC_MAIN_2,
         C2Config::LEVEL_HEVC_MAIN_2_1,
         C2Config::LEVEL_HEVC_MAIN_3,
         C2Config::LEVEL_HEVC_MAIN_3_1,
         C2Config::LEVEL_HEVC_MAIN_4,
         C2Config::LEVEL_HEVC_MAIN_4_1,
         C2Config::LEVEL_HEVC_MAIN_5,
         C2Config::LEVEL_HEVC_MAIN_5_1,
         C2Config::LEVEL_HEVC_MAIN_5_2,
         C2Config::LEVEL_HEVC_HIGH_4,
         C2Config::LEVEL_HEVC_HIGH_4_1,
         C2Config::LEVEL_HEVC_HIGH_5,
         C2Config::LEVEL_HEVC_HIGH_5_1,
         C2Config::LEVEL_HEVC_HIGH_5_2},
        OpenWsaCsdPolicy::kPrepend,
        OpenWsaNalConfigKind::kHvcC,
};
#elif defined(OPENWSA_CODEC_VP9)
// 只声明 VP9 Profile 0（4:2:0 8 位）。CSD 对宿主 ffmpeg 无用，直接丢弃。
const OpenWsaCodecDesc kCurrentCodec = {
        "c2.openwsa.vp9.decoder",
        MEDIA_MIMETYPE_VIDEO_VP9,
        "vp9",
        C2Config::PROFILE_VP9_0,
        C2Config::LEVEL_VP9_5,
        {C2Config::PROFILE_VP9_0},
        {C2Config::LEVEL_VP9_1,
         C2Config::LEVEL_VP9_1_1,
         C2Config::LEVEL_VP9_2,
         C2Config::LEVEL_VP9_2_1,
         C2Config::LEVEL_VP9_3,
         C2Config::LEVEL_VP9_3_1,
         C2Config::LEVEL_VP9_4,
         C2Config::LEVEL_VP9_4_1,
         C2Config::LEVEL_VP9_5},
        OpenWsaCsdPolicy::kDrop,
        OpenWsaNalConfigKind::kNone,
};
#elif defined(OPENWSA_CODEC_AV1)
// 只声明 AV1 Main（Profile 0，8 位）。CSD 通常是 av1C（首字节 0x81），原样附到
// 第一个访问单元前，由宿主剥掉 4 字节头。默认 level 与 AOSP 的 gav1/dav1d 组件
// 一致（LEVEL_AV1_2_1）；实际按码流判断，组件只做能力声明。
const OpenWsaCodecDesc kCurrentCodec = {
        "c2.openwsa.av1.decoder",
        MEDIA_MIMETYPE_VIDEO_AV1,
        "av1",
        C2Config::PROFILE_AV1_0,
        C2Config::LEVEL_AV1_2_1,
        {C2Config::PROFILE_AV1_0},
        {C2Config::LEVEL_AV1_2,
         C2Config::LEVEL_AV1_2_1,
         C2Config::LEVEL_AV1_2_2,
         C2Config::LEVEL_AV1_2_3,
         C2Config::LEVEL_AV1_3,
         C2Config::LEVEL_AV1_3_1,
         C2Config::LEVEL_AV1_3_2,
         C2Config::LEVEL_AV1_3_3,
         C2Config::LEVEL_AV1_4,
         C2Config::LEVEL_AV1_4_1,
         C2Config::LEVEL_AV1_4_2,
         C2Config::LEVEL_AV1_4_3,
         C2Config::LEVEL_AV1_5,
         C2Config::LEVEL_AV1_5_1,
         C2Config::LEVEL_AV1_5_2,
         C2Config::LEVEL_AV1_5_3},
        OpenWsaCsdPolicy::kPrependRaw,
        OpenWsaNalConfigKind::kNone,
};
#endif

const OpenWsaCodecDesc& CurrentCodec() { return kCurrentCodec; }

}  // namespace

class OpenWsaVideoDecoder::IntfImpl : public SimpleInterface<void>::BaseParams {
public:
    explicit IntfImpl(const std::shared_ptr<C2ReflectorHelper>& helper,
                      const OpenWsaCodecDesc& codec)
        : SimpleInterface<void>::BaseParams(helper, codec.componentName,
                                            C2Component::KIND_DECODER,
                                            C2Component::DOMAIN_VIDEO, codec.mime) {
        noPrivateBuffers();
        noInputReferences();
        noOutputReferences();
        noTimeStretch();
        // 这里不能调 noInputLatency()：它把 C2_PARAMKEY_INPUT_DELAY 注册成 const 0
        // （SimpleC2Interface.cpp 的 noInputLatency），同一个类型后面再 DefineParam 一次
        // 会被忽略，框架查到的就永远是 0（b12 里声明 8 却没生效就是这个原因）。
        // 下面的 mInputDelay 才是唯一一份定义。

        // 输入槽位：框架按 `inputDelay + pipelineDelay + kSmoothnessFactor(4)` 申请输入缓冲
        // （CCodecBufferChannel::start），声明 0 时只有 4 个。宿主 ffmpeg 的 HEVC 解码器要
        // 攒够 5 个访问单元才吐第一帧（SPS 重排深度 + DPB），4 个槽位会在客机侧先把输入喂满：
        // 框架拿不到空闲输入缓冲、客机也不再 poll，双方互等，HEVC 只能回退软解（b12 实测）。
        // 报 8 之后框架申请 8 + 4 = 12 个槽位，输入可以跑在宿主前面。
        const uint32_t initialInputDelay = static_cast<uint32_t>(readIntProp(
                "debug.openwsa.video.input_delay", 0, static_cast<int>(kMaxInputDelay),
                static_cast<int>(kDefaultInputDelay)));
        addParameter(DefineParam(mInputDelay, C2_PARAMKEY_INPUT_DELAY)
                         .withDefault(new C2PortActualDelayTuning::input(initialInputDelay))
                         .withFields(
                                 {C2F(mInputDelay, value).inRange(0, kMaxInputDelay)})
                         .withSetter(Setter<decltype(*mInputDelay)>::StrictValueWithNoDeps)
                         .build());

        // 宿主按显示顺序回帧，组件也按提交顺序交付，因此输出延迟是 0。
        addParameter(DefineParam(mOutputDelay, C2_PARAMKEY_OUTPUT_DELAY)
                         .withDefault(new C2PortActualDelayTuning::output(kDefaultOutputDelay))
                         .withFields(
                                 {C2F(mOutputDelay, value).inRange(0, kMaxOutputDelay)})
                         .withSetter(Setter<decltype(*mOutputDelay)>::StrictValueWithNoDeps)
                         .build());

        addParameter(DefineParam(mAttrib, C2_PARAMKEY_COMPONENT_ATTRIBUTES)
                         .withConstValue(new C2ComponentAttributesSetting(
                                 C2Component::ATTRIB_IS_TEMPORAL))
                         .build());

        addParameter(DefineParam(mSize, C2_PARAMKEY_PICTURE_SIZE)
                         .withDefault(new C2StreamPictureSizeInfo::output(
                                 0u, kDefaultWidth, kDefaultHeight))
                         .withFields({
                                 C2F(mSize, width).inRange(2, kMaxDimension, 2),
                                 C2F(mSize, height).inRange(2, kMaxDimension, 2),
                         })
                         .withSetter(SizeSetter)
                         .build());

        addParameter(DefineParam(mMaxSize, C2_PARAMKEY_MAX_PICTURE_SIZE)
                         .withDefault(
                                 new C2StreamMaxPictureSizeTuning::output(0u, kMaxDimension,
                                                                          kMaxDimension))
                         .withFields({
                                 C2F(mMaxSize, width).inRange(2, kMaxDimension, 2),
                                 C2F(mMaxSize, height).inRange(2, kMaxDimension, 2),
                         })
                         .withSetter(MaxPictureSizeSetter, mSize)
                         .build());

        // profile/level 的允许集合与默认值都来自描述结构：AVC 沿用原来的列表，
        // 其余三个只声明 8 位 profile。
        addParameter(DefineParam(mProfileLevel, C2_PARAMKEY_PROFILE_LEVEL)
                         .withDefault(new C2StreamProfileLevelInfo::input(
                                 0u, codec.defaultProfile, codec.defaultLevel))
                         .withFields({C2F(mProfileLevel, profile).oneOf(codec.profiles),
                                      C2F(mProfileLevel, level).oneOf(codec.levels)})
                         .withSetter(ProfileLevelSetter, mSize)
                         .build());

        addParameter(DefineParam(mMaxInputSize, C2_PARAMKEY_INPUT_MAX_BUFFER_SIZE)
                         .withDefault(new C2StreamMaxBufferSizeInfo::input(0u, kMinInputBufferSize))
                         .withFields({C2F(mMaxInputSize, value).any()})
                         .calculatedAs(MaxInputSizeSetter, mMaxSize)
                         .build());

        C2ChromaOffsetStruct locations[1] = {C2ChromaOffsetStruct::ITU_YUV_420_0()};
        std::shared_ptr<C2StreamColorInfo::output> colorInfo =
                C2StreamColorInfo::output::AllocShared(1u, 0u, 8u /* bitDepth */,
                                                       C2Color::YUV_420);
        memcpy(colorInfo->m.locations, locations, sizeof(locations));
        colorInfo = C2StreamColorInfo::output::AllocShared(
                {C2ChromaOffsetStruct::ITU_YUV_420_0()}, 0u, 8u /* bitDepth */,
                C2Color::YUV_420);
        helper->addStructDescriptors<C2ChromaOffsetStruct>();
        addParameter(DefineParam(mColorInfo, C2_PARAMKEY_CODED_COLOR_INFO)
                         .withConstValue(colorInfo)
                         .build());

        addParameter(DefineParam(mDefaultColorAspects, C2_PARAMKEY_DEFAULT_COLOR_ASPECTS)
                         .withDefault(new C2StreamColorAspectsTuning::output(
                                 0u, C2Color::RANGE_UNSPECIFIED,
                                 C2Color::PRIMARIES_UNSPECIFIED, C2Color::TRANSFER_UNSPECIFIED,
                                 C2Color::MATRIX_UNSPECIFIED))
                         .withFields(
                                 {C2F(mDefaultColorAspects, range)
                                          .inRange(C2Color::RANGE_UNSPECIFIED,
                                                   C2Color::RANGE_OTHER),
                                  C2F(mDefaultColorAspects, primaries)
                                          .inRange(C2Color::PRIMARIES_UNSPECIFIED,
                                                   C2Color::PRIMARIES_OTHER),
                                  C2F(mDefaultColorAspects, transfer)
                                          .inRange(C2Color::TRANSFER_UNSPECIFIED,
                                                   C2Color::TRANSFER_OTHER),
                                  C2F(mDefaultColorAspects, matrix)
                                          .inRange(C2Color::MATRIX_UNSPECIFIED,
                                                   C2Color::MATRIX_OTHER)})
                         .withSetter(DefaultColorAspectsSetter)
                         .build());

        addParameter(DefineParam(mCodedColorAspects, C2_PARAMKEY_VUI_COLOR_ASPECTS)
                         .withDefault(new C2StreamColorAspectsInfo::input(
                                 0u, C2Color::RANGE_LIMITED, C2Color::PRIMARIES_UNSPECIFIED,
                                 C2Color::TRANSFER_UNSPECIFIED, C2Color::MATRIX_UNSPECIFIED))
                         .withFields(
                                 {C2F(mCodedColorAspects, range)
                                          .inRange(C2Color::RANGE_UNSPECIFIED,
                                                   C2Color::RANGE_OTHER),
                                  C2F(mCodedColorAspects, primaries)
                                          .inRange(C2Color::PRIMARIES_UNSPECIFIED,
                                                   C2Color::PRIMARIES_OTHER),
                                  C2F(mCodedColorAspects, transfer)
                                          .inRange(C2Color::TRANSFER_UNSPECIFIED,
                                                   C2Color::TRANSFER_OTHER),
                                  C2F(mCodedColorAspects, matrix)
                                          .inRange(C2Color::MATRIX_UNSPECIFIED,
                                                   C2Color::MATRIX_OTHER)})
                         .withSetter(CodedColorAspectsSetter)
                         .build());

        addParameter(DefineParam(mColorAspects, C2_PARAMKEY_COLOR_ASPECTS)
                         .withDefault(new C2StreamColorAspectsInfo::output(
                                 0u, C2Color::RANGE_UNSPECIFIED,
                                 C2Color::PRIMARIES_UNSPECIFIED, C2Color::TRANSFER_UNSPECIFIED,
                                 C2Color::MATRIX_UNSPECIFIED))
                         .withFields(
                                 {C2F(mColorAspects, range)
                                          .inRange(C2Color::RANGE_UNSPECIFIED,
                                                   C2Color::RANGE_OTHER),
                                  C2F(mColorAspects, primaries)
                                          .inRange(C2Color::PRIMARIES_UNSPECIFIED,
                                                   C2Color::PRIMARIES_OTHER),
                                  C2F(mColorAspects, transfer)
                                          .inRange(C2Color::TRANSFER_UNSPECIFIED,
                                                   C2Color::TRANSFER_OTHER),
                                  C2F(mColorAspects, matrix)
                                          .inRange(C2Color::MATRIX_UNSPECIFIED,
                                                   C2Color::MATRIX_OTHER)})
                         .withSetter(ColorAspectsSetter, mDefaultColorAspects,
                                     mCodedColorAspects)
                         .build());

        addParameter(DefineParam(mPixelFormat, C2_PARAMKEY_PIXEL_FORMAT)
                         .withConstValue(new C2StreamPixelFormatInfo::output(
                                 0u, HAL_PIXEL_FORMAT_YCBCR_420_888))
                         .build());
    }

    static C2R SizeSetter(bool mayBlock, const C2P<C2StreamPictureSizeInfo::output>& oldMe,
                          C2P<C2StreamPictureSizeInfo::output>& me) {
        (void)mayBlock;
        C2R res = C2R::Ok();
        if (!me.F(me.v.width).supportsAtAll(me.v.width)) {
            res = res.plus(C2SettingResultBuilder::BadValue(me.F(me.v.width)));
            me.set().width = oldMe.v.width;
        }
        if (!me.F(me.v.height).supportsAtAll(me.v.height)) {
            res = res.plus(C2SettingResultBuilder::BadValue(me.F(me.v.height)));
            me.set().height = oldMe.v.height;
        }
        return res;
    }

    static C2R MaxPictureSizeSetter(bool mayBlock, C2P<C2StreamMaxPictureSizeTuning::output>& me,
                                    const C2P<C2StreamPictureSizeInfo::output>& size) {
        (void)mayBlock;
        me.set().width = std::min(std::max(me.v.width, size.v.width), kMaxDimension);
        me.set().height = std::min(std::max(me.v.height, size.v.height), kMaxDimension);
        return C2R::Ok();
    }

    static C2R MaxInputSizeSetter(
            bool mayBlock, C2P<C2StreamMaxBufferSizeInfo::input>& me,
            const C2P<C2StreamMaxPictureSizeTuning::output>& maxSize) {
        (void)mayBlock;
        // 按 2:1 压缩比估算一个访问单元的上限；宿主侧另有 32 MiB 的硬上限。
        me.set().value =
                std::max(((maxSize.v.width + 15) / 16) * ((maxSize.v.height + 15) / 16) * 192,
                         static_cast<uint32_t>(kMinInputBufferSize));
        return C2R::Ok();
    }

    static C2R ProfileLevelSetter(bool mayBlock, C2P<C2StreamProfileLevelInfo::input>& me,
                                  const C2P<C2StreamPictureSizeInfo::output>& size) {
        (void)mayBlock;
        (void)size;
        (void)me;  // 宿主的 ffmpeg 自己判断 profile，这里只做声明。
        return C2R::Ok();
    }

    static C2R DefaultColorAspectsSetter(bool mayBlock,
                                         C2P<C2StreamColorAspectsTuning::output>& me) {
        (void)mayBlock;
        if (me.v.range > C2Color::RANGE_OTHER) {
            me.set().range = C2Color::RANGE_OTHER;
        }
        if (me.v.primaries > C2Color::PRIMARIES_OTHER) {
            me.set().primaries = C2Color::PRIMARIES_OTHER;
        }
        if (me.v.transfer > C2Color::TRANSFER_OTHER) {
            me.set().transfer = C2Color::TRANSFER_OTHER;
        }
        if (me.v.matrix > C2Color::MATRIX_OTHER) {
            me.set().matrix = C2Color::MATRIX_OTHER;
        }
        return C2R::Ok();
    }

    static C2R CodedColorAspectsSetter(bool mayBlock,
                                       C2P<C2StreamColorAspectsInfo::input>& me) {
        (void)mayBlock;
        if (me.v.range > C2Color::RANGE_OTHER) {
            me.set().range = C2Color::RANGE_OTHER;
        }
        if (me.v.primaries > C2Color::PRIMARIES_OTHER) {
            me.set().primaries = C2Color::PRIMARIES_OTHER;
        }
        if (me.v.transfer > C2Color::TRANSFER_OTHER) {
            me.set().transfer = C2Color::TRANSFER_OTHER;
        }
        if (me.v.matrix > C2Color::MATRIX_OTHER) {
            me.set().matrix = C2Color::MATRIX_OTHER;
        }
        return C2R::Ok();
    }

    static C2R ColorAspectsSetter(bool mayBlock, C2P<C2StreamColorAspectsInfo::output>& me,
                                  const C2P<C2StreamColorAspectsTuning::output>& def,
                                  const C2P<C2StreamColorAspectsInfo::input>& coded) {
        (void)mayBlock;
        me.set().range = coded.v.range == C2Color::RANGE_UNSPECIFIED ? def.v.range : coded.v.range;
        me.set().primaries = coded.v.primaries == C2Color::PRIMARIES_UNSPECIFIED
                                     ? def.v.primaries
                                     : coded.v.primaries;
        me.set().transfer = coded.v.transfer == C2Color::TRANSFER_UNSPECIFIED
                                    ? def.v.transfer
                                    : coded.v.transfer;
        me.set().matrix =
                coded.v.matrix == C2Color::MATRIX_UNSPECIFIED ? def.v.matrix : coded.v.matrix;
        return C2R::Ok();
    }

    std::shared_ptr<C2StreamPictureSizeInfo::output> getSize_l() { return mSize; }
    std::shared_ptr<C2PortActualDelayTuning::input> getInputDelay_l() { return mInputDelay; }
    std::shared_ptr<C2StreamColorAspectsInfo::output> getColorAspects_l() {
        return mColorAspects;
    }

private:
    std::shared_ptr<C2PortActualDelayTuning::input> mInputDelay;
    std::shared_ptr<C2PortActualDelayTuning::output> mOutputDelay;
    std::shared_ptr<C2StreamProfileLevelInfo::input> mProfileLevel;
    std::shared_ptr<C2StreamPictureSizeInfo::output> mSize;
    std::shared_ptr<C2StreamMaxPictureSizeTuning::output> mMaxSize;
    std::shared_ptr<C2StreamMaxBufferSizeInfo::input> mMaxInputSize;
    std::shared_ptr<C2StreamColorInfo::output> mColorInfo;
    std::shared_ptr<C2StreamColorAspectsInfo::input> mCodedColorAspects;
    std::shared_ptr<C2StreamColorAspectsTuning::output> mDefaultColorAspects;
    std::shared_ptr<C2StreamColorAspectsInfo::output> mColorAspects;
    std::shared_ptr<C2StreamPixelFormatInfo::output> mPixelFormat;
};

OpenWsaVideoDecoder::OpenWsaVideoDecoder(const char* name, c2_node_id_t id,
                                         const std::shared_ptr<IntfImpl>& intfImpl)
    : SimpleC2Component(std::make_shared<SimpleInterface<IntfImpl>>(name, id, intfImpl)),
      mCodec(CurrentCodec()),
      mIntf(intfImpl),
      mChannel(new OpenWsaVideoChannel()) {}

OpenWsaVideoDecoder::OpenWsaVideoDecoder(const char* name, c2_node_id_t id,
                                         const std::shared_ptr<C2ReflectorHelper>& helper)
    : OpenWsaVideoDecoder(name, id,
                          std::make_shared<IntfImpl>(helper, CurrentCodec())) {}

OpenWsaVideoDecoder::~OpenWsaVideoDecoder() {
    onRelease();
}

c2_status_t OpenWsaVideoDecoder::onInit() {
    mPending.clear();
    mCsd.clear();
    mNormalizer.reset();
    mSignalledError = false;
    mSignalledOutputEos = false;
    if (!mChannel->connect()) {
        ALOGE("no host video bridge on vsock 5002; reporting C2_NOT_FOUND so the app can fall back");
        return C2_NOT_FOUND;
    }
    uint32_t width = 0;
    uint32_t height = 0;
    uint32_t inputDelay = kDefaultInputDelay;
    {
        IntfImpl::Lock lock = mIntf->lock();
        const std::shared_ptr<C2StreamPictureSizeInfo::output> size = mIntf->getSize_l();
        width = size->width;
        height = size->height;
        inputDelay = mIntf->getInputDelay_l()->value;
    }
    // Codec2 的 picture-size 参数在 configure 之后才由客户端对齐，init 时往往还是
    // 占位的 320×240。协议里的宽高只是提示，交给宿主自己从码流取；带错提示会让
    // 宿主的 rawvideo 读线程按错误尺寸切帧（2026-12-05 实测第一帧就 short read）。
    // 只在客户端已经给出非占位尺寸时才传，其余情况按 0×0 让宿主等码流里的头。
    if (width <= kPlaceholderWidth && height <= kPlaceholderHeight) {
        width = 0;
        height = 0;
    }
    std::string backend;
    std::string error;
    OpenWsaCodecTuning tuning;
    if (!mChannel->configure(mCodec.protocolCodec, width, height, inputDelay, &mHardware,
                             &backend, &tuning, &error)) {
        ALOGE("%s: host decoder configuration failed: %s", mCodec.protocolCodec, error.c_str());
        mChannel->close();
        return C2_NOT_FOUND;
    }
    if (!hasIntProp("debug.openwsa.video.input_delay") && tuning.inputDelay >= 0 &&
        static_cast<uint32_t>(tuning.inputDelay) <= kMaxInputDelay &&
        static_cast<uint32_t>(tuning.inputDelay) != inputDelay) {
        C2PortActualDelayTuning::input delayParam(static_cast<uint32_t>(tuning.inputDelay));
        std::vector<std::unique_ptr<C2SettingResult>> failures;
        if (mIntf->config({&delayParam}, C2_MAY_BLOCK, &failures) == C2_OK) {
            inputDelay = static_cast<uint32_t>(tuning.inputDelay);
        }
    }
    mPollWaitMs = readIntProp(
            "debug.openwsa.video.poll_wait_ms", 0, 200,
            tuning.pollWaitMs >= 0 ? std::clamp(tuning.pollWaitMs, 0, 200) : 10);
    mPollAttempts = readIntProp(
            "debug.openwsa.video.poll_attempts", 1, 32,
            tuning.pollAttempts >= 1 ? std::clamp(tuning.pollAttempts, 1, 32) : 4);
    mSubmitRetries = readIntProp(
            "debug.openwsa.video.submit_retries", 1, 200,
            tuning.submitRetries >= 1 ? std::clamp(tuning.submitRetries, 1, 200) : 20);
    mDrainPollWaitMs = readIntProp(
            "debug.openwsa.video.drain_poll_wait_ms", 5, 200,
            tuning.drainPollWaitMs >= 5 ? std::clamp(tuning.drainPollWaitMs, 5, 200) : 50);
    mBackend = backend;
    ALOGI("%s: host decoder ready (hardware=%s backend=%s input_delay=%u poll=%d/%d)",
          mCodec.protocolCodec, mHardware ? "true" : "false", mBackend.c_str(), inputDelay,
          mPollWaitMs, mPollAttempts);
    return C2_OK;
}

c2_status_t OpenWsaVideoDecoder::onStop() {
    mChannel->close();
    mPending.clear();
    mCsd.clear();
    mNormalizer.reset();
    return C2_OK;
}

void OpenWsaVideoDecoder::onReset() {
    (void)onStop();
}

void OpenWsaVideoDecoder::onRelease() {
    mChannel->close();
    mPending.clear();
    mCsd.clear();
    mNormalizer.reset();
}

c2_status_t OpenWsaVideoDecoder::onFlush_sm() {
    std::string error;
    if (mChannel->connected() && !mChannel->flush(&error)) {
        ALOGW("VIDEO_FLUSH failed: %s", error.c_str());
    }
    mPending.clear();
    mCsd.clear();
    mNormalizer.reset();
    mSignalledOutputEos = false;
    return C2_OK;
}

void OpenWsaVideoDecoder::failChannel(const std::string& error) {
    ALOGE("host video channel failed: %s", error.c_str());
    mSignalledError = true;
    mChannel->close();
    // 已经排队但没等到帧的工作项不能永远挂着，否则 MediaCodec 的 dequeue 会卡死。
    while (!mPending.empty()) {
        const uint64_t index = mPending.front().frameIndex;
        mPending.pop_front();
        finish(index, [](const std::unique_ptr<C2Work>& work) {
            work->worklets.front()->output.buffers.clear();
            work->worklets.front()->output.ordinal = work->input.ordinal;
            work->workletsProcessed = 1u;
            work->result = C2_CORRUPTED;
        });
    }
}

void OpenWsaVideoDecoder::completeEmpty(const std::unique_ptr<C2Work>& work, uint32_t flags) {
    if (!work) {
        return;
    }
    auto& output = work->worklets.front()->output;
    output.flags = static_cast<C2FrameData::flags_t>(flags);
    output.buffers.clear();
    output.ordinal = work->input.ordinal;
    work->workletsProcessed = 1u;
    work->result = C2_OK;
}

void OpenWsaVideoDecoder::submitSizeHint(uint32_t* width, uint32_t* height) {
    *width = 0;
    *height = 0;
    IntfImpl::Lock lock = mIntf->lock();
    const std::shared_ptr<C2StreamPictureSizeInfo::output> size = mIntf->getSize_l();
    // 320×240 是 configure 对齐之前的占位值，不是真实分辨率。宿主 vp9/av1 要靠
    // 这两个字段起 rawvideo 读线程；0×0 表示“还没有提示，等码流里的头”。
    if (size->width > kPlaceholderWidth || size->height > kPlaceholderHeight) {
        *width = size->width;
        *height = size->height;
    }
}

std::shared_ptr<C2GraphicBlock> OpenWsaVideoDecoder::fillOutputBlock(
        const std::shared_ptr<C2BlockPool>& pool, const OpenWsaFrame& frame) {
    const uint32_t width = frame.width;
    const uint32_t height = frame.height;
    const uint32_t stride = frame.stride;
    const size_t lumaSize = static_cast<size_t>(stride) * height;
    if (frame.data.size() < lumaSize + static_cast<size_t>(stride) * ((height + 1) / 2)) {
        ALOGE("host frame too small: %zu bytes for %ux%u stride %u", frame.data.size(), width,
              height, stride);
        return nullptr;
    }

    std::shared_ptr<C2GraphicBlock> block;
    C2MemoryUsage usage = {C2MemoryUsage::CPU_READ, C2MemoryUsage::CPU_WRITE};
    const c2_status_t err = pool->fetchGraphicBlock(align128(width), height,
                                                    HAL_PIXEL_FORMAT_YV12, usage, &block);
    if (err != C2_OK || !block) {
        ALOGE("fetchGraphicBlock(%ux%u) failed: %d", align128(width), height,
              static_cast<int>(err));
        return nullptr;
    }

    C2GraphicView view = block->map().get();
    if (view.error() != C2_OK) {
        ALOGE("graphic block map failed: %d", static_cast<int>(view.error()));
        return nullptr;
    }
    const C2PlanarLayout& layout = view.layout();
    if (layout.type != C2PlanarLayout::TYPE_YUV) {
        ALOGE("unexpected graphic block layout type %u", static_cast<unsigned>(layout.type));
        return nullptr;
    }
    const uint32_t chromaHeight = (height + 1) / 2;
    const uint32_t chromaWidth = (width + 1) / 2;
    const C2PlaneInfo& yPlane = layout.planes[C2PlanarLayout::PLANE_Y];
    const C2PlaneInfo& uPlane = layout.planes[C2PlanarLayout::PLANE_U];
    const C2PlaneInfo& vPlane = layout.planes[C2PlanarLayout::PLANE_V];
    uint8_t* const yDst = view.data()[C2PlanarLayout::PLANE_Y];
    uint8_t* const uDst = view.data()[C2PlanarLayout::PLANE_U];
    uint8_t* const vDst = view.data()[C2PlanarLayout::PLANE_V];
    const uint8_t* const srcY = frame.data.data();
    const uint8_t* const srcUv = frame.data.data() + lumaSize;

    // 亮度：宿主与块的行宽可能不同，逐行按宽度拷，超出宽度的对齐列不碰。
    if (yPlane.colInc == 1 && yPlane.rowInc > 0) {
        for (uint32_t row = 0; row < height; ++row) {
            memcpy(yDst + static_cast<ptrdiff_t>(row) * yPlane.rowInc,
                   srcY + static_cast<size_t>(row) * stride, width);
        }
    } else {
        for (uint32_t row = 0; row < height; ++row) {
            for (uint32_t col = 0; col < width; ++col) {
                yDst[static_cast<ptrdiff_t>(row) * yPlane.rowInc +
                     static_cast<ptrdiff_t>(col) * yPlane.colInc] =
                        srcY[static_cast<size_t>(row) * stride + col];
            }
        }
    }

    // 色度：NV12 的 UV 交织，拆成两个平面；colInc 为 1（YV12）或 2（NV12 式块）都成立。
    for (uint32_t row = 0; row < chromaHeight; ++row) {
        const uint8_t* const src = srcUv + static_cast<size_t>(row) * stride;
        for (uint32_t col = 0; col < chromaWidth; ++col) {
            const uint8_t u = src[2 * col];
            const uint8_t v = src[2 * col + 1];
            uDst[static_cast<ptrdiff_t>(row) * uPlane.rowInc +
                 static_cast<ptrdiff_t>(col) * uPlane.colInc] = u;
            vDst[static_cast<ptrdiff_t>(row) * vPlane.rowInc +
                 static_cast<ptrdiff_t>(col) * vPlane.colInc] = v;
        }
    }
    return block;
}

bool OpenWsaVideoDecoder::deliverFrame(const OpenWsaFrame& frame,
                                       const std::shared_ptr<C2BlockPool>& pool,
                                       const std::unique_ptr<C2Work>& current) {
    if (mPending.empty()) {
        // 宿主在最后一个输入之后又吐了一帧（例如 drain 之后的补帧），没有工作项可挂：
        // 丢掉比伪造一个时间戳更安全，下一帧仍有自己的时间戳。
        ALOGW("decoded frame without a pending work item; dropped");
        return false;
    }
    // 按时间戳找这次输出帧对应的工作项：宿主按**显示序**交帧（ffmpeg 的输出顺序），
    // 而工作项与输入是**解码序**，带 B 帧的码流两者不同（2026-12-05 实测 HEVC
    // 提交序 != 显示序）。取最早的 pending 会把显示序的画面贴到解码序的时间戳上，
    // 客户端拿到非单调的 pts；桌面端同时会配错帧。这里改成按 pts 精确匹配；
    // 匹配不到时（宿主没给可靠时间戳，或前面掉过帧导致错位）退回 FIFO，
    // 行为与旧实现一致。
    auto match = std::find_if(mPending.begin(), mPending.end(),
                              [&frame](const Pending& pending) {
                                  return pending.ptsUs == frame.ptsUs;
                              });
    const bool matchedByPts = match != mPending.end();
    if (!matchedByPts) {
        match = mPending.begin();
    }
    const Pending pending = *match;
    const uint32_t width = frame.width;
    const uint32_t height = frame.height;

    bool sizeChanged = false;
    {
        IntfImpl::Lock lock = mIntf->lock();
        const std::shared_ptr<C2StreamPictureSizeInfo::output> size = mIntf->getSize_l();
        sizeChanged = size->width != width || size->height != height;
    }
    if (sizeChanged) {
        C2StreamPictureSizeInfo::output size(0u, width, height);
        std::vector<std::unique_ptr<C2SettingResult>> failures;
        const c2_status_t err = mIntf->config({&size}, C2_MAY_BLOCK, &failures);
        if (err == C2_OK) {
            ALOGI("picture size %ux%u", width, height);
        } else {
            ALOGW("cannot set picture size %ux%u: %d", width, height, static_cast<int>(err));
            sizeChanged = false;
        }
    }

    std::shared_ptr<C2GraphicBlock> block = fillOutputBlock(pool, frame);
    std::shared_ptr<C2Buffer> buffer;
    if (block) {
        buffer = createGraphicBuffer(block, C2Rect(width, height));
        IntfImpl::Lock lock = mIntf->lock();
        buffer->setInfo(mIntf->getColorAspects_l());
    } else {
        ALOGW("dropping frame at pts %lld: no output block", static_cast<long long>(frame.ptsUs));
    }

    const uint64_t frameIndex = pending.frameIndex;
    const bool updateSize = sizeChanged;
    auto fillWork = [buffer, width, height, updateSize](const std::unique_ptr<C2Work>& work) {
        auto& output = work->worklets.front()->output;
        output.flags = static_cast<C2FrameData::flags_t>(0);
        output.buffers.clear();
        if (updateSize) {
            C2StreamPictureSizeInfo::output size(0u, width, height);
            output.configUpdate.push_back(C2Param::Copy(size));
        }
        if (buffer) {
            output.buffers.push_back(buffer);
        }
        output.ordinal = work->input.ordinal;
        work->workletsProcessed = 1u;
        work->result = C2_OK;
    };

    mPending.erase(match);
    ++mFramesDelivered;
    if (!matchedByPts) {
        ALOGW("no pending work item for pts %lld; fell back to frame %llu",
              static_cast<long long>(frame.ptsUs),
              static_cast<unsigned long long>(frameIndex));
    }
    if (current && current->input.ordinal.frameIndex.peeku() == frameIndex) {
        fillWork(current);
    } else {
        // 工作项可能晚于当前 process() 的那个先解出来（B 帧重排）：靠 finish() 按
        // frameIndex 找到并完成它，SimpleC2Component 支持乱序完成。
        finish(frameIndex, fillWork);
    }
    return buffer != nullptr;
}

void OpenWsaVideoDecoder::drainHost(const std::shared_ptr<C2BlockPool>& pool,
                                    const std::unique_ptr<C2Work>& current) {
    std::string error;
    if (mChannel->connected() && !mChannel->drain(&error)) {
        ALOGW("VIDEO_DRAIN failed: %s", error.c_str());
    }
    // 宿主最多缓存 12 帧；drain 之后连续几次空轮询就认为已取完。
    int idle = 0;
    for (int attempt = 0; attempt < 200 && idle < 4; ++attempt) {
        OpenWsaFrame frame;
        const int result =
                mChannel->connected() ? mChannel->poll(mDrainPollWaitMs, &frame, &error) : -1;
        if (result < 0) {
            if (!error.empty()) {
                ALOGW("poll after drain failed: %s", error.c_str());
            }
            break;
        }
        if (result == 0) {
            ++idle;
            continue;
        }
        idle = 0;
        deliverFrame(frame, pool, current);
    }
    // 没有等到帧的输入（宿主丢帧或通道在 drain 中失败）以空输出收尾，避免工作项悬挂。
    while (!mPending.empty()) {
        const uint64_t index = mPending.front().frameIndex;
        mPending.pop_front();
        finish(index, [](const std::unique_ptr<C2Work>& work) {
            auto& output = work->worklets.front()->output;
            output.flags = static_cast<C2FrameData::flags_t>(0);
            output.buffers.clear();
            output.ordinal = work->input.ordinal;
            work->workletsProcessed = 1u;
            work->result = C2_OK;
        });
    }
    mSignalledOutputEos = true;
    ALOGI("drained: %llu frames delivered", static_cast<unsigned long long>(mFramesDelivered));
}

void OpenWsaVideoDecoder::handleCodecConfig(const uint8_t* data, size_t size,
                                            const std::unique_ptr<C2Work>& work) {
    switch (mCodec.csdPolicy) {
        case OpenWsaCsdPolicy::kDrop:
            ALOGI("%s CSD: %zu bytes dropped (host decoder does not need it)",
                  mCodec.protocolCodec, size);
            break;
        case OpenWsaCsdPolicy::kPrepend: {
            // MP4 的 CSD 是 avcC/hvcC 配置记录（首字节 configurationVersion=1），里面
            // 的 SPS/PPS 带 2 字节长度前缀；先转成 Annex-B 再缓存。已经是 Annex-B 的
            // CSD（首字节 0x00）原样缓存。
            std::vector<uint8_t> annexB;
            if (mNormalizer.appendCodecConfigAsAnnexB(mCodec.nalConfig, data, size, &annexB)) {
                mCsd.insert(mCsd.end(), annexB.begin(), annexB.end());
                ALOGI("%s CSD: %s %zu bytes -> %zu bytes Annex-B (nalLengthSize=%u)",
                      mCodec.protocolCodec,
                      mCodec.nalConfig == OpenWsaNalConfigKind::kAvcC ? "avcC" : "hvcC", size,
                      annexB.size(), mNormalizer.nalLengthSize());
            } else {
                mCsd.insert(mCsd.end(), data, data + size);
                ALOGI("%s CSD: %zu bytes cached as Annex-B (total %zu)", mCodec.protocolCodec,
                      size, mCsd.size());
            }
            break;
        }
        case OpenWsaCsdPolicy::kPrependRaw:
            // AV1：通常是 av1C（首字节 0x81），原样附到第一个访问单元前，宿主剥 4 字节头。
            mCsd.insert(mCsd.end(), data, data + size);
            ALOGI("%s CSD: %zu bytes cached (total %zu)", mCodec.protocolCodec, size,
                  mCsd.size());
            break;
    }
    work->workletsProcessed = 1u;
    work->input.buffers.clear();
}

void OpenWsaVideoDecoder::process(const std::unique_ptr<C2Work>& work,
                                  const std::shared_ptr<C2BlockPool>& pool) {
    work->result = C2_OK;
    work->workletsProcessed = 0u;
    work->worklets.front()->output.flags = work->input.flags;

    if (mSignalledError || mSignalledOutputEos) {
        work->result = C2_BAD_VALUE;
        work->workletsProcessed = 1u;
        return;
    }

    if ((work->input.flags & C2FrameData::FLAG_END_OF_STREAM) != 0) {
        drainHost(pool, work);
        completeEmpty(work, C2FrameData::FLAG_END_OF_STREAM);
        return;
    }

    if (work->input.buffers.empty()) {
        ALOGW("input work item without a buffer");
        work->workletsProcessed = 1u;
        return;
    }

    C2ReadView rView = work->input.buffers[0]->data().linearBlocks().front().map().get();
    if (rView.error() != C2_OK) {
        ALOGE("input buffer map failed: %d", static_cast<int>(rView.error()));
        mSignalledError = true;
        work->result = C2_CORRUPTED;
        work->workletsProcessed = 1u;
        return;
    }
    const size_t inSize = rView.capacity();
    if (inSize == 0) {
        work->workletsProcessed = 1u;
        return;
    }

    // CSD 单独成帧：按编码各自的策略缓存或丢弃，不单独 submit（会顶偏宿主的时间戳）。
    if ((work->input.flags & C2FrameData::FLAG_CODEC_CONFIG) != 0) {
        handleCodecConfig(rView.data(), inSize, work);
        return;
    }

    const uint64_t frameIndex = work->input.ordinal.frameIndex.peeku();
    const int64_t ptsUs = static_cast<int64_t>(work->input.ordinal.timestamp.peekll());

    // AVC/HEVC：MP4 的访问单元是“长度前缀 + NAL”，先转成 Annex-B 再提交；已经是
    // Annex-B（或按已知长度前缀切分不完整）时原样提交。转换结果再附 CSD。
    const uint8_t* auData = rView.data();
    size_t auSize = inSize;
    std::vector<uint8_t> annexB;
    if (mCodec.nalConfig != OpenWsaNalConfigKind::kNone &&
        mNormalizer.appendAccessUnitAsAnnexB(auData, auSize, &annexB)) {
        auData = annexB.data();
        auSize = annexB.size();
    }

    std::vector<uint8_t> payload;
    const uint8_t* inputData = auData;
    size_t inputSize = auSize;
    if (!mCsd.empty()) {
        payload.reserve(mCsd.size() + auSize);
        payload.insert(payload.end(), mCsd.begin(), mCsd.end());
        payload.insert(payload.end(), auData, auData + auSize);
        inputData = payload.data();
        inputSize = payload.size();
    }

    // 尺寸提示：宿主 vp9/av1 要靠它起 rawvideo 读线程；AVC/HEVC 仍以码流里的头为准。
    uint32_t hintWidth = 0;
    uint32_t hintHeight = 0;
    submitSizeHint(&hintWidth, &hintHeight);

    bool retryable = false;
    std::string error;
    bool submitted = false;
    for (int attempt = 0; attempt < mSubmitRetries; ++attempt) {
        if (mChannel->submit(inputData, inputSize, ptsUs, true, hintWidth, hintHeight, &retryable,
                             &error)) {
            submitted = true;
            break;
        }
        if (!retryable) {
            break;
        }
        usleep(2000);
    }
    if (!submitted) {
        failChannel(error);
        work->result = C2_CORRUPTED;
        work->workletsProcessed = 1u;
        work->input.buffers.clear();
        return;
    }
    mCsd.clear();
    mPending.push_back({frameIndex, ptsUs});

    // 这里不能长时间阻塞等帧：ffmpeg/qsv 要先攒够输入才会吐帧，每帧等 1–3 秒
    // 会把输入节流成“一帧数秒”——实测 60 帧的片源 10 秒只送进 3 个访问单元，
    // 宿主的输入永远凑不满，画面一帧都不出。这里只等一小段（合计 ≤30 ms），
    // 既让输入保持流动，又能把已经就绪的帧及时取走，避免宿主 12 帧队列溢出。
    OpenWsaFrame frame;
    int result = 0;
    for (int attempt = 0; attempt < mPollAttempts && result == 0; ++attempt) {
        result = mChannel->poll(attempt == 0 ? 0 : mPollWaitMs, &frame, &error);
    }
    if (result < 0) {
        failChannel(error);
        work->result = C2_CORRUPTED;
        work->workletsProcessed = 1u;
        work->input.buffers.clear();
        return;
    }
    if (result > 0) {
        deliverFrame(frame, pool, work);
    }
    work->input.buffers.clear();
}

c2_status_t OpenWsaVideoDecoder::drain(uint32_t drainMode,
                                       const std::shared_ptr<C2BlockPool>& pool) {
    if (drainMode == NO_DRAIN) {
        return C2_OK;
    }
    if (drainMode == DRAIN_CHAIN) {
        return C2_OMITTED;
    }
    drainHost(pool, nullptr);
    return C2_OK;
}

std::shared_ptr<C2Component> CreateOpenWsaVideoDecoderComponent(
        c2_node_id_t id, const std::shared_ptr<C2ReflectorHelper>& helper,
        const std::function<void(C2Component*)>& deleter) {
    const OpenWsaCodecDesc& codec = CurrentCodec();
    std::shared_ptr<OpenWsaVideoDecoder::IntfImpl> intf =
            std::make_shared<OpenWsaVideoDecoder::IntfImpl>(helper, codec);
    return std::shared_ptr<C2Component>(
            new OpenWsaVideoDecoder(codec.componentName, id, intf), deleter);
}

std::shared_ptr<C2ComponentInterface> CreateOpenWsaVideoDecoderInterface(
        c2_node_id_t id, const std::shared_ptr<C2ReflectorHelper>& helper,
        const std::function<void(C2ComponentInterface*)>& deleter) {
    const OpenWsaCodecDesc& codec = CurrentCodec();
    return std::shared_ptr<C2ComponentInterface>(
            new SimpleInterface<OpenWsaVideoDecoder::IntfImpl>(
                    codec.componentName, id,
                    std::make_shared<OpenWsaVideoDecoder::IntfImpl>(helper, codec)),
            deleter);
}

}  // namespace android


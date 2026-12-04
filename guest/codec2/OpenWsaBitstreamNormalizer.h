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

#ifndef OPENWSA_BITSTREAM_NORMALIZER_H_
#define OPENWSA_BITSTREAM_NORMALIZER_H_

#include <cstddef>
#include <cstdint>
#include <vector>

namespace android {

/**
 * AVC/HEVC 的输入封装形态。
 *
 * Codec2 从 MediaExtractor 拿到的 MP4 内容与 Annex-B 片源不一样：CSD 是 avcC/hvcC
 * 配置记录，访问单元是“长度前缀 + NAL”。宿主只收 Annex-B（2026-12-05 验收：
 * `ffmpeg -f hevc` 只按 Annex-B 切帧），所以客机组件在提交前做归一化。
 *
 * VP9/AV1 不走这条路径（AV1 的 av1C 由宿主剥头，VP9 的 CSD 直接丢弃）。
 */
enum class OpenWsaNalConfigKind {
    kNone,  // 不需要归一化（VP9/AV1）
    kAvcC,  // AVCDecoderConfigurationRecord（ISO/IEC 14496-15 5.2.4.1）
    kHvcC,  // HEVCDecoderConfigurationRecord（ISO/IEC 14496-15 8.3.3.1）
};

/**
 * 把 AVC/HEVC 的 CSD 与访问单元归一化成 Annex-B。
 *
 * 每条 Codec2 组件实例一个，只处理一路码流；状态只有 `nalLengthSize`。转换是
 * 幂等的：已经以起始码开头的数据原样通过；CSD 解析成功后，后续访问单元直接按
 * 已知的 NAL 长度前缀切分（默认 4 字节）。
 */
class OpenWsaBitstreamNormalizer {
public:
    OpenWsaBitstreamNormalizer() = default;

    /** 丢弃学习到的状态（start/stop/flush）。 */
    void reset();

    /**
     * 若 `data` 是 avcC/hvcC 配置记录（首字节 configurationVersion == 1），解析出
     * 参数集并以 Annex-B 追加到 `out`，同时记录 NAL 长度前缀大小，返回 true。
     * 不是配置记录（例如已经是 Annex-B 的 SPS/PPS）时返回 false，且不修改 `out`。
     */
    bool appendCodecConfigAsAnnexB(OpenWsaNalConfigKind kind, const uint8_t* data, size_t size,
                                   std::vector<uint8_t>* out);

    /**
     * 若 `data` 是长度前缀的访问单元且能按 `nalLengthSize()` 完整切分，转换成
     * Annex-B 追加到 `out` 并返回 true；输入已经是 Annex-B、或切分不完整时返回
     * false，表示调用方应原样提交。
     */
    bool appendAccessUnitAsAnnexB(const uint8_t* data, size_t size, std::vector<uint8_t>* out);

    /** hvcC 的 lengthSizeMinusOne + 1；默认 4。 */
    uint32_t nalLengthSize() const { return mNalLengthSize; }

private:
    bool parseAvcC(const uint8_t* data, size_t size, std::vector<uint8_t>* annexB);
    bool parseHvcC(const uint8_t* data, size_t size, std::vector<uint8_t>* annexB);
    bool convertLengthPrefixed(const uint8_t* data, size_t size,
                               std::vector<uint8_t>* annexB) const;
    void setNalLengthSize(uint32_t size);

    uint32_t mNalLengthSize = 4;
};

}  // namespace android

#endif  // OPENWSA_BITSTREAM_NORMALIZER_H_

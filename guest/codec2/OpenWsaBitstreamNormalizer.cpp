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

// AVC/HEVC 输入归一化：avcC/hvcC CSD 与长度前缀的访问单元都转成 Annex-B。
//
// 字段偏移依据 ISO/IEC 14496-15：
// - avcC（AVCDecoderConfigurationRecord, 5.2.4.1）：byte0 configurationVersion，
//   byte4 低 2 位 lengthSizeMinusOne，byte5 低 5 位 numOfSequenceParameterSets；
//   之后每个 SPS 是 2 字节长度 + 数据；再 1 字节 numOfPictureParameterSets，
//   每个 PPS 是 2 字节长度 + 数据。
// - hvcC（HEVCDecoderConfigurationRecord, 8.3.3.1）：0..21 是 22 字节固定头
//   （byte21 低 2 位 lengthSizeMinusOne），byte22 numOfArrays；每个 array 是
//   1 字节（array_completeness + reserved + NAL_unit_type）、2 字节 numNalus，
//   然后每个 NALU 是 2 字节长度 + 数据。参数集类型 32/33/34 对应 VPS/SPS/PPS，
//   39/40 是 SEI，一并按出现顺序输出。

#include "OpenWsaBitstreamNormalizer.h"

namespace android {

namespace {

// Annex-B 4 字节起始码；单元测试按这个值断言。
constexpr uint8_t kStartCode[4] = {0x00, 0x00, 0x00, 0x01};

void appendStartCode(std::vector<uint8_t>* out) {
    out->insert(out->end(), kStartCode, kStartCode + sizeof(kStartCode));
}

bool startsWithAnnexBStartCode(const uint8_t* data, size_t size) {
    return (size >= 4 && data[0] == 0 && data[1] == 0 && data[2] == 0 && data[3] == 1) ||
           (size >= 3 && data[0] == 0 && data[1] == 0 && data[2] == 1);
}

// 从 2 字节大端长度前缀读 NAL 大小。
size_t read16(const uint8_t* data) {
    return (static_cast<size_t>(data[0]) << 8) | data[1];
}

}  // namespace

void OpenWsaBitstreamNormalizer::reset() {
    mNalLengthSize = 4;
}

bool OpenWsaBitstreamNormalizer::appendCodecConfigAsAnnexB(OpenWsaNalConfigKind kind,
                                                           const uint8_t* data, size_t size,
                                                           std::vector<uint8_t>* out) {
    if (kind == OpenWsaNalConfigKind::kNone || data == nullptr || out == nullptr) {
        return false;
    }
    // avcC 与 hvcC 的第一个字节都是 configurationVersion，目前只有 1。
    if (size < 1 || data[0] != 1) {
        return false;
    }
    std::vector<uint8_t> annexB;
    const bool ok = (kind == OpenWsaNalConfigKind::kAvcC) ? parseAvcC(data, size, &annexB)
                                                          : parseHvcC(data, size, &annexB);
    if (!ok) {
        return false;
    }
    out->insert(out->end(), annexB.begin(), annexB.end());
    return true;
}

bool OpenWsaBitstreamNormalizer::appendAccessUnitAsAnnexB(const uint8_t* data, size_t size,
                                                          std::vector<uint8_t>* out) {
    if (data == nullptr || out == nullptr) {
        return false;
    }
    // 已经是 Annex-B（b11 的验收片源就是）：原样提交，不做长度前缀切分，避免误判。
    if (startsWithAnnexBStartCode(data, size)) {
        return false;
    }
    return convertLengthPrefixed(data, size, out);
}

bool OpenWsaBitstreamNormalizer::parseAvcC(const uint8_t* data, size_t size,
                                           std::vector<uint8_t>* annexB) {
    // 最小结构：6 字节固定头 + SPS 长度(2) + PPS 数量(1)。
    if (size < 7) {
        return false;
    }
    const uint32_t nalLengthSize = (data[4] & 0x03u) + 1u;
    std::vector<uint8_t> out;
    const size_t numSps = data[5] & 0x1Fu;
    size_t pos = 6;
    for (size_t i = 0; i < numSps; ++i) {
        if (pos > size || size - pos < 2) {
            return false;
        }
        const size_t nalSize = read16(data + pos);
        pos += 2;
        if (nalSize == 0 || pos > size || size - pos < nalSize) {
            return false;
        }
        appendStartCode(&out);
        out.insert(out.end(), data + pos, data + pos + nalSize);
        pos += nalSize;
    }
    if (pos >= size) {
        return false;
    }
    const size_t numPps = data[pos++];
    for (size_t i = 0; i < numPps; ++i) {
        if (pos > size || size - pos < 2) {
            return false;
        }
        const size_t nalSize = read16(data + pos);
        pos += 2;
        if (nalSize == 0 || pos > size || size - pos < nalSize) {
            return false;
        }
        appendStartCode(&out);
        out.insert(out.end(), data + pos, data + pos + nalSize);
        pos += nalSize;
    }
    // avcC 尾部可能还有 high profile 扩展（chroma_format 等），忽略。
    mNalLengthSize = nalLengthSize;
    annexB->insert(annexB->end(), out.begin(), out.end());
    return true;
}

bool OpenWsaBitstreamNormalizer::parseHvcC(const uint8_t* data, size_t size,
                                           std::vector<uint8_t>* annexB) {
    // 22 字节固定头 + 1 字节 numOfArrays。
    if (size < 23) {
        return false;
    }
    const uint32_t nalLengthSize = (data[21] & 0x03u) + 1u;
    std::vector<uint8_t> out;
    const size_t numArrays = data[22];
    size_t pos = 23;
    for (size_t i = 0; i < numArrays; ++i) {
        if (pos > size || size - pos < 3) {
            return false;
        }
        const uint8_t nalType = data[pos] & 0x3Fu;
        const size_t numNalus = read16(data + pos + 1);
        pos += 3;
        for (size_t j = 0; j < numNalus; ++j) {
            if (pos > size || size - pos < 2) {
                return false;
            }
            const size_t nalSize = read16(data + pos);
            pos += 2;
            if (nalSize == 0 || pos > size || size - pos < nalSize) {
                return false;
            }
            // 只带参数集与 SEI：32/33/34 = VPS/SPS/PPS，39/40 = SEI prefix/suffix。
            if (nalType == 32 || nalType == 33 || nalType == 34 || nalType == 39 ||
                nalType == 40) {
                appendStartCode(&out);
                out.insert(out.end(), data + pos, data + pos + nalSize);
            }
            pos += nalSize;
        }
    }
    // hvcC 尾部可能还有扩展块，忽略。
    mNalLengthSize = nalLengthSize;
    annexB->insert(annexB->end(), out.begin(), out.end());
    return true;
}

bool OpenWsaBitstreamNormalizer::convertLengthPrefixed(const uint8_t* data, size_t size,
                                                       std::vector<uint8_t>* annexB) const {
    if (mNalLengthSize < 1 || mNalLengthSize > 4 || size < mNalLengthSize) {
        return false;
    }
    std::vector<uint8_t> out;
    size_t pos = 0;
    size_t nals = 0;
    while (pos < size) {
        if (size - pos < mNalLengthSize) {
            return false;
        }
        uint32_t nalSize = 0;
        for (uint32_t i = 0; i < mNalLengthSize; ++i) {
            nalSize = (nalSize << 8) | data[pos + i];
        }
        pos += mNalLengthSize;
        // 长度必须非零且正好落在样本内；切分不完整时按“不是长度前缀”处理，
        // 让调用方原样提交（兼容 Annex-B 与未知封装，避免把整帧改坏）。
        if (nalSize == 0 || nalSize > size - pos) {
            return false;
        }
        appendStartCode(&out);
        out.insert(out.end(), data + pos, data + pos + nalSize);
        pos += nalSize;
        ++nals;
    }
    if (nals == 0) {
        return false;
    }
    annexB->insert(annexB->end(), out.begin(), out.end());
    return true;
}

}  // namespace android

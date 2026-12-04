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

// Codec2 组件的工厂符号入口。C2Store 按库加载、每个库只认一个组件名，所以四个
// `libcodec2_soft_openwsa_*dec.so` 各自编一份这个文件，各自导出
// CreateCodec2Factory/DestroyCodec2Factory（由 libcodec2_soft-defaults 的
// version script 只保留这两个符号）。编码由模块的 -DOPENWSA_CODEC_* 宏在
// OpenWsaVideoDecoder.cpp 里选中，这个文件与编码无关。

#define LOG_TAG "OpenWsaVideoDecoderFactory"

#include <log/log.h>

#include <C2ComponentFactory.h>
#include <C2PlatformSupport.h>

#include <memory>

#include "OpenWsaVideoDecoder.h"

namespace android {
namespace {

class OpenWsaVideoDecoderFactory : public C2ComponentFactory {
public:
    OpenWsaVideoDecoderFactory()
        : mHelper(std::static_pointer_cast<C2ReflectorHelper>(
                  GetCodec2PlatformComponentStore()->getParamReflector())) {}

    c2_status_t createComponent(c2_node_id_t id,
                                std::shared_ptr<C2Component>* const component,
                                std::function<void(C2Component*)> deleter) override {
        *component = CreateOpenWsaVideoDecoderComponent(id, mHelper, deleter);
        return C2_OK;
    }

    c2_status_t createInterface(c2_node_id_t id,
                                std::shared_ptr<C2ComponentInterface>* const interface,
                                std::function<void(C2ComponentInterface*)> deleter) override {
        *interface = CreateOpenWsaVideoDecoderInterface(id, mHelper, deleter);
        return C2_OK;
    }

    ~OpenWsaVideoDecoderFactory() override = default;

private:
    std::shared_ptr<C2ReflectorHelper> mHelper;
};

}  // namespace
}  // namespace android

__attribute__((cfi_canonical_jump_table)) extern "C" ::C2ComponentFactory*
CreateCodec2Factory() {
    ALOGV("in %s", __func__);
    return new ::android::OpenWsaVideoDecoderFactory();
}

__attribute__((cfi_canonical_jump_table)) extern "C" void DestroyCodec2Factory(
        ::C2ComponentFactory* factory) {
    ALOGV("in %s", __func__);
    delete factory;
}

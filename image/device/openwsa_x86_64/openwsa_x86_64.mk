#
# Copyright 2026 The OpenWSA Project
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#      http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.
#

# OpenWSA is a 64-bit-only x86 Cuttlefish derivative. The inherited product
# supplies the Cuttlefish userspace, GPU transport and guest kernel modules.
$(call inherit-product, device/google/cuttlefish/vsoc_x86_64_only/phone/aosp_cf.mk)

PRODUCT_NAME := openwsa_x86_64
PRODUCT_DEVICE := openwsa_x86_64
PRODUCT_BRAND := OpenWSA
PRODUCT_MANUFACTURER := OpenWSA
PRODUCT_MODEL := OpenWSA x86_64

# The inherited makefile evaluates this against the Cuttlefish product name.
# Set it for the OpenWSA product as well, so release builds stay Soong-only.
ifeq ($(TARGET_PRODUCT),openwsa_x86_64)
PRODUCT_SOONG_ONLY := $(RELEASE_SOONG_ONLY_CUTTLEFISH)
endif

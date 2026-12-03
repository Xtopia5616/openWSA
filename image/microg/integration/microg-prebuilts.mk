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

# microG (ADR-0016). Staged by `image/aosp17.sh stage` unless OPENWSA_MICROG=0; the framework
# patch that makes the signature report work lives next to this file in patches/ and is
# applied by `aosp17.sh preflight|build` (frameworks/base/0001-*.patch).
#
# GmsCore uses the framework library com.android.location.provider (a required
# <uses-library>), which base_system.mk already installs; `aosp17.sh preflight` checks that it
# is still in PRODUCT_PACKAGES.
PRODUCT_PACKAGES += \
    GmsCore \
    FakeStore \
    privapp_permissions_org.microg \
    default_permissions_org.microg \
    sysconfig_org.microg

PRODUCT_SYSTEM_EXT_PROPERTIES += ro.openwsa.microg=1

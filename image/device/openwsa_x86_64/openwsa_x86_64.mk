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

# OpenWSA is a 64-bit-only x86 desktop derivative of Cuttlefish (ADR-0003, ADR-0018).
# It drops phone-only system/vendor components (telephony, RIL, NFC, biometrics,
# vibrator, IR, vconsole sensors) and enables desktop + freeform characteristics.

# System and system_ext (64-bit only, without telephony_system_ext.mk)
$(call inherit-product, $(SRC_TARGET_DIR)/product/core_64_bit_only.mk)
$(call inherit-product, $(SRC_TARGET_DIR)/product/generic_system.mk)

PRODUCT_ENFORCE_ARTIFACT_PATH_REQUIREMENTS := relaxed

$(call inherit-product, $(SRC_TARGET_DIR)/product/handheld_system_ext.mk)

# Product (desktop / large-screen layout, without telephony_product.mk or Dialer)
$(call inherit-product, $(SRC_TARGET_DIR)/product/handheld_product.mk)
$(call inherit-product-if-exists, frameworks/base/data/sounds/AllAudio.mk)
$(call inherit-product, $(SRC_TARGET_DIR)/product/large_screen_common.mk)

PRODUCT_PACKAGES += \
    initial-package-stopped-states-aosp.xml \
    preinstalled-packages-platform-aosp-product.xml \
    ThemePicker

# Vendor (Cuttlefish PC baseline: omits telephony, NFC, vibrator, consumerir,
# biometrics, identity, and motioncontext). Override sensors before inheriting
# so shared/sensors/device_vendor.mk installs the self-contained AIDL default
# APEX instead of the vconsole multihal (/dev/hvc18, /dev/hvc19) sub-HAL.
LOCAL_SENSOR_PRODUCT_PACKAGE := com.android.hardware.sensors
CF_VENDOR_NO_UWB := true
CF_VENDOR_NO_THREADNETWORK := true
DEVICE_VIRTWIFI_PORT := eth0

$(call inherit-product, device/google/cuttlefish/shared/pc/device_vendor.mk)
$(call inherit-product, packages/modules/Virtualization/apex/product_packages.mk)
$(call inherit-product, device/google/cuttlefish/vsoc_x86_64/bootloader.mk)

# Desktop form factor and freeform multi-window capability (ADR-0015, ADR-0018)
PRODUCT_CHARACTERISTICS := desktop

PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.software.freeform_window_management.xml:$(TARGET_COPY_OUT_VENDOR)/etc/permissions/android.software.freeform_window_management.xml \
    frameworks/native/data/etc/android.hardware.touchscreen.multitouch.distinct.xml:$(TARGET_COPY_OUT_VENDOR)/etc/permissions/android.hardware.touchscreen.multitouch.distinct.xml \
    frameworks/native/data/etc/aosp_excluded_hardware.xml:$(TARGET_COPY_OUT_VENDOR)/etc/permissions/aosp_excluded_hardware.xml

PRODUCT_NAME := openwsa_x86_64
PRODUCT_DEVICE := openwsa_x86_64
PRODUCT_BRAND := OpenWSA
PRODUCT_MANUFACTURER := OpenWSA
PRODUCT_MODEL := OpenWSA x86_64

PRODUCT_VENDOR_PROPERTIES += \
    ro.soc.manufacturer=$(PRODUCT_MANUFACTURER) \
    ro.soc.model=$(PRODUCT_DEVICE) \
    ro.vendor.disable_rename_eth0=true \
    ro.frp.pst=/dev/block/by-name/frp

PRODUCT_PRODUCT_PROPERTIES += \
    ro.appsearch.feature.enable_isolated_storage=true \
    ro.enable.nonprotected_appsearch_vm=true

# Default ARM64 -> x86_64 NativeBridge via Digitalis (ADR-0004).
# Inherit staged prebuilts when provided via `aosp17.sh stage --digitalis`,
# or an in-tree vendor/digitalis/prebuilts checkout.
$(call inherit-product-if-exists, device/openwsa/openwsa_x86_64/digitalis/digitalis-prebuilts.mk)
$(call inherit-product-if-exists, vendor/digitalis/prebuilts/digitalis-prebuilts.mk)

# Decoupled guest desktop integration agent, IME bridge, and vsock file provider
# (ADR-0013, ADR-0014, ADR-0015). Built independently with Android SDK/Gradle
# during M3/M4 iteration and staged as prebuilts via `aosp17.sh stage --agent`.
$(call inherit-product-if-exists, device/openwsa/openwsa_x86_64/agent/openwsa-agent-prebuilts.mk)
$(call inherit-product-if-exists, vendor/openwsa/agent/openwsa-agent-prebuilts.mk)

# Keep release builds Soong-only when RELEASE_SOONG_ONLY_CUTTLEFISH is enabled.
ifeq ($(TARGET_PRODUCT),openwsa_x86_64)
PRODUCT_SOONG_ONLY := $(RELEASE_SOONG_ONLY_CUTTLEFISH)
PRODUCT_SOONG_INCREMENTAL_ANALYSIS := $(RELEASE_SOONG_INCREMENTAL_ANALYSIS)
endif

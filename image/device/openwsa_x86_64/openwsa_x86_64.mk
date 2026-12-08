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

# Desktop-mode support booleans (config_canInternalDisplayHostDesktops /
# config_isDesktopModeSupported). Without them SecondaryDisplayPolicy forces
# Settings.Secure.MIRROR_BUILT_IN_DISPLAY=1, which makes Display.canHostTasks
# false and makes ActivityTaskSupervisor reject launches on extra displays.
PRODUCT_PACKAGE_OVERLAYS += device/openwsa/openwsa_x86_64/overlay

# WebView provider list (ADR-0025). The overlay lives in the separate static-only root
# overlay_static/frameworks/base/core/res/res/xml/config_webview_packages.xml and is
# parsed by WebViewUpdateService while SystemServer is still in startCoreServices
# (services/core/java/com/android/server/webkit/SystemImpl.java reads
# com.android.internal.R.xml.config_webview_packages). That read goes through the system
# context, whose Resources is Resources.getSystem(): LoadedApk(ActivityThread) caches it
# and ResourcesManager never attaches overlay paths to the system AssetManager, so a
# runtime overlay applied later in boot can never change the provider list.
#
# generic_system.mk sets PRODUCT_ENFORCE_RRO_TARGETS := *, so an overlay directory that is
# not excluded ships as a runtime RRO (/product/overlay/..._auto_generated_rro_product.apk,
# which the batch-11 image contains) and the early parse keeps reading AOSP's default.
# Excluding the framework-res res directory of a *separate* overlay root compiles only that
# file into framework-res.apk while the pre-existing overlay/frameworks/base/core/res/res
# values keep behaving exactly as before (runtime RRO), so freezing b12 does not silently
# change desktop/lockscreen support booleans that were never statically merged before.
PRODUCT_PACKAGE_OVERLAYS += device/openwsa/openwsa_x86_64/overlay_static

PRODUCT_ENFORCE_RRO_EXCLUDED_OVERLAYS += \
    device/openwsa/openwsa_x86_64/overlay_static/frameworks/base/core/res/res

PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.software.freeform_window_management.xml:$(TARGET_COPY_OUT_VENDOR)/etc/permissions/android.software.freeform_window_management.xml \
    frameworks/native/data/etc/android.hardware.touchscreen.multitouch.distinct.xml:$(TARGET_COPY_OUT_VENDOR)/etc/permissions/android.hardware.touchscreen.multitouch.distinct.xml \
    frameworks/native/data/etc/aosp_excluded_hardware.xml:$(TARGET_COPY_OUT_VENDOR)/etc/permissions/aosp_excluded_hardware.xml

# Host camera bridge. The Cuttlefish vendor already ships the V4L2 external camera
# provider (com.google.emulated.camera.provider.hal.v4l2) and the v4l2loopback
# module; this declares the external-camera feature so apps that gate on it see
# it, and installs external_camera_config.xml + openwsa.rc triggers. The loopback
# options live in BoardConfig.mk (BOARD_KERNEL_CMDLINE).
# Install openwsa.rc into system_ext so it runs in the `init` domain (not `vendor_init`),
# allowing early-init ro.dalvik.vm.native.bridge selection and sys.openwsa.* triggers.
PRODUCT_COPY_FILES += \
    frameworks/native/data/etc/android.hardware.camera.external.xml:$(TARGET_COPY_OUT_VENDOR)/etc/permissions/android.hardware.camera.external.xml \
    device/openwsa/openwsa_x86_64/external_camera_config.xml:$(TARGET_COPY_OUT_VENDOR)/etc/external_camera_config.xml \
    device/openwsa/openwsa_x86_64/openwsa.rc:$(TARGET_COPY_OUT_SYSTEM_EXT)/etc/init/openwsa.rc

# The agent writes frames into /dev/video10 but is not in the `camera` group (Android
# 9 dropped AID_CAMERA from the permission-to-AID map), so the node's DAC mode has to
# allow it. SELinux still restricts video_device writes to openwsa_agent through the
# neverallow carve-out in image/patches/system/sepolicy.
#
# The camera DAC rule is appended to Cuttlefish's vendor ueventd.rc by
# image/patches/device/google/cuttlefish/0001-*.patch. That file is the one the vendor
# image already installs; a PRODUCT_COPY_FILES rule for the same destination would give
# it two rules and fail the Soong graph, and a copy addressed to /odm never reached the
# image at all (batch 8 acceptance: /odm/etc/ueventd.rc absent, /dev/video10 still 0660).

# Language packs. The host's language is applied at first boot (LOCALE_INFO), which only
# changes the UI if the framework carries that locale's resources. Product variables from the
# inherited makefiles are merged with this node's own values afterwards, so this only adds
# locales; `aosp17.sh preflight` checks that the merged list still starts with en_US (the
# image default) and contains the Chinese variants.
PRODUCT_LOCALES := en_US zh_CN zh_TW zh_HK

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
    ro.enable.nonprotected_appsearch_vm=true \
    ro.openwsa.image.version=1.1.0

# Default ARM64 -> x86_64 NativeBridge via Digitalis (ADR-0004).
#
# Source integration is the supported route: `aosp17.sh sync` swaps
# frameworks/libs/binary_translation for the Digitalis android17 fork
# (OPENWSA_DIGITALIS_SOURCE=1) and this inherit builds the translator, the 21
# proxy libraries, the ARM64 guest world and the binfmt_misc runners from that
# source. The prebuilt bundle cannot be used on Android 17: its product makefile
# copies guest ELF libraries through PRODUCT_COPY_FILES, which fsgen rejects.
#
# Stock AOSP carries only enable_riscv64_to_x86_64.mk, so gate on the file
# existing; a tree synced without the overlay keeps stock Berberis (RISC-V only).
DIGITALIS_ENABLE_MK := frameworks/libs/binary_translation/enable_arm64_to_x86_64.mk
ifneq ($(wildcard $(DIGITALIS_ENABLE_MK)),)
$(call inherit-product, $(DIGITALIS_ENABLE_MK))
endif
#
# Kept for a tree that stages the upstream bundle anyway (`stage --digitalis`);
# stock AOSP carries no enable_arm64_to_x86_64.mk, so the inherit above is a
# no-op until the Digitalis fork is checked out.
$(call inherit-product-if-exists, device/openwsa/openwsa_x86_64/digitalis/digitalis-prebuilts.mk)
$(call inherit-product-if-exists, vendor/digitalis/prebuilts/digitalis-prebuilts.mk)

# Decoupled guest desktop integration agent, IME bridge, and vsock file provider
# (ADR-0013, ADR-0014, ADR-0015). Built independently with Android SDK/Gradle
# during M3/M4 iteration and staged as prebuilts via `aosp17.sh stage --agent`.
$(call inherit-product-if-exists, device/openwsa/openwsa_x86_64/agent/openwsa-agent-prebuilts.mk)
$(call inherit-product-if-exists, vendor/openwsa/agent/openwsa-agent-prebuilts.mk)

# POSIX FUSE daemon exposing --share roots at /mnt/openwsa and /storage/emulated/0/OpenWSA (ADR-0013).
ifneq ($(wildcard device/openwsa/openwsa_x86_64/sharefs/Android.bp),)
PRODUCT_PACKAGES += openwsa_sharefs
endif

# microG (ADR-0016): GmsCore, FakeStore, their permission files, and the framework patch
# staged beside them. Present unless the tree was staged with --no-microg.
$(call inherit-product-if-exists, device/openwsa/openwsa_x86_64/microg/microg-prebuilts.mk)

# The AOSP handheld baseline pulls in the NFC stack and the Bluetooth app. A desktop
# product has neither radio: ADR-0018 keeps phone-only user-space services out of the
# image. Bluetooth also crash-loops without a host HCI transport (crosvm only wires the
# virtio-consoles to sinks), so every boot paid an ART abort plus a tombstone every 25 s.
#
# This filter only sees packages added by this file: product_config.mk merges the
# inherited lists after it, and PRODUCT_PACKAGES is read-only in BoardConfig.mk, so a
# package that comes from an inherited makefile has to be removed by patching that list.
# NfcNci and Bluetooth come from APEXes anyway, so this line is effectively a no-op:
# the NFC stack is dropped by image/patches/build/make (APEX boot jar, app/APEX choice,
# nfc_extras) and image/patches/device/google/cuttlefish (the two RROs), and Bluetooth
# by defaulting the adapter off (def_bluetooth_on). Preflight re-checks all four names.
PRODUCT_PACKAGES := $(filter-out NfcNci cuttlefish_overlay_nfc Bluetooth,$(PRODUCT_PACKAGES))

# Keep release builds Soong-only when RELEASE_SOONG_ONLY_CUTTLEFISH is enabled.
ifeq ($(TARGET_PRODUCT),openwsa_x86_64)
PRODUCT_SOONG_ONLY := $(RELEASE_SOONG_ONLY_CUTTLEFISH)
PRODUCT_SOONG_INCREMENTAL_ANALYSIS := $(RELEASE_SOONG_INCREMENTAL_ANALYSIS)
endif

# Artifact path waivers for the Digitalis integration (ADR-0004).
#
# generic_system.mk requires everything installed under system/ to come from the
# system makefile itself, and rejects system-partition properties set outside it.
# The Digitalis makefile does both legitimately: it documents the native bridge
# properties, and native_bridge_support lists libblasV8 because the non-native-
# bridge variant is a required dependency of libnative_bridge_guest_libRSSupport
# (b/376873507). PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST is the waiver for
# the file; PRODUCT_ARTIFACT_PATH_REQUIREMENT_SYSPROP_ALLOWED_LIST is the narrow
# waiver for the properties (AOSP uses it for apexd.config.compressed_apex).
# Both live at the end of the file so they are collected after every inherit
# above has appended its own entries.
PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST += system/lib64/libblasV8.so
PRODUCT_ARTIFACT_PATH_REQUIREMENT_SYSPROP_ALLOWED_LIST += ro.berberis.flags ro.dalvik.vm.isa.arm64 ro.dalvik.vm.native.bridge ro.enable.native.bridge.exec

# The guest agent is a device-owned priv-app staged as an android_app_import; the
# APK lands under system/priv-app/ and the privileged-permission allowlist under
# system/etc/permissions/, both of which generic_system.mk claims. Waive exactly
# those two files instead of relaxing the whole check.
PRODUCT_ARTIFACT_PATH_REQUIREMENT_ALLOWED_LIST += \
    system/priv-app/OpenWSAAgent/OpenWSAAgent.apk \
    system/etc/permissions/privapp-permissions-openwsa-agent.xml

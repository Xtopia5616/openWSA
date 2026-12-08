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

# The kernel artifact tree is staged by `image/aosp17.sh stage` from a
# `image/kernel.sh` dist directory. It keeps the Cuttlefish prebuilt layout:
#
#   kernel/kernel-6.12        the OpenWSA bzImage, copied to $(PRODUCT_OUT)/kernel
#   kernel/*.ko               GKI modules for system_dlkm
#   kernel/vendor_dlkm/*.ko   virtual device modules for vendor_dlkm
#
# The values must be set before including the Cuttlefish board config: its
# PRODUCT_COPY_FILES entry and module lists are expanded at include time.
OPENWSA_KERNEL_DIR := device/openwsa/openwsa_x86_64/kernel
TARGET_KERNEL_USE := 6.12
SYSTEM_DLKM_SRC := $(OPENWSA_KERNEL_DIR)
KERNEL_MODULES_PATH := $(OPENWSA_KERNEL_DIR)/vendor_dlkm

include device/google/cuttlefish/vsoc_x86_64_only/BoardConfig.mk

# The OpenWSA kernel builds the early virtio drivers in, so their .ko files do
# not exist. Cuttlefish appends them to the first stage list unconditionally;
# keep only the modules this kernel actually ships, and never load
# dummy-cpufreq.ko in the first stage (ADR-0011).
BOARD_VENDOR_RAMDISK_KERNEL_MODULES := $(filter-out %/dummy-cpufreq.ko,$(wildcard $(BOARD_VENDOR_RAMDISK_KERNEL_MODULES)))

# dummy-cpufreq is a test driver whose table has two fake frequencies; once it
# loads it registers an active policy and Android derives bogus capacity from it,
# which ADR-0011 rules out. Do not ship it on any partition.
BOARD_VENDOR_KERNEL_MODULES := $(filter-out %/dummy-cpufreq.ko,$(BOARD_VENDOR_KERNEL_MODULES))

# Disable guest cpufreq MSR writes and deep ACPI C-states; idle stays on HLT.
# Must stay in sync with image/prepare-whp.py (ADR-0011).
BOARD_KERNEL_CMDLINE += intel_pstate=disable cpuidle.off=1 cpufreq.default_governor=performance

# Host camera bridge: the vendor_dlkm v4l2loopback module is loaded by dlkm_loader
# with these options (libmodprobe reads `module.param=value` from the kernel
# command line). exclusive_caps=1 makes the node advertise capture only once a
# producer holds it open, which is what the external camera provider (the
# com.google.emulated.camera.provider.hal.v4l2 APEX) needs to enumerate it as a
# camera; video_nr=10 avoids /dev/video0, which external_camera_config.xml
# conventionally ignores as an internal device. Keep in sync with
# image/prepare-whp.py.
#
# Do not add v4l2loopback.card_label: the kernel's v4l2loopback is 0.12.7, which has
# no such parameter. The option was silently ignored while `aosp17.sh preflight`
# insisted on it, so the check looked like it did something; the node keeps the
# module's default name (batch 4/5 acceptance, 2026-12-03).
BOARD_KERNEL_CMDLINE += v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10

# The external camera HAL asks for `numVideoBuffers 4` (external_camera_config.xml) and treats
# `VIDIOC_REQBUFS` returning a different count as fatal: with the module default
# (max_buffers=2) logcat shows `VIDIOC_REQBUFS expected 4 buffers, got 2 instead` ->
# `V4L configuration failed!, format:MJPG, w 640, h 480` -> the camera app reports
# "Cannot connect to camera". Keep in sync with image/prepare-whp.py and the launcher's
# build_kernel_cmdline(), which appends the same option for media prepared before this line.
BOARD_KERNEL_CMDLINE += v4l2loopback.max_buffers=4

# ARM64 native bridge (ADR-0004). Declaring the bridge architecture here is what
# makes Soong build the arm64 guest world under /system/lib64/arm64 and append
# arm64-v8a to ro.product.cpu.abilist; without it the Digitalis prebuilt bundle
# installs files the linker never consults and ARM64-only APKs fail with
# INSTALL_FAILED_NO_MATCHING_ABIS. The translator itself is staged as prebuilts
# by `image/aosp17.sh stage --digitalis`.
TARGET_NATIVE_BRIDGE_ARCH := arm64
TARGET_NATIVE_BRIDGE_ARCH_VARIANT := armv8-a
TARGET_NATIVE_BRIDGE_CPU_VARIANT := generic
TARGET_NATIVE_BRIDGE_ABI := arm64-v8a

ifeq ($(wildcard $(OPENWSA_KERNEL_DIR)/kernel-6.12),)
$(error Missing $(OPENWSA_KERNEL_DIR)/kernel-6.12. Run `bash image/aosp17.sh stage` first.)
endif
ifeq ($(wildcard $(OPENWSA_KERNEL_DIR)/*.ko),)
$(error Missing GKI modules in $(OPENWSA_KERNEL_DIR). Run `bash image/aosp17.sh stage` first.)
endif
ifeq ($(wildcard $(KERNEL_MODULES_PATH)/*.ko),)
$(error Missing virtual device modules in $(KERNEL_MODULES_PATH). Run `bash image/aosp17.sh stage` first.)
endif

# Host camera bridge: select the V4L2 external camera provider APEX variant instead
# of the built-in emulated sensor HAL so /dev/video10 is exposed to Camera2.
BOARD_BOOTCONFIG := $(filter-out androidboot.vendor.apex.com.google.emulated.camera.provider.hal=%,$(BOARD_BOOTCONFIG))
BOARD_BOOTCONFIG += androidboot.vendor.apex.com.google.emulated.camera.provider.hal=com.google.emulated.camera.provider.hal.v4l2

# Guest agent SELinux domain (staged with `aosp17.sh stage --agent`).
OPENWSA_AGENT_SEPOLICY := device/openwsa/openwsa_x86_64/agent/sepolicy
ifneq ($(wildcard $(OPENWSA_AGENT_SEPOLICY)/openwsa_agent.te),)
SYSTEM_EXT_PRIVATE_SEPOLICY_DIRS += $(OPENWSA_AGENT_SEPOLICY)
endif

# Guest FUSE sharefs SELinux domain (staged from guest/sharefs).
OPENWSA_SHAREFS_SEPOLICY := device/openwsa/openwsa_x86_64/sharefs/sepolicy
ifneq ($(wildcard $(OPENWSA_SHAREFS_SEPOLICY)/openwsa_sharefs.te),)
SYSTEM_EXT_PRIVATE_SEPOLICY_DIRS += $(OPENWSA_SHAREFS_SEPOLICY)
endif

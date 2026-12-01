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

# Disable guest cpufreq MSR writes and deep ACPI C-states; idle stays on HLT.
# Must stay in sync with image/prepare-whp.py (ADR-0011).
BOARD_KERNEL_CMDLINE += intel_pstate=disable cpuidle.off=1 cpufreq.default_governor=performance

ifeq ($(wildcard $(OPENWSA_KERNEL_DIR)/kernel-6.12),)
$(error Missing $(OPENWSA_KERNEL_DIR)/kernel-6.12. Run `bash image/aosp17.sh stage` first.)
endif
ifeq ($(wildcard $(OPENWSA_KERNEL_DIR)/*.ko),)
$(error Missing GKI modules in $(OPENWSA_KERNEL_DIR). Run `bash image/aosp17.sh stage` first.)
endif
ifeq ($(wildcard $(KERNEL_MODULES_PATH)/*.ko),)
$(error Missing virtual device modules in $(KERNEL_MODULES_PATH). Run `bash image/aosp17.sh stage` first.)
endif

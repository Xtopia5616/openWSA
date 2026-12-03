# Minimal NativeActivity-free probe: a Java shim loads the arm64 library and
# calls into it. The library does real ARM64 computation so the Berberis JIT has
# something to translate.
LOCAL_PATH := $(call my-dir)
include $(CLEAR_VARS)
LOCAL_MODULE := arm64probe
LOCAL_SRC_FILES := arm64probe.c
LOCAL_LDLIBS := -llog
include $(BUILD_SHARED_LIBRARY)

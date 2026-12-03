// ARM64-only translation probe (ADR-0004).
//
// Reports its ABI and does a short NEON/integer workload so the Berberis JIT has
// a hot region to translate. The caller then checks /proc/<pid>/maps for
// memfd:exec, which is the positive proof that translation is executing.
#include <jni.h>
#include <android/log.h>
#include <stdio.h>
#include <string.h>
#include <arm_neon.h>

#define TAG "Arm64Probe"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, TAG, __VA_ARGS__)

JNIEXPORT jstring JNICALL
Java_org_openwsa_arm64probe_Probe_abi(JNIEnv *env, jclass clazz) {
    char buf[256];
#if defined(__aarch64__)
    const char *arch = "arm64-v8a";
#elif defined(__x86_64__)
    const char *arch = "x86_64";
#else
    const char *arch = "unknown";
#endif
    snprintf(buf, sizeof(buf), "%s", arch);
    LOGI("abi=%s", buf);
    return (*env)->NewStringUTF(env, buf);
}

// Run enough integer and NEON work that the translator reaches its second gear.
JNIEXPORT jlong JNICALL
Java_org_openwsa_arm64probe_Probe_workload(JNIEnv *env, jclass clazz, jint rounds) {
    long acc = 0;
    int i;
    for (i = 0; i < rounds; i++) {
        acc += (long)(i * 3 + (i % 7));
    }

#if defined(__aarch64__)
    int32x4_t a = vdupq_n_s32(1);
    int32x4_t b = vdupq_n_s32(2);
    for (i = 0; i < rounds; i++) {
        a = vmlaq_s32(a, b, vdupq_n_s32(i & 0xff));
    }
    vst1q_s32((int32_t *)&acc, a);
#endif
    LOGI("workload rounds=%d acc=%lld", rounds, (long long)acc);
    return acc;
}

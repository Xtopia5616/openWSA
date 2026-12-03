# Application.mk / build config for the ARM64-only translation probe.
# Produces libarm64probe.so built ONLY for arm64-v8a, so the package manager
# refuses to install it on an x86_64-only image.
APP_ABI := arm64-v8a

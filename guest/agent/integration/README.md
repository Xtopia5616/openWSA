# AOSP 集成文件

由 `guest/agent/make-agent-prebuilts.ps1` 把本目录与 `build-agent.ps1` 产物合成 `--agent` 预编译包：

- `Android.bp.in`：`android_app_import`，平台签名重签 APK，装入 `/system/priv-app/OpenWSAAgent/`。
- `openwsa-agent-prebuilts.mk`：`PRODUCT_PACKAGES += OpenWSAAgent`，由设备树继承。
- `privapp-permissions-openwsa-agent.xml`：特权权限白名单。
- `sepolicy/`：`openwsa_agent` 域、`seapp_contexts`（经 `aosp17.sh stage` 一并落入设备树 `agent/sepolicy/`，由 `BoardConfig.mk` 引入 `SYSTEM_EXT_PRIVATE_SEPOLICY_DIRS`）。
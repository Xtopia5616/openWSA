# 纯 Win32 VMM 沙箱与 `ucrtbased.dll` 依赖消除实测

日期：2026-12-02  
依据：[ADR-0017](../adr/0017-vmm-sandbox-performance.md)、[vmm/crosvm/README.md](../../vmm/crosvm/README.md)

## 1. 实现摘要（`0023-windows-pure-sandbox.patch`）

- **`sandbox/build.rs` 与 `sandbox/bindings.rs`**：移除 `libsandbox.lib` 与 `ucrtd` 链接及 `prebuilts` 下载，仅保留类型与常量定义。
- **`sandbox/src/lib.rs`**：改用原生 Win32 API 构建子进程沙箱：
  - `CreateRestrictedToken(..., DISABLE_MAX_PRIVILEGE, ...)` + `SetTokenInformation(..., TokenIntegrityLevel, ...)` 设置强制完整性级别；对需加载 `user32.dll` 的子进程以 `MEDIUM` 创建，随后在 `TargetServices::get()` / `lower_token()`（与 `run_metrics`）中降级至目标策略要求的 `LOW`（`0x1000`）或 `UNTRUSTED`（`0x0000`），避免无独立 WinStation 时触发 `0xC0000142` (`STATUS_DLL_INIT_FAILED`)。
  - `CreateJobObjectW` + `JobObjectExtendedLimitInformation`（`KILL_ON_JOB_CLOSE` + `ACTIVE_PROCESS_LIMIT = 1`）+ `JobObjectBasicUIRestrictions`（`JOB_OBJECT_UILIMIT_ALL`，对共享默认桌面或含 `ui_exceptions` 的策略按需放行）。
  - 通过 `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` 仅继承显式声明的 stdout / stderr / 传输管道句柄，并通过用户 DACL 的 `SECURITY_ATTRIBUTES` 允许 broker 复制启动句柄。
- **`win_util/src/security_attributes.rs`**：`Token::from_process` / `Token::from_thread` 改为只请求 `TOKEN_QUERY`，修复低完整性受限进程调用 `SelfRelativeSecurityDescriptor::new()` 时因请求 `TOKEN_ALL_ACCESS` 触发 Win32 Error 5 (`PermissionDenied`) 的问题。

## 2. 二进制依赖与实机验证

1. **PE 依赖审计**（`dumpbin /dependents crosvm.exe`，编译特性 `all-msvc64,whpx,stats,composite-disk,gfxstream,gfxstream_display,sandbox`）：
   - 运行库仅依赖 `VCRUNTIME140.dll` 与正式版 `api-ms-win-crt-*-l1-1-0.dll`，**无 `ucrtbased.dll`**。
2. **默认多进程沙箱实机启动/停机**（`whp-digitalis` + `-EnableSandbox -QuietSerial`，2 vCPU / 3072 MiB，`gfxstream-guest-angle`）：
   - `boot_seconds`: **14.89s**（`sys.boot_completed=1`）
   - `broker_syslog.log`：`Net`、`Slirp`、`Block x2`、`Main` 子进程全部以退出码 `0` 正常退出，`stop_exit_code = 0`，`vmm_exit_code = 0`，`valid = True`。
3. **独立低完整性 GPU 进程实机试跑**（附加 `-SeparateGpuProcess`）：
   - `gpu_syslog.log` 确认 `Lowered sandbox token` 降级成功，在低完整性令牌与作业对象下完成 `gfxstream_backend.dll`（Intel Arc B390 Vulkan + ANGLE）加载、创建全部 16 路 scanout 窗口、并在 `17.64s` 完成系统启动（该模式下退出阶段独立 `gpu` 子进程销毁全部窗口耗时略超过 broker 的 3 秒设备退出宽限期）。

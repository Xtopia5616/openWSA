# 运行期新增显示的窗口全黑：只读定位

[第五批验收](2026-12-03-image-batch-5-acceptance.md)第 6 项：`openwsa display add` 之后客机侧一切正常，宿主多出的 crosvm 窗口整幅全黑。本文只做只读定位——读代码与补丁、对照验收记录，给出候选原因与下次验收的判别实验，没有在真机上复现过。

## 验收已经定死的事实

- 客机侧：新增显示为 desktop-first，`Settings` 在 display 3 上 `Displayed`，不再被 `canHostTasks=false` 拒绝。
- 宿主侧：该显示对应的窗口存在（能截到图）且两次截图一致，内容是纯黑。
- 同一时刻 display 0 的窗口正常，**且出现两条状态栏**。
- 启动参数只声明了一个显示：`displays=[[mode=windowed[432,960],dpi=[192,192],refresh-rate=60]]`（[display.rs](../../crates/launcher/src/vm/display.rs) 的 `crosvm_gpu_arg_with_fps`）。

"能截到、有尺寸、内容是黑"把"窗口没建出来"排除了；"display 0 窗口里出现两条状态栏"说明新增显示的内容在往第一个窗口里合，而不是没人画。

## 代码路径（`.artifacts/crosvm-src/crosvm`，补丁已应用）

| 步骤 | 位置 |
|---|---|
| 启动期的显示参数列表，一个条目对应一个 scanout | `devices/src/virtio/gpu/parameters.rs:58`（`display_params: Vec<DisplayParameters>`） |
| 交给 `VirtioGpu::new` | `devices/src/virtio/gpu/mod.rs:297` |
| 客机 `SET_SCANOUT` → 建立 scanout 与 surface 的对应 | `devices/src/virtio/gpu/virtio_gpu.rs:892`（`set_scanout` → `update_scanout_resource`） |
| 刷帧按 scanout 路由，只碰自己的 surface | `virtio_gpu.rs:932`（`flush_resource` 遍历 `self.scanouts`） |
| 宿主建窗口 | `gpu_display/src/gpu_display_win/mod.rs:281`（`DisplayT::create_surface`） |

关键的一处上游注释在 `gpu_display_win/mod.rs:297`：

```rust
// Gfxstream allows for attaching a window only once along the initialization, so we only
// create the surface once. See details in b/179319775.
```

这句正是"运行期再加一个窗口"会撞上的约束：gfxstream 的 Vulkan WSI 在初始化时挂窗口，之后再建的 surface 不一定拿得到可用的呈现目标。

## 三条候选

**A. gfxstream 只认初始化时的一个窗口。** 第二个窗口按普通 Win32 窗口建出来了（所以能截到），但 gfxstream 的 composer 输出仍然只进第一个窗口的 swapchain——于是窗口 1 永远黑，而两块屏的内容都叠在窗口 0 里（正好是"两条状态栏"）。上面那句上游注释支持这条。

**B. 客机没有往 scanout 1 刷帧。** composer 只有一个 target，`display add` 加的是逻辑显示，SurfaceFlinger 把它合成进主屏（同样能解释两条状态栏），宿主窗口是空的。这种情况下 `flush_resource` 根本不会被调用，与 A 的区别在于谁来背锅。

**C. 窗口创建失败或尺寸为 0。** 已被"能截到、两次一致"部分排除；`create_surface` 失败会打 `Failed to create surface`（`mod.rs:305`）并把错误抛给 GPU worker，日志里应该看得到。

## 下次验收的判别实验

1. **启动期就声明两个显示**：让 `crosvm_gpu_arg_with_fps` 生成两个 `displays=` 条目（现在硬编码一个），或手工给 crosvm 传双 display 启动。第二窗口启动即正常 → 问题在"运行期新增"；启动就黑 → A 成立，多屏在 gfxstream 下根本没通。这一步要改启动器（Rust），可以和别的启动器改动一起做。
2. **看宿主日志**：`--log-level DEBUG` 下 grep `Creating surface`、`associate with scanout`、`Failed to create surface`、`flip_to failed`。有 surface 创建但没有 flip → 指向 A；有 `ErrInvalidScanoutId` 或总线拒绝 → 指向 B。
3. **看客机侧**：`dumpsys SurfaceFlinger --display-id`、`dumpsys SurfaceFlinger` 里 display 3 有没有独立 layer、composer target 指向哪里。

这三步都不需要重编镜像，只要启动器能多传一个 display 参数。

## 修复方向

- **A 成立时**：把窗口数在启动期固定——按"最多 N 块屏"预声明 display，客机的"新增显示"只启用已存在的 scanout。这与 crosvm 的多 display 模型一致，也绕开 gfxstream 的单窗口挂载限制。
- **B 成立时**：要让 composer 把新显示的输出路由到独立 target，改动落在 gfxstream 与客机代理两侧，比 A 大一档。
- **兜底**：继续沿用 roadmap M3 里"多屏任务托管回退 Display 0"的现状，先把每应用窗口做完，多屏单独立项。

在拿到判别实验的结果前不动代码——现在改任何一个方向都有五成概率白改。

## 结论（2026-12-04）

用户定案：不再修运行期 scanout，按[ADR-0022](../adr/0022-per-app-window-frame-transport.md) 保留两种模式——单窗口继续走 gfxstream 直上屏；多窗口改为宿主窗口加客机可信虚拟显示，帧经 vsock 回传、不做编解码。上面第 1 条的判别实验只作为"预声明 N 块屏是否可行"的旁证保留，不再阻塞任何实现。

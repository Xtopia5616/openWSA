//! OpenWSA 图形化启动器的 7 个功能页面视图（立即模式 `egui` 实现）。

use std::path::Path;

use eframe::egui::{
    self, Align, Button, Color32, ComboBox, CornerRadius, Frame, Grid, Layout, Margin, RichText,
    ScrollArea, Stroke, TextEdit, Ui, Vec2,
};

use crate::components::{self, AssetKind};
use crate::doctor;
use crate::setup::{self, ItemState};

use super::backend::VmRunState;
use super::theme::{
    Palette, card_frame, danger_button, info_chip, output_frame, primary_button, section_title,
    status_pill,
};
use super::{OpenWsaApp, Page, PendingDialog};

pub const CPU_OPTIONS: &[u32] = &[2, 4, 6, 8, 12, 16];
pub const MEM_OPTIONS: &[u32] = &[2048, 3072, 4096, 6144, 8192, 12288, 16384];
pub const DISPLAY_OPTIONS: &[&str] = &["phone", "compact", "highres", "legacy"];
pub const GPU_OPTIONS: &[&str] = &["gfxstream-guest-angle", "2d"];
pub const WIN_MODE_OPTIONS: &[&str] = &["single", "multi"];
pub const FPS_OPTIONS: &[u32] = &[30, 60, 90, 120, 144, 240];
pub const CAMERA_SIZE_OPTIONS: &[&str] = &["1280x720", "960x960", "1920x1080", "640x480"];
pub const CAMERA_FPS_OPTIONS: &[u32] = &[15, 30, 60];

/// 渲染当前激活页面。
pub fn render_active_page(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    match app.active_page {
        Page::Dashboard => render_dashboard(app, ui, p),
        Page::Components => render_components(app, ui, p),
        Page::Apps => render_apps(app, ui, p),
        Page::Settings => render_settings(app, ui, p),
        Page::Devices => render_devices(app, ui, p),
        Page::Doctor => render_doctor(app, ui, p),
        Page::Logs => render_logs(app, ui, p),
    }
}

// ----------------------------------------------------------------------------
// 1. 概览与控制
// ----------------------------------------------------------------------------

fn render_dashboard(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    ScrollArea::vertical()
        .id_salt("scroll_dashboard")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;

            // ---- 卡片 0（仅未就绪时显示）：开箱引导横幅 ----
            if !app.snapshot.connected
                && let Some(host) = app.host_summary.clone()
            {
                let explicit_crosvm = (!app.settings.crosvm_path.trim().is_empty())
                    .then(|| Path::new(app.settings.crosvm_path.trim()));
                let explicit_media = (!app.settings.media_dir.trim().is_empty())
                    .then(|| Path::new(app.settings.media_dir.trim()));
                let readiness = setup::evaluate_readiness(host, explicit_crosvm, explicit_media);
                if !readiness.is_ready_to_launch() {
                    render_onboarding_banner(app, ui, p, &readiness);
                }
            }

            // ---- 卡片 1：实例控制 ----
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                // 页面标题栏右上角已经常驻同一枚运行状态徽章，这里不再重复。
                section_title(ui, p, "实例控制");

                // 当前生效配置摘要标签
                let s = &app.settings;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    info_chip(ui, p, &format!("{} 核 CPU", s.cpus));
                    info_chip(ui, p, &format!("{} MiB 内存", s.mem_mib));
                    info_chip(ui, p, &format!("显示: {}", s.display));
                    info_chip(ui, p, &format!("DPI: {}", s.dpi));
                    info_chip(ui, p, &format!("图形: {}", s.gpu));
                    info_chip(
                        ui,
                        p,
                        if s.window_mode == "multi" {
                            "多窗口模式"
                        } else {
                            "单窗口模式"
                        },
                    );
                    info_chip(ui, p, &format!("{} FPS", s.fps));
                    if s.game_mode {
                        info_chip(ui, p, "游戏模式");
                    }
                });

                ui.add_space(10.0);

                let has_managed = app.backend.has_managed_vm();
                let is_active = app.vm_state != VmRunState::Stopped || app.snapshot.connected;
                let can_stop = matches!(app.vm_state, VmRunState::Running | VmRunState::Starting)
                    || app.snapshot.connected;
                // 命令管道要等客机代理连上才可用；启动中或已停止时按钮置灰，避免必然失败的调用。
                let guest_ready = app.vm_state == VmRunState::Running || app.snapshot.connected;

                ui.horizontal_wrapped(|ui| {
                    if primary_button(ui, p, "启动 OpenWSA", !is_active).clicked() {
                        app.action_start_vm();
                    }
                    if ui.add_enabled(can_stop, Button::new("停止实例")).clicked() {
                        app.action_stop_vm();
                    }
                    if danger_button(ui, p, "强制结束", has_managed).clicked() {
                        app.backend.force_kill_vm();
                    }
                    if ui
                        .add_enabled(guest_ready, Button::new("前置系统窗口"))
                        .on_disabled_hover_text("需要先启动 OpenWSA 实例")
                        .clicked()
                    {
                        let mut args = vec!["focus".into()];
                        app.append_log_dir_arg(&mut args);
                        app.backend.run_cli_async("前置系统窗口", args, None);
                    }
                    if ui.button("刷新状态").clicked() {
                        app.set_status_bar("正在刷新实例状态...");
                        app.backend.poll_status(app.effective_log_dir());
                    }
                });
            });

            // ---- 卡片 2：快捷操作 ----
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    section_title(ui, p, "快捷操作");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("提示：支持直接将 .apk 文件拖放到窗口安装")
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                    });
                });

                // 快捷操作里的四项都要走客机命令管道，实例未就绪时置灰并给出原因。
                let guest_ready = app.vm_state == VmRunState::Running || app.snapshot.connected;
                let guest_hint = "需要先启动 OpenWSA 实例并等待启动完成";

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(guest_ready, Button::new("安装 APK..."))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        app.action_browse_and_install_apk();
                    }
                    if ui
                        .add_enabled(guest_ready, Button::new("同步开始菜单快捷方式"))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        app.action_sync_shortcuts();
                    }
                    if ui
                        .add_enabled(guest_ready, Button::new("内存气球统计"))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        let mut args = vec!["balloon".into(), "stats".into()];
                        app.append_log_dir_arg(&mut args);
                        app.backend.run_cli_async("查询内存气球统计", args, None);
                    }
                    if ui
                        .add_enabled(guest_ready, Button::new("保存快照..."))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                        && let Some(dir) = rfd::FileDialog::new()
                            .set_title("选择保存快照的目标目录")
                            .pick_folder()
                    {
                        let mut args = vec![
                            "snapshot".into(),
                            "take".into(),
                            dir.to_string_lossy().into_owned(),
                        ];
                        app.append_log_dir_arg(&mut args);
                        app.backend.run_cli_async("保存快照", args, None);
                    }
                });
            });

            // ---- 下半部：双栏（客机实时状态 / 就绪清单 + 本机环境摘要） ----
            let wide = ui.available_width() >= 760.0;
            if wide {
                ui.columns(2, |cols| {
                    // `ui.columns` 生成的列使用带 `cross_justify` 的纵向布局，多行中文会被
                    // egui 拉成两端对齐（字距稀疏）。这里换回普通纵向布局，说明文字正常折行。
                    cols[0].with_layout(Layout::top_down(Align::LEFT), |ui| {
                        render_dashboard_status_card(app, ui, p);
                    });
                    cols[1].with_layout(Layout::top_down(Align::LEFT), |ui| {
                        render_dashboard_env_card(app, ui, p);
                    });
                });
            } else {
                render_dashboard_status_card(app, ui, p);
                render_dashboard_env_card(app, ui, p);
            }
        });
}

fn render_dashboard_status_card(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if app.snapshot.connected {
            section_title(ui, p, "客机实时状态");
            let snap = app.snapshot.clone();
            Grid::new("dash_guest_status_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .striped(true)
                .show(ui, |ui| {
                    kv_row(
                        ui,
                        p,
                        "启动完成",
                        if snap.boot_completed {
                            "是（已就绪）"
                        } else {
                            "启动中..."
                        },
                    );
                    kv_row(
                        ui,
                        p,
                        "镜像版本",
                        if snap.image_version.is_empty() {
                            "-"
                        } else {
                            &snap.image_version
                        },
                    );
                    let agent_ver_text = if snap.agent_version == 0 {
                        "-".to_string()
                    } else {
                        format!("v{}", snap.agent_version)
                    };
                    kv_row(ui, p, "代理版本", &agent_ver_text);
                    kv_row(
                        ui,
                        p,
                        "构建类型",
                        if snap.build_type.is_empty() {
                            "-"
                        } else {
                            &snap.build_type
                        },
                    );
                    kv_row(
                        ui,
                        p,
                        "原生翻译",
                        if snap.native_bridge.is_empty() {
                            "-"
                        } else {
                            &snap.native_bridge
                        },
                    );
                    kv_row(ui, p, "虚拟显示数", &snap.display_count.to_string());
                    kv_row(ui, p, "已上报应用", &snap.app_count.to_string());
                    kv_row(ui, p, "待处理通知", &snap.notification_count.to_string());
                    kv_row(
                        ui,
                        p,
                        "命令管道",
                        snap.command_pipe.as_deref().unwrap_or("-"),
                    );
                });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                bridge_badge(ui, p, "输入法桥", snap.ime_ready);
                bridge_badge(ui, p, "无障碍", snap.accessibility);
                bridge_badge(ui, p, "通知桥", snap.notification);
            });
        } else {
            section_title(ui, p, "启动前就绪检查");
            let explicit_crosvm = (!app.settings.crosvm_path.trim().is_empty())
                .then(|| Path::new(app.settings.crosvm_path.trim()));
            let explicit_media = (!app.settings.media_dir.trim().is_empty())
                .then(|| Path::new(app.settings.media_dir.trim()));

            if let Some(host) = &app.host_summary {
                let readiness =
                    setup::evaluate_readiness(host.clone(), explicit_crosvm, explicit_media);
                if readiness.is_ready_to_launch() {
                    status_pill(
                        ui,
                        p.success,
                        p.success_bg,
                        "全部必要条件已就绪，可直接启动 OpenWSA",
                    );
                } else {
                    status_pill(
                        ui,
                        p.warning,
                        p.warning_bg,
                        &format!("还有 {} 项必要条件待处理", readiness.missing_count()),
                    );
                }
                ui.add_space(8.0);

                let mut jump_to: Option<Page> = None;
                for item in &readiness.items {
                    let (tag, fg, bg) = match item.state {
                        ItemState::Ready => ("就绪", p.success, p.success_bg),
                        ItemState::Warn => ("提示", p.warning, p.warning_bg),
                        ItemState::Missing => ("缺失", p.danger, p.danger_bg),
                    };
                    Frame::new()
                        .fill(p.card_subtle_bg)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                Frame::new()
                                    .fill(bg)
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(tag).size(11.5).strong().color(fg));
                                    });
                                ui.label(RichText::new(item.label).strong().color(p.text_primary));
                            });
                            ui.label(
                                RichText::new(&item.detail)
                                    .size(12.0)
                                    .color(p.text_secondary),
                            );
                            if let Some(action) = &item.action {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(format!("→ {action}")).size(12.0).color(fg),
                                    );
                                    if item.label.contains("WHP")
                                        && ui.small_button("前往启用 WHP").clicked()
                                    {
                                        jump_to = Some(Page::Doctor);
                                    } else if item.label.contains("crosvm")
                                        || item.label.contains("镜像")
                                        || item.label.contains("GPU")
                                    {
                                        if ui.small_button("获取 / 导入").clicked() {
                                            jump_to = Some(Page::Components);
                                        }
                                        if (item.label.contains("crosvm")
                                            || item.label.contains("镜像"))
                                            && ui.small_button("手动指定").clicked()
                                        {
                                            jump_to = Some(Page::Settings);
                                        }
                                    }
                                });
                            }
                        });
                    ui.add_space(4.0);
                }
                if let Some(page) = jump_to {
                    app.switch_page(page);
                }
            } else {
                ui.label(RichText::new("正在检测本机环境与运行时组件...").color(p.text_secondary));
            }
        }
    });
}

fn render_dashboard_env_card(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            section_title(ui, p, "本机运行环境摘要");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("查看完整诊断 →").clicked() {
                    app.switch_page(Page::Doctor);
                }
            });
        });

        if let Some(report) = &app.doctor_report {
            Grid::new("dash_env_grid")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .striped(true)
                .show(ui, |ui| {
                    for (k, v) in &report.facts {
                        if matches!(k.as_str(), "OS" | "CPU" | "Memory" | "WHP" | "Vulkan") {
                            let one_line = v.replace('\n', " / ");
                            kv_row(ui, p, k, &one_line);
                        }
                    }
                });
            ui.add_space(8.0);
            let (fg, bg) = if report.has_failure() {
                (p.danger, p.danger_bg)
            } else {
                (p.success, p.success_bg)
            };
            Frame::new()
                .fill(bg)
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(&report.summary).size(12.5).color(fg));
                });
        } else {
            ui.label(RichText::new("正在收集本机硬件与虚拟化信息...").color(p.text_secondary));
        }
    });
}

fn kv_row(ui: &mut Ui, p: &Palette, key: &str, value: &str) {
    ui.label(RichText::new(key).strong().color(p.text_secondary));
    ui.add(egui::Label::new(RichText::new(value).color(p.text_primary)).wrap());
    ui.end_row();
}

fn bridge_badge(ui: &mut Ui, p: &Palette, name: &str, ready: bool) {
    let (fg, bg, suffix) = if ready {
        (p.success, p.success_bg, "就绪")
    } else {
        (p.neutral, p.neutral_bg, "未就绪")
    };
    status_pill(ui, fg, bg, &format!("{name}: {suffix}"));
}

fn render_onboarding_banner(
    app: &mut OpenWsaApp,
    ui: &mut Ui,
    p: &Palette,
    readiness: &setup::ReadinessReport,
) {
    let total_steps = 4usize;
    let done_steps = usize::from(readiness.host.windows_ok)
        + usize::from(readiness.host.whp_available)
        + usize::from(readiness.crosvm_path.is_some())
        + usize::from(readiness.media_dir.is_some());
    let progress = done_steps as f32 / total_steps as f32;

    Frame::new()
        .fill(p.card_bg)
        .stroke(Stroke::new(1.5, p.accent))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                section_title(ui, p, "首次使用引导 · 补齐运行组件即可开箱启动");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    status_pill(
                        ui,
                        p.accent_text,
                        p.sidebar_active,
                        &format!("就绪进度 {done_steps} / {total_steps}"),
                    );
                });
            });
            ui.add(
                egui::ProgressBar::new(progress)
                    .desired_height(6.0)
                    .fill(p.accent),
            );
            ui.add_space(6.0);

            let mut missing_labels = Vec::new();
            if !readiness.host.whp_available {
                missing_labels.push("WHP 虚拟化平台");
            }
            if readiness.crosvm_path.is_none() {
                missing_labels.push("VMM 引擎 (crosvm.exe)");
            }
            if readiness.media_dir.is_none() {
                missing_labels.push("Android 系统镜像");
            }
            ui.label(
                RichText::new(format!(
                    "当前还缺少：{}。你可以直接从 GitHub Releases 下载整合包，或拖入本地 .zip / crosvm.exe 自动安装。",
                    missing_labels.join("、")
                ))
                .size(12.5)
                .color(p.text_secondary),
            );
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                if !readiness.host.whp_available
                    && primary_button(ui, p, "一键启用 WHP (管理员)", true).clicked()
                {
                    app.pending_dialog = Some(PendingDialog::EnableWhp);
                }
                if (readiness.crosvm_path.is_none() || readiness.media_dir.is_none())
                    && primary_button(ui, p, "前往组件中心（下载 / 导入）", true).clicked()
                {
                    app.switch_page(Page::Components);
                }
                if (readiness.crosvm_path.is_none() || readiness.media_dir.is_none())
                    && ui.button("直接导入离线包 (.zip / .tar.gz)...").clicked()
                {
                    app.action_browse_import_archive();
                }
                if ui.button("打开安装目录").clicked() {
                    app.action_open_install_dir();
                }
            });
        });
}

// ----------------------------------------------------------------------------
// 1.5 组件与下载（开箱即用核心入口）
// ----------------------------------------------------------------------------

fn render_components(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    let explicit_crosvm = (!app.settings.crosvm_path.trim().is_empty())
        .then(|| Path::new(app.settings.crosvm_path.trim()));
    let explicit_media = (!app.settings.media_dir.trim().is_empty())
        .then(|| Path::new(app.settings.media_dir.trim()));
    let crosvm_path = crate::vm::detect_crosvm_path(explicit_crosvm);
    let gfx_path = setup::detect_gfxstream_dll(crosvm_path.as_deref());
    let media_path = crate::vm::detect_media_dir(explicit_media);
    let install_root = components::install_root_dir();
    let busy = app.backend.is_component_busy();

    ScrollArea::vertical()
        .id_salt("scroll_components")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;

            // ---- 活动任务进度条（下载 / 解压 / 部署时显示） ----
            if let Some(prog) = app.component_progress.clone() {
                Frame::new()
                    .fill(p.card_bg)
                    .stroke(Stroke::new(1.5, p.accent))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            status_pill(ui, p.accent_text, p.sidebar_active, prog.stage.label());
                            ui.label(
                                RichText::new(&prog.label)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if danger_button(ui, p, "取消", true).clicked() {
                                    app.backend.cancel_component_task();
                                }
                            });
                        });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(&prog.detail)
                                .size(12.5)
                                .color(p.text_secondary),
                        );
                        ui.add_space(4.0);
                        let bar = if let Some(total) = prog.total_bytes.filter(|&t| t > 0) {
                            let frac = (prog.downloaded_bytes as f32 / total as f32).clamp(0.0, 1.0);
                            egui::ProgressBar::new(frac)
                                .show_percentage()
                                .desired_height(14.0)
                                .fill(p.accent)
                        } else {
                            egui::ProgressBar::new(0.45)
                                .animate(true)
                                .text(prog.stage.label())
                                .desired_height(14.0)
                                .fill(p.accent)
                        };
                        ui.add(bar);
                    });
            }

            // ---- 最近一次安装结果反馈 ----
            if let Some((ok, msg)) = app.component_last_result.clone() {
                let (fg, bg) = if ok {
                    (p.success, p.success_bg)
                } else {
                    (p.danger, p.danger_bg)
                };
                Frame::new()
                    .fill(bg)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(if ok { "✓ 组件安装成功" } else { "⚠ 组件安装未完成" })
                                    .strong()
                                    .color(fg),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("关闭提示").clicked() {
                                    app.component_last_result = None;
                                }
                            });
                        });
                        ui.add(egui::Label::new(RichText::new(msg).size(12.0).color(fg)).wrap());
                    });
            }

            // ---- 卡片 1：运行时组件状态与一键导入 ----
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    section_title(ui, p, "本机运行时组件状态");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("默认部署目录：{}", install_root.display()))
                                .size(11.5)
                                .color(p.text_secondary),
                        );
                    });
                });

                render_component_status_row(
                    ui,
                    p,
                    "VMM 引擎 (crosvm.exe)",
                    true,
                    crosvm_path.as_deref(),
                    "必需 · 负责在 Windows Hypervisor Platform 上运行安卓虚拟机",
                );
                render_component_status_row(
                    ui,
                    p,
                    "GPU 硬件加速 (gfxstream_backend.dll)",
                    false,
                    gfx_path.as_deref(),
                    "推荐 · 开启 Vulkan/ANGLE 硬件渲染；缺失时可在设置里回退 2d 模式",
                );
                render_component_status_row(
                    ui,
                    p,
                    "Android 系统镜像 (media/)",
                    true,
                    media_path.as_deref(),
                    "必需 · 含 kernel / initrd.img / cmdline.txt / os.cdisk",
                );

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if primary_button(ui, p, "导入离线整合包 / 压缩包 (.zip)...", !busy).clicked() {
                        app.action_browse_import_archive();
                    }
                    if ui
                        .add_enabled(!busy, Button::new("导入 crosvm.exe..."))
                        .clicked()
                    {
                        app.action_browse_import_crosvm();
                    }
                    if ui
                        .add_enabled(!busy, Button::new("导入镜像目录..."))
                        .clicked()
                    {
                        app.action_browse_import_media_dir();
                    }
                    if ui.button("打开安装目录").clicked() {
                        app.action_open_install_dir();
                    }
                    if ui.button("重新检测").clicked() {
                        app.backend.run_doctor();
                        app.set_status_bar("已重新扫描本机组件状态");
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "提示：也可以直接把下载好的 .zip / .tar.gz 压缩包或 crosvm.exe 拖放到本窗口，启动器会自动识别并部署到默认目录。",
                    )
                    .size(12.0)
                    .color(p.text_secondary),
                );
            });

            // ---- 卡片 2：从 GitHub Releases 在线下载 ----
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    section_title(ui, p, "从 GitHub Releases 在线获取");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let slug = components::effective_repo(&app.settings_draft.release_repo);
                        status_pill(ui, p.neutral, p.neutral_bg, &format!("仓库：{slug}"));
                    });
                });

                let field_w = (ui.available_width() - 180.0).clamp(220.0, 480.0);
                Grid::new("comp_release_cfg_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(RichText::new("GitHub 仓库").color(p.text_secondary));
                        ui.add(
                            TextEdit::singleline(&mut app.settings_draft.release_repo)
                                .hint_text("格式：owner/repo 或 https://github.com/owner/repo")
                                .desired_width(field_w),
                        );
                        ui.end_row();

                        ui.label(RichText::new("下载镜像前缀").color(p.text_secondary));
                        ui.add(
                            TextEdit::singleline(&mut app.settings_draft.release_mirror)
                                .hint_text("可选：网络受限时填写加速前缀，如 https://gh-proxy.com/，留空直连")
                                .desired_width(field_w),
                        );
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let check_label = if app.release_loading {
                        "正在查询最新版本..."
                    } else {
                        "检查最新发布"
                    };
                    if primary_button(ui, p, check_label, !app.release_loading).clicked() {
                        app.action_check_releases();
                    }
                    if ui.button("浏览器打开 Releases").clicked() {
                        app.persist_release_source();
                        let url = components::releases_page_url(&app.settings.release_repo);
                        app.action_open_url(&url);
                    }
                    if ui.button("打开项目主页").clicked() {
                        app.persist_release_source();
                        let url = components::repo_home_url(&app.settings.release_repo);
                        app.action_open_url(&url);
                    }
                });

                if let Some(err) = app.release_error.clone() {
                    ui.add_space(8.0);
                    Frame::new()
                        .fill(p.warning_bg)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("提示：{err}"))
                                        .size(12.0)
                                        .color(p.warning),
                                )
                                .wrap(),
                            );
                        });
                }

                if let Some(info) = app.release_info.clone() {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("版本：{} ({})", info.name, info.tag_name))
                                .strong()
                                .color(p.text_primary),
                        );
                        if info.prerelease {
                            status_pill(ui, p.warning, p.warning_bg, "预览版");
                        }
                        if !info.published_at.is_empty() {
                            ui.label(
                                RichText::new(format!("发布时间：{}", info.published_at))
                                    .size(12.0)
                                    .color(p.text_secondary),
                            );
                        }
                        if ui.small_button("查看发布说明 →").clicked() {
                            app.action_open_url(&info.html_url);
                        }
                    });
                    ui.add_space(6.0);

                    if info.assets.is_empty() {
                        ui.label(
                            RichText::new("该 Release 暂未上传可下载附件，请检查发布页或改用下方离线导入。")
                                .size(12.0)
                                .color(p.text_secondary),
                        );
                    } else {
                        for asset in &info.assets {
                            Frame::new()
                                .fill(p.card_subtle_bg)
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        let (tag_fg, tag_bg) = match asset.kind {
                                            AssetKind::AllInOne => (p.success, p.success_bg),
                                            AssetKind::VmmRuntime | AssetKind::SystemImage => {
                                                (p.accent_text, p.sidebar_active)
                                            }
                                            AssetKind::Launcher | AssetKind::Other => {
                                                (p.neutral, p.neutral_bg)
                                            }
                                        };
                                        Frame::new()
                                            .fill(tag_bg)
                                            .corner_radius(CornerRadius::same(4))
                                            .inner_margin(Margin::symmetric(6, 2))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(asset.kind.label())
                                                        .size(11.0)
                                                        .strong()
                                                        .color(tag_fg),
                                                );
                                            });
                                        ui.label(
                                            RichText::new(&asset.name)
                                                .strong()
                                                .color(p.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(components::format_size(asset.size))
                                                .size(12.0)
                                                .color(p.text_secondary),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let installable =
                                                asset.kind.is_recommended_installable()
                                                    || components::is_supported_archive(Path::new(
                                                        &asset.name,
                                                    ));
                                            if installable {
                                                if primary_button(ui, p, "下载并安装", !busy)
                                                    .clicked()
                                                {
                                                    app.action_download_asset(
                                                        &asset.download_url,
                                                        Some(asset.size),
                                                        &asset.name,
                                                    );
                                                }
                                            } else if ui.button("浏览器下载").clicked() {
                                                app.action_open_url(&asset.download_url);
                                            }
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    }
                }
            });

            // ---- 卡片 3：自定义直链下载 & 本地源码构建指引 ----
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                section_title(ui, p, "自定义直链下载（网盘直链 / 内网镜像 / 私有发布）");
                ui.horizontal(|ui| {
                    let url_w = (ui.available_width() - 140.0).max(220.0);
                    ui.add(
                        TextEdit::singleline(&mut app.direct_download_url)
                            .hint_text("粘贴 .zip / .tar.gz / crosvm.exe 的 HTTP/HTTPS 直链...")
                            .desired_width(url_w),
                    );
                    if primary_button(ui, p, "下载并安装", !busy).clicked() {
                        app.action_download_direct_url();
                    }
                });

                ui.add_space(10.0);
                egui::CollapsingHeader::new(
                    RichText::new("开源开发者指南：从本机源码编译 crosvm 与打包发行包")
                        .size(13.0)
                        .color(p.text_primary),
                )
                .default_open(crosvm_path.is_none() && app.release_info.is_none())
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "如果你正在本地克隆源码开发，可在仓库根目录的 PowerShell 中执行以下命令：",
                        )
                        .size(12.0)
                        .color(p.text_secondary),
                    );
                    ui.add_space(4.0);
                    render_copyable_cmd_row(
                        ui,
                        p,
                        "1. 编译 crosvm.exe（WHP 后端）：",
                        r".\tools\m0\build-crosvm.ps1",
                        app,
                    );
                    render_copyable_cmd_row(
                        ui,
                        p,
                        "2. 一键部署并注册快捷方式：",
                        r".\tools\installer\install-openwsa.ps1",
                        app,
                    );
                    render_copyable_cmd_row(
                        ui,
                        p,
                        "3. 打包 GitHub Release 整合包：",
                        r".\tools\installer\pack-release.ps1",
                        app,
                    );
                });
            });
        });
}

fn render_component_status_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    required: bool,
    resolved: Option<&Path>,
    hint: &str,
) {
    let (tag, fg, bg, detail) = match resolved {
        Some(path) => (
            "已就绪",
            p.success,
            p.success_bg,
            path.display().to_string(),
        ),
        None if required => ("缺失", p.danger, p.danger_bg, hint.to_string()),
        None => ("可选", p.warning, p.warning_bg, hint.to_string()),
    };
    Frame::new()
        .fill(p.card_subtle_bg)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                Frame::new()
                    .fill(bg)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(RichText::new(tag).size(11.5).strong().color(fg));
                    });
                ui.label(RichText::new(title).strong().color(p.text_primary));
            });
            ui.add(
                egui::Label::new(RichText::new(detail).size(12.0).color(p.text_secondary)).wrap(),
            );
        });
    ui.add_space(4.0);
}

fn render_copyable_cmd_row(ui: &mut Ui, p: &Palette, desc: &str, cmd: &str, app: &mut OpenWsaApp) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(desc).size(12.0).color(p.text_secondary));
        Frame::new()
            .fill(p.card_subtle_bg)
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(cmd)
                        .monospace()
                        .size(12.0)
                        .color(p.text_primary),
                );
            });
        if ui.small_button("复制").clicked() {
            ui.ctx().copy_text(cmd.to_string());
            app.set_status_bar(format!("✓ 已复制命令：{cmd}"));
        }
    });
    ui.add_space(3.0);
}

// ----------------------------------------------------------------------------
// 2. 应用管理
// ----------------------------------------------------------------------------

fn render_apps(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    // 顶部工具栏
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("搜索应用：").color(p.text_secondary));
            let search_w = (ui.available_width() - 330.0).clamp(160.0, 360.0);
            ui.add(
                TextEdit::singleline(&mut app.app_search)
                    .hint_text("输入应用名称或包名实时过滤...")
                    .desired_width(search_w),
            );
            if !app.app_search.is_empty()
                && ui.small_button("✕").on_hover_text("清空搜索").clicked()
            {
                app.app_search.clear();
            }
            let guest_ready = app.vm_state == VmRunState::Running || app.snapshot.connected;
            let guest_hint = "需要先启动 OpenWSA 实例并等待启动完成";
            if ui
                .add_enabled(guest_ready, Button::new("刷新列表"))
                .on_disabled_hover_text(guest_hint)
                .clicked()
            {
                app.set_status_bar("正在拉取客机应用列表...");
                app.backend.refresh_apps(app.effective_log_dir());
            }
            if primary_button(ui, p, "安装 APK...", guest_ready)
                .on_disabled_hover_text(guest_hint)
                .clicked()
            {
                app.action_browse_and_install_apk();
            }
            if ui
                .add_enabled(guest_ready, Button::new("同步快捷方式"))
                .on_disabled_hover_text(guest_hint)
                .clicked()
            {
                app.action_sync_shortcuts();
            }
        });
    });

    ui.add_space(10.0);

    // 过滤后的应用列表
    let query = app.app_search.trim().to_ascii_lowercase();
    let filtered: Vec<(String, String)> = app
        .all_apps
        .iter()
        .filter(|(label, pkg)| {
            query.is_empty()
                || label.to_ascii_lowercase().contains(&query)
                || pkg.to_ascii_lowercase().contains(&query)
        })
        .cloned()
        .collect();

    let mut double_clicked_pkg: Option<String> = None;

    // 列表主卡片（占满中间剩余高度）。
    // 预留量 = 列表卡片的上下内边距 28 + 卡片间距 10 + 底部操作卡片（按钮 30 + 内边距 28）。
    // 原先的 76 少算了卡片自身的内边距，底部按钮会被状态栏遮住一半。
    let bottom_bar_reserve = 100.0;
    let list_height = (ui.available_height() - bottom_bar_reserve).max(160.0);

    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(list_height);

        // 表头
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "已安装应用（{} / {}）",
                    filtered.len(),
                    app.all_apps.len()
                ))
                .strong()
                .color(p.text_primary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("双击条目即可启动应用；支持直接拖放 .apk 安装")
                        .size(12.0)
                        .color(p.text_secondary),
                );
            });
        });
        ui.separator();

        if filtered.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                let guest_ready = app.vm_state == VmRunState::Running || app.snapshot.connected;
                let msg = if !app.all_apps.is_empty() {
                    "没有匹配当前搜索条件的应用。"
                } else if guest_ready {
                    "尚未取到应用列表。点击「刷新列表」重试，或确认客机代理已连上。"
                } else {
                    "暂无应用列表。请先启动 OpenWSA 实例，然后点击「刷新列表」。"
                };
                ui.label(RichText::new(msg).color(p.text_secondary));
            });
        } else {
            let row_scroll_h = (list_height - 46.0).max(120.0);
            ScrollArea::vertical()
                .id_salt("scroll_apps_table")
                .max_height(row_scroll_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let total_w = ui.available_width();
                    let name_w = (total_w * 0.38).clamp(180.0, 320.0);

                    for (idx, (label, pkg)) in filtered.iter().enumerate() {
                        let selected = app.selected_app_pkg.as_deref() == Some(pkg.as_str());
                        let row_bg = if selected {
                            p.sidebar_active
                        } else if idx % 2 == 1 {
                            p.card_subtle_bg
                        } else {
                            Color32::TRANSPARENT
                        };

                        let resp = Frame::new()
                            .fill(row_bg)
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [name_w, 18.0],
                                        egui::Label::new(RichText::new(label).strong().color(
                                            if selected {
                                                p.accent_text
                                            } else {
                                                p.text_primary
                                            },
                                        ))
                                        .truncate(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(pkg)
                                                .monospace()
                                                .size(12.5)
                                                .color(p.text_secondary),
                                        )
                                        .truncate(),
                                    );
                                });
                            })
                            .response
                            .interact(egui::Sense::click());

                        if resp.clicked() {
                            app.selected_app_pkg = Some(pkg.clone());
                        }
                        if resp.double_clicked() {
                            app.selected_app_pkg = Some(pkg.clone());
                            double_clicked_pkg = Some(pkg.clone());
                        }
                    }
                });
        }
    });

    if let Some(pkg) = double_clicked_pkg {
        app.launch_app_pkg(&pkg, false);
    }

    ui.add_space(10.0);

    // 底部操作栏
    let has_sel = app.selected_app_pkg.is_some();
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            if primary_button(ui, p, "启动应用", has_sel).clicked()
                && let Some(pkg) = app.selected_app_pkg.clone()
            {
                app.launch_app_pkg(&pkg, false);
            }
            if ui
                .add_enabled(has_sel, Button::new("独立窗口启动"))
                .clicked()
                && let Some(pkg) = app.selected_app_pkg.clone()
            {
                app.launch_app_pkg(&pkg, true);
            }
            if danger_button(ui, p, "强制停止", has_sel).clicked()
                && let Some(pkg) = app.selected_app_pkg.clone()
            {
                let mut args = vec!["kill".into(), pkg.clone()];
                app.append_log_dir_arg(&mut args);
                app.backend
                    .run_cli_async(format!("停止应用 {pkg}"), args, None);
            }
            if ui.add_enabled(has_sel, Button::new("复制包名")).clicked()
                && let Some(pkg) = app.selected_app_pkg.clone()
            {
                ui.ctx().copy_text(pkg.clone());
                app.set_status_bar(format!("✓ 已复制包名：{pkg}"));
            }
            if let Some(pkg) = &app.selected_app_pkg {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("已选中：{pkg}"))
                            .monospace()
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                });
            }
        });
    });
}

// ----------------------------------------------------------------------------
// 3. 启动设置
// ----------------------------------------------------------------------------

fn render_settings(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    let dirty = app.settings_draft != app.settings;

    // 底部保存栏常驻可见：原先它排在四张卡片之后，窗口默认高度下要滚到底才能保存，
    // 「存在未保存的修改」提示也跟着一起被藏起来。滚动区先让出这一栏的高度。
    let footer_h = 72.0;
    let scroll_h = (ui.available_height() - footer_h).max(160.0);

    ScrollArea::vertical()
        .id_salt("scroll_settings")
        .max_height(scroll_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;

            // ---- 1. 计算资源与显示 ----
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                section_title(ui, p, "计算资源与显示");

                Grid::new("settings_compute_grid")
                    .num_columns(4)
                    .spacing([14.0, 10.0])
                    .show(ui, |ui| {
                        // Row 1: CPU + 内存
                        ui.label(RichText::new("CPU 核数").color(p.text_secondary));
                        let cpu_cur = app.settings_draft.cpus;
                        ComboBox::from_id_salt("cmb_cpus")
                            .width(150.0)
                            .selected_text(format!("{cpu_cur} 核"))
                            .show_ui(ui, |ui| {
                                for &v in CPU_OPTIONS {
                                    ui.selectable_value(
                                        &mut app.settings_draft.cpus,
                                        v,
                                        format!("{v} 核"),
                                    );
                                }
                                if !CPU_OPTIONS.contains(&cpu_cur) {
                                    ui.selectable_value(
                                        &mut app.settings_draft.cpus,
                                        cpu_cur,
                                        format!("{cpu_cur} 核 (自定义)"),
                                    );
                                }
                            });

                        ui.label(RichText::new("内存 (MiB)").color(p.text_secondary));
                        let mem_cur = app.settings_draft.mem_mib;
                        ComboBox::from_id_salt("cmb_mem")
                            .width(170.0)
                            .selected_text(format!("{mem_cur} MiB"))
                            .show_ui(ui, |ui| {
                                for &v in MEM_OPTIONS {
                                    ui.selectable_value(
                                        &mut app.settings_draft.mem_mib,
                                        v,
                                        format!("{v} MiB"),
                                    );
                                }
                                if !MEM_OPTIONS.contains(&mem_cur) {
                                    ui.selectable_value(
                                        &mut app.settings_draft.mem_mib,
                                        mem_cur,
                                        format!("{mem_cur} MiB (自定义)"),
                                    );
                                }
                            });
                        ui.end_row();

                        // Row 2: 显示预设 + DPI
                        ui.label(RichText::new("显示预设").color(p.text_secondary));
                        ComboBox::from_id_salt("cmb_display")
                            .width(150.0)
                            .selected_text(&app.settings_draft.display)
                            .show_ui(ui, |ui| {
                                for &opt in DISPLAY_OPTIONS {
                                    ui.selectable_value(
                                        &mut app.settings_draft.display,
                                        opt.to_string(),
                                        opt,
                                    );
                                }
                            });

                        ui.label(RichText::new("DPI (auto/数值)").color(p.text_secondary));
                        ui.add(
                            TextEdit::singleline(&mut app.settings_draft.dpi)
                                .hint_text("auto 或 72..1000")
                                .desired_width(170.0),
                        );
                        ui.end_row();

                        // Row 3: 图形渲染 + 窗口模式
                        ui.label(RichText::new("图形渲染").color(p.text_secondary));
                        ComboBox::from_id_salt("cmb_gpu")
                            .width(190.0)
                            .selected_text(&app.settings_draft.gpu)
                            .show_ui(ui, |ui| {
                                for &opt in GPU_OPTIONS {
                                    ui.selectable_value(
                                        &mut app.settings_draft.gpu,
                                        opt.to_string(),
                                        opt,
                                    );
                                }
                            });

                        ui.label(RichText::new("窗口模式").color(p.text_secondary));
                        ComboBox::from_id_salt("cmb_win_mode")
                            .width(170.0)
                            .selected_text(if app.settings_draft.window_mode == "multi" {
                                "multi（每应用独立窗口）"
                            } else {
                                "single（单窗口直出）"
                            })
                            .show_ui(ui, |ui| {
                                for &opt in WIN_MODE_OPTIONS {
                                    let label = if opt == "multi" {
                                        "multi（每应用独立窗口）"
                                    } else {
                                        "single（单窗口直出）"
                                    };
                                    ui.selectable_value(
                                        &mut app.settings_draft.window_mode,
                                        opt.to_string(),
                                        label,
                                    );
                                }
                            });
                        ui.end_row();

                        // Row 4: 刷新率
                        ui.label(RichText::new("刷新率 (FPS)").color(p.text_secondary));
                        let fps_cur = app.settings_draft.fps;
                        ComboBox::from_id_salt("cmb_fps")
                            .width(150.0)
                            .selected_text(format!("{fps_cur} FPS"))
                            .show_ui(ui, |ui| {
                                for &v in FPS_OPTIONS {
                                    ui.selectable_value(
                                        &mut app.settings_draft.fps,
                                        v,
                                        format!("{v} FPS"),
                                    );
                                }
                                if !FPS_OPTIONS.contains(&fps_cur) {
                                    ui.selectable_value(
                                        &mut app.settings_draft.fps,
                                        fps_cur,
                                        format!("{fps_cur} FPS (自定义)"),
                                    );
                                }
                            });
                        ui.end_row();
                    });
            });

            // ---- 2. 镜像、VMM 与目录路径 ----
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                section_title(ui, p, "镜像、VMM 与目录路径（留空则自动探测）");

                let edit_w = (ui.available_width() - 200.0).max(200.0);

                path_picker_row(
                    ui,
                    p,
                    "镜像目录",
                    &mut app.settings_draft.media_dir,
                    "留空自动探测（./media 或安装目录）",
                    edit_w,
                    PathPickMode::Folder("选择 OpenWSA 导出的镜像目录"),
                );
                path_picker_row(
                    ui,
                    p,
                    "crosvm.exe",
                    &mut app.settings_draft.crosvm_path,
                    "留空自动探测 crosvm.exe",
                    edit_w,
                    PathPickMode::File("选择 crosvm.exe", "可执行文件", &["exe"]),
                );
                path_picker_row(
                    ui,
                    p,
                    "日志目录",
                    &mut app.settings_draft.log_dir,
                    "留空默认使用镜像目录下 logs/",
                    edit_w,
                    PathPickMode::Folder("选择日志与运行状态目录"),
                );
                path_picker_row(
                    ui,
                    p,
                    "键位映射",
                    &mut app.settings_draft.keymap_path,
                    "可选：gameDroid .toml 键位文件",
                    edit_w,
                    PathPickMode::File("选择键位映射配置文件", "TOML 键位文件", &["toml"]),
                );
                path_picker_row(
                    ui,
                    p,
                    "恢复快照",
                    &mut app.settings_draft.restore_snapshot,
                    "可选：运行时快照目录",
                    edit_w,
                    PathPickMode::Folder("选择要恢复的快照目录"),
                );

                // 共享目录（追加模式）
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [90.0, 24.0],
                        egui::Label::new(RichText::new("共享目录").color(p.text_secondary)),
                    );
                    ui.add(
                        TextEdit::singleline(&mut app.settings_draft.share_dirs)
                            .hint_text("格式: 别名=目录;别名2=目录2")
                            .desired_width(edit_w),
                    );
                    if ui.button("添加...").clicked()
                        && let Some(dir) = rfd::FileDialog::new()
                            .set_title("选择要共享给客机的宿主目录")
                            .pick_folder()
                    {
                        let name = dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("share")
                            .replace([';', '=', ' '], "_");
                        let entry = format!("{name}={}", dir.to_string_lossy());
                        let cur = app.settings_draft.share_dirs.trim();
                        if cur.is_empty() {
                            app.settings_draft.share_dirs = entry;
                        } else {
                            app.settings_draft.share_dirs = format!("{cur};{entry}");
                        }
                    }
                });
            });

            // ---- 3. 功能与性能开关 ----
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                section_title(ui, p, "功能与性能开关");

                let s = &mut app.settings_draft;
                ui.columns(3, |cols| {
                    cols[0].checkbox(&mut s.host_ime, "宿主输入法上屏桥");
                    cols[0].checkbox(&mut s.host_proxy, "同步宿主 HTTP 代理");
                    cols[0].checkbox(&mut s.balloon_page_reporting, "气球空闲页回收");
                    cols[0].checkbox(&mut s.fair_mode, "公平模式键位校验");

                    cols[1].checkbox(&mut s.clipboard_enabled, "剪贴板双向同步");
                    cols[1].checkbox(&mut s.enable_sensors, "启用虚拟传感器");
                    cols[1].checkbox(&mut s.fixed_memory, "固定内存模式");
                    cols[1].checkbox(&mut s.keep_running, "启动后保持运行");

                    cols[2].checkbox(&mut s.mic_capture, "麦克风音频采集");
                    cols[2].checkbox(&mut s.camera_auto, "启动时自动开启摄像头");
                    cols[2].checkbox(&mut s.enable_sandbox, "启用 VMM 进程沙箱");
                    cols[2].checkbox(&mut s.game_mode, "游戏模式 (高优先级)");
                    cols[2].checkbox(&mut s.minimize_to_tray, "关闭窗口最小化到托盘");
                });
                ui.label(
                    RichText::new(
                        "「启动时自动开启摄像头」会让物理摄像头指示灯常亮：开机即把宿主摄像头推成客机视频流；\
                         关闭时客机相机应用需要先在「摄像头桥接」里点「启动视频流」（或执行 openwsa camera stream）。",
                    )
                    .color(p.text_secondary)
                    .small(),
                );
                if s.camera_auto {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("推流分辨率：").color(p.text_secondary));
                        let cur = s.camera_auto_size.clone();
                        ComboBox::from_id_salt("cmb_camera_auto_size")
                            .width(120.0)
                            .selected_text(if cur.is_empty() {
                                "1280x720".to_string()
                            } else {
                                cur.clone()
                            })
                            .show_ui(ui, |ui| {
                                for opt in CAMERA_SIZE_OPTIONS {
                                    ui.selectable_value(
                                        &mut s.camera_auto_size,
                                        opt.to_string(),
                                        *opt,
                                    );
                                }
                            });
                        ui.label(
                            RichText::new(
                                "外接摄像头 HAL 只报生产者写帧的那一档：这里选多大，客机相机应用就只有多大。\
                                 1280x720 是 16:9，客机预览会铺满整宽（默认）；960x960 是 1:1，\
                                 实测会让相机应用反复重开会话，不建议日常用；1920x1080 更清晰但更吃解码；\
                                 640x480 是 4:3。帧率上限都受宿主采集限制（约 12–15 fps）。",
                            )
                            .color(p.text_secondary)
                            .small(),
                        );
                    });
                }
            });

        });

    ui.add_space(8.0);
    render_settings_action_bar(app, ui, p, dirty);
}

/// 设置页常驻底部操作栏：保存、推荐、恢复默认，以及「存在未保存修改」提醒。
fn render_settings_action_bar(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette, dirty: bool) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let save_clicked = primary_button(ui, p, "保存配置", true)
                .on_hover_text("写入 %LOCALAPPDATA%\\OpenWSA\\settings.toml（快捷键 Ctrl+S）")
                .clicked();
            let ctrl_s = ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S));
            if save_clicked || ctrl_s {
                app.action_save_settings();
            }
            if ui
                .button("自动推荐配置")
                .on_hover_text("按本机 CPU、内存与硬件 Vulkan 能力重新生成推荐值（需再点保存）")
                .clicked()
            {
                app.action_autoconfig_settings();
            }
            if ui
                .button("恢复默认")
                .on_hover_text("立即以默认值覆盖当前配置并写入磁盘")
                .clicked()
            {
                app.action_reset_settings();
            }
            if dirty {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    status_pill(ui, p.warning, p.warning_bg, "存在未保存的修改");
                });
            }
        });
    });
}

enum PathPickMode<'a> {
    Folder(&'a str),
    File(&'a str, &'a str, &'a [&'a str]),
}

fn path_picker_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    value: &mut String,
    hint: &str,
    edit_w: f32,
    mode: PathPickMode<'_>,
) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [90.0, 24.0],
            egui::Label::new(RichText::new(label).color(p.text_secondary)),
        );
        ui.add(
            TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width(edit_w),
        );
        if ui.button("浏览...").clicked() {
            let picked = match mode {
                PathPickMode::Folder(title) => {
                    rfd::FileDialog::new().set_title(title).pick_folder()
                }
                PathPickMode::File(title, filter_name, exts) => rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter(filter_name, exts)
                    .pick_file(),
            };
            if let Some(path) = picked {
                *value = path.to_string_lossy().into_owned();
            }
        }
    });
}

// ----------------------------------------------------------------------------
// 4. 设备与工具
// ----------------------------------------------------------------------------

fn render_devices(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    let guest_ready = app.vm_state == VmRunState::Running || app.snapshot.connected;
    let guest_hint = "需要先启动 OpenWSA 实例并等待启动完成";

    ScrollArea::vertical()
        .id_salt("scroll_devices")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;

            // 实例未运行时的说明条：下面会置灰所有依赖客机命令通道的按钮。
            if !guest_ready {
                Frame::new()
                    .fill(p.warning_bg)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(
                                "实例未运行：气球内存、虚拟显示、摄像头视频流、定位与快照都需要客机代理在线。\
                                 「刷新」摄像头设备、「校验键位文件」「检查硬件视频解码」是宿主侧操作，现在就能用。",
                            )
                            .size(12.0)
                            .color(p.warning),
                        );
                    });
            }

            // Row 1: 气球 + 虚拟显示
            ui.columns(2, |cols| {
                card_frame(p).show(&mut cols[0], |ui| {
                    ui.set_width(ui.available_width());
                    section_title(ui, p, "内存气球控制");
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("目标内存 (MiB)：").color(p.text_secondary));
                        ui.add(TextEdit::singleline(&mut app.dev_balloon_mib).desired_width(110.0));
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(guest_ready, Button::new("应用调整"))
                            .on_disabled_hover_text(guest_hint)
                            .clicked()
                        {
                            let mib = app.dev_balloon_mib.trim().to_string();
                            if mib.parse::<u64>().is_err() {
                                app.set_status_bar("⚠ 请输入有效的气球目标内存（正整数 MiB）");
                            } else {
                                let mut args = vec!["balloon".into(), mib];
                                app.append_log_dir_arg(&mut args);
                                app.backend.run_cli_async("调整气球内存", args, None);
                            }
                        }
                        if ui
                            .add_enabled(guest_ready, Button::new("查询统计"))
                            .on_disabled_hover_text(guest_hint)
                            .clicked()
                        {
                            let mut args = vec!["balloon".into(), "stats".into()];
                            app.append_log_dir_arg(&mut args);
                            app.backend.run_cli_async("查询内存气球统计", args, None);
                        }
                    });
                });

                card_frame(p).show(&mut cols[1], |ui| {
                    ui.set_width(ui.available_width());
                    section_title(ui, p, "虚拟显示管理");
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("规格：").color(p.text_secondary));
                        ui.add(
                            TextEdit::singleline(&mut app.dev_disp_spec)
                                .hint_text("1280x720@240")
                                .desired_width(135.0),
                        );
                        if ui
                            .add_enabled(guest_ready, Button::new("新增显示"))
                            .on_disabled_hover_text(guest_hint)
                            .clicked()
                        {
                            let spec = app.dev_disp_spec.trim().to_string();
                            if spec.is_empty() {
                                app.set_status_bar("⚠ 请输入虚拟显示规格，例如 1280x720@240");
                            } else {
                                let mut args = vec!["display".into(), "add".into(), spec];
                                app.append_log_dir_arg(&mut args);
                                app.backend.run_cli_async("新增虚拟显示", args, None);
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(guest_ready, Button::new("列出显示"))
                            .on_disabled_hover_text(guest_hint)
                            .clicked()
                        {
                            let mut args = vec!["display".into(), "list".into()];
                            app.append_log_dir_arg(&mut args);
                            app.backend.run_cli_async("列出虚拟显示", args, None);
                        }
                        ui.label(RichText::new("移除 ID：").color(p.text_secondary));
                        ui.add(TextEdit::singleline(&mut app.dev_disp_rm).desired_width(48.0));
                        if ui
                            .add_enabled(guest_ready, Button::new("移除"))
                            .on_disabled_hover_text(guest_hint)
                            .clicked()
                        {
                            let id_str = app.dev_disp_rm.trim().to_string();
                            if id_str.parse::<u32>().is_err() {
                                app.set_status_bar("⚠ 请输入有效的显示 ID（非负整数）");
                            } else {
                                let mut args = vec!["display".into(), "remove".into(), id_str];
                                app.append_log_dir_arg(&mut args);
                                app.backend.run_cli_async("移除虚拟显示", args, None);
                            }
                        }
                    });
                });
            });

            // Row 2: 摄像头桥接
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                section_title(ui, p, "摄像头桥接");
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("宿主设备：").color(p.text_secondary));
                    let selected_label = if app.selected_camera_idx == 0 {
                        "(自动选择默认设备)"
                    } else {
                        app.camera_devices
                            .get(app.selected_camera_idx - 1)
                            .map(String::as_str)
                            .unwrap_or("(自动选择默认设备)")
                    };
                    ComboBox::from_id_salt("cmb_cam_dev")
                        .width(280.0)
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut app.selected_camera_idx,
                                0,
                                "(自动选择默认设备)",
                            );
                            for (i, dev) in app.camera_devices.iter().enumerate() {
                                ui.selectable_value(&mut app.selected_camera_idx, i + 1, dev);
                            }
                        });
                    if ui.button("刷新").clicked() {
                        app.backend.refresh_cameras();
                    }
                    ui.label(RichText::new("分辨率：").color(p.text_secondary));
                    ComboBox::from_id_salt("cmb_cam_size")
                        .width(120.0)
                        .selected_text(&app.dev_cam_size)
                        .show_ui(ui, |ui| {
                            for &sz in CAMERA_SIZE_OPTIONS {
                                ui.selectable_value(&mut app.dev_cam_size, sz.to_string(), sz);
                            }
                        });
                    ui.label(RichText::new("帧率：").color(p.text_secondary));
                    ComboBox::from_id_salt("cmb_cam_fps")
                        .width(90.0)
                        .selected_text(format!("{} FPS", app.dev_cam_fps))
                        .show_ui(ui, |ui| {
                            for &fps in CAMERA_FPS_OPTIONS {
                                ui.selectable_value(
                                    &mut app.dev_cam_fps,
                                    fps,
                                    format!("{fps} FPS"),
                                );
                            }
                        });
                });
                if app.camera_devices.is_empty() {
                    ui.label(
                        RichText::new(
                            "未检测到宿主摄像头设备。请确认摄像头已连接并点「刷新」；列表仍为空时「启动视频流」会失败。",
                        )
                        .small()
                        .color(p.warning),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if primary_button(ui, p, "启动视频流", guest_ready)
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        let mut args = vec!["camera".into(), "stream".into()];
                        if app.selected_camera_idx > 0
                            && let Some(dev) = app.camera_devices.get(app.selected_camera_idx - 1)
                        {
                            args.push("--device".into());
                            args.push(dev.clone());
                        }
                        if !app.dev_cam_size.is_empty() {
                            args.push("--size".into());
                            args.push(app.dev_cam_size.clone());
                        }
                        args.push("--fps".into());
                        args.push(app.dev_cam_fps.to_string());
                        app.append_log_dir_arg(&mut args);
                        app.backend.run_cli_async("启动摄像头视频流", args, None);
                    }
                    if ui
                        .add_enabled(guest_ready, Button::new("停止视频流"))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        let mut args = vec!["camera".into(), "stop".into()];
                        app.append_log_dir_arg(&mut args);
                        app.backend.run_cli_async("停止摄像头视频流", args, None);
                    }
                    if ui
                        .add_enabled(guest_ready, Button::new("推送测试帧"))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        let mut args = vec!["camera".into(), "push".into()];
                        app.append_log_dir_arg(&mut args);
                        app.backend.run_cli_async("推送摄像头测试帧", args, None);
                    }
                });
                ui.label(
                    RichText::new(
                        "客机相机应用提示「没有外接镜头」时：宿主摄像头未提供，请先点「启动视频流」\
                         （openwsa camera stream --format mjpg），或开启「启动时自动开启摄像头」。",
                    )
                    .color(p.text_secondary)
                    .small(),
                );
            });

            // Row 3: 定位、快照与校验工具
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                section_title(ui, p, "定位、快照与工具");

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("坐标 (lat,lon)：").color(p.text_secondary));
                    ui.add(TextEdit::singleline(&mut app.dev_location).desired_width(180.0));
                    if ui
                        .add_enabled(guest_ready, Button::new("设置坐标"))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        let spec = app.dev_location.trim().to_string();
                        if spec.is_empty() {
                            app.set_status_bar("⚠ 请输入经纬度，例如 31.2304,121.4737");
                        } else {
                            let mut args = vec!["location".into(), spec];
                            app.append_log_dir_arg(&mut args);
                            app.backend.run_cli_async("设置客机定位", args, None);
                        }
                    }
                    if ui
                        .add_enabled(guest_ready, Button::new("同步宿主定位"))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        let mut args = vec!["location".into(), "host".into()];
                        app.append_log_dir_arg(&mut args);
                        app.backend.run_cli_async("同步宿主定位", args, None);
                    }
                    if ui
                        .add_enabled(guest_ready, Button::new("清除定位"))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        let mut args = vec!["location".into(), "clear".into()];
                        app.append_log_dir_arg(&mut args);
                        app.backend.run_cli_async("清除客机定位", args, None);
                    }
                });

                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("快照目录：").color(p.text_secondary));
                    let snap_w = (ui.available_width() - 260.0).clamp(160.0, 380.0);
                    ui.add(
                        TextEdit::singleline(&mut app.dev_snap_dir)
                            .hint_text("选择或输入保存快照的目录")
                            .desired_width(snap_w),
                    );
                    if ui.button("浏览...").clicked()
                        && let Some(dir) = rfd::FileDialog::new()
                            .set_title("选择保存快照的目录")
                            .pick_folder()
                    {
                        app.dev_snap_dir = dir.to_string_lossy().into_owned();
                    }
                    ui.checkbox(&mut app.dev_snap_compress, "压缩");
                    if ui
                        .add_enabled(guest_ready, Button::new("保存快照"))
                        .on_disabled_hover_text(guest_hint)
                        .clicked()
                    {
                        let dir = app.dev_snap_dir.trim().to_string();
                        if dir.is_empty() {
                            app.set_status_bar("⚠ 请先选择或输入快照保存目录");
                        } else {
                            let mut args = vec!["snapshot".into(), "take".into(), dir];
                            if app.dev_snap_compress {
                                args.push("--compress".into());
                            }
                            app.append_log_dir_arg(&mut args);
                            app.backend.run_cli_async("保存快照", args, None);
                        }
                    }
                });

                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    if ui.button("校验键位文件...").clicked()
                        && let Some(file) = rfd::FileDialog::new()
                            .set_title("选择要校验的键位映射文件")
                            .add_filter("TOML 键位文件", &["toml"])
                            .pick_file()
                    {
                        let mut args = vec![
                            "keymap".into(),
                            "validate".into(),
                            file.to_string_lossy().into_owned(),
                        ];
                        if app.settings.fair_mode {
                            args.push("--fair-mode".into());
                        }
                        app.backend.run_cli_async("校验键位映射", args, None);
                    }
                    if ui.button("检查硬件视频解码").clicked() {
                        app.backend.run_cli_async(
                            "检查视频解码后端",
                            vec!["video".into(), "list".into()],
                            None,
                        );
                    }
                });
            });

            // Row 4: 命令输出面板
            card_frame(p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    section_title(ui, p, "工具命令输出");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled(!app.device_output.is_empty(), Button::new("复制输出"))
                            .clicked()
                        {
                            ui.ctx().copy_text(app.device_output.clone());
                            app.set_status_bar("✓ 已复制工具命令输出");
                        }
                    });
                });
                output_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ScrollArea::vertical()
                        .id_salt("scroll_device_out")
                        .min_scrolled_height(140.0)
                        .max_height(240.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let text = if app.device_output.is_empty() {
                                "执行上方任意设备或工具操作后，命令输出将显示在这里。"
                            } else {
                                &app.device_output
                            };
                            ui.add(
                                egui::Label::new(RichText::new(text).monospace().size(12.5).color(
                                    if app.device_output.is_empty() {
                                        p.text_secondary
                                    } else {
                                        p.text_primary
                                    },
                                ))
                                .selectable(true)
                                .wrap(),
                            );
                        });
                });
            });
        });
}

// ----------------------------------------------------------------------------
// 5. 环境诊断
// ----------------------------------------------------------------------------

fn render_doctor(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    let whp_missing = app.host_summary.as_ref().is_some_and(|h| !h.whp_available);

    // 顶部操作栏
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            if primary_button(ui, p, "重新检测", true).clicked() {
                app.set_status_bar("正在重新检测本机环境...");
                app.backend.run_doctor();
            }
            if ui
                .add_enabled(!app.doctor_text.is_empty(), Button::new("复制诊断报告"))
                .clicked()
            {
                ui.ctx().copy_text(app.doctor_text.clone());
                app.set_status_bar("✓ 已复制环境诊断报告到剪贴板");
            }
            if ui
                .add_enabled(whp_missing, Button::new("启用 WHP (管理员)"))
                .clicked()
            {
                app.pending_dialog = Some(PendingDialog::EnableWhp);
            }
            if let Some(report) = &app.doctor_report {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (fg, bg) = if report.has_failure() {
                        (p.danger, p.danger_bg)
                    } else {
                        (p.success, p.success_bg)
                    };
                    status_pill(ui, fg, bg, &report.summary);
                });
            }
        });
    });

    ui.add_space(10.0);

    ScrollArea::vertical()
        .id_salt("scroll_doctor")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;

            if let Some(report) = &app.doctor_report {
                // 系统信息卡
                card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    section_title(ui, p, "硬件与系统信息");
                    Grid::new("doctor_facts_grid")
                        .num_columns(2)
                        .spacing([16.0, 6.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for (k, v) in &report.facts {
                                kv_row(ui, p, k, v);
                            }
                        });
                });

                // 检查项列表卡
                card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    section_title(ui, p, "启动条件检查");
                    for check in &report.checks {
                        let (tag, fg, bg) = match check.level {
                            doctor::Level::Ok => ("OK", p.success, p.success_bg),
                            doctor::Level::Info => ("INFO", p.accent_text, p.sidebar_active),
                            doctor::Level::Warn => ("WARN", p.warning, p.warning_bg),
                            doctor::Level::Fail => ("FAIL", p.danger, p.danger_bg),
                        };
                        ui.horizontal(|ui| {
                            Frame::new()
                                .fill(bg)
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(6, 2))
                                .show(ui, |ui| {
                                    ui.add_sized(
                                        [36.0, 15.0],
                                        egui::Label::new(
                                            RichText::new(tag).size(11.0).strong().color(fg),
                                        ),
                                    );
                                });
                            ui.add(
                                egui::Label::new(RichText::new(&check.text).color(p.text_primary))
                                    .wrap(),
                            );
                        });
                    }
                });

                // 原始纯文本报告（可折叠）
                card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::CollapsingHeader::new(
                        RichText::new("原始文本报告（便于提交 Issue）").strong(),
                    )
                    .default_open(false)
                    .show(ui, |ui| {
                        output_frame(p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&app.doctor_text)
                                        .monospace()
                                        .size(12.0)
                                        .color(p.text_primary),
                                )
                                .selectable(true)
                                .wrap(),
                            );
                        });
                    });
                });
            } else {
                card_frame(p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("正在检测本机环境...").color(p.text_secondary));
                });
            }
        });
}

// ----------------------------------------------------------------------------
// 6. 运行日志
// ----------------------------------------------------------------------------

fn render_logs(app: &mut OpenWsaApp, ui: &mut Ui, p: &Palette) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            if ui.button("清空日志").clicked() {
                app.log_lines.clear();
                app.set_status_bar("已清空运行日志");
            }
            if ui.button("复制全部").clicked() {
                let text = app.log_lines.join("\r\n");
                ui.ctx().copy_text(text);
                app.set_status_bar("✓ 已复制全部日志到剪贴板");
            }
            if ui.button("打开日志目录").clicked() {
                app.action_open_log_dir();
            }
            ui.checkbox(&mut app.logs_autoscroll, "自动滚动到底部");
            ui.add(
                TextEdit::singleline(&mut app.log_filter)
                    .hint_text("过滤日志关键词...")
                    .desired_width(180.0),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("共 {} 行", app.log_lines.len()))
                        .size(12.0)
                        .color(p.text_secondary),
                );
            });
        });
    });

    ui.add_space(10.0);

    let filter = app.log_filter.trim().to_ascii_lowercase();
    let available_h = ui.available_height().max(180.0);

    output_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(available_h - 22.0);
        ScrollArea::vertical()
            .id_salt("scroll_logs_out")
            .auto_shrink([false, false])
            .stick_to_bottom(app.logs_autoscroll)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 2.0;
                if app.log_lines.is_empty() {
                    ui.label(
                        RichText::new(
                            "暂无运行日志。启动实例或执行任意操作后，输出会实时显示在这里。",
                        )
                        .color(p.text_secondary),
                    );
                } else if !filter.is_empty()
                    && !app
                        .log_lines
                        .iter()
                        .any(|line| line.to_ascii_lowercase().contains(&filter))
                {
                    ui.label(
                        RichText::new(format!("没有包含「{}」的日志行。", app.log_filter.trim()))
                            .color(p.text_secondary),
                    );
                }
                for line in &app.log_lines {
                    if !filter.is_empty() && !line.to_ascii_lowercase().contains(&filter) {
                        continue;
                    }
                    let color = if line.contains("[stderr]")
                        || line.contains("失败")
                        || line.contains("error")
                        || line.contains("ERROR")
                    {
                        p.danger
                    } else if line.contains("警告") || line.contains("WARN") || line.contains("⚠")
                    {
                        p.warning
                    } else {
                        p.text_primary
                    };
                    ui.add(
                        egui::Label::new(RichText::new(line).monospace().size(12.5).color(color))
                            .selectable(true)
                            .wrap(),
                    );
                }
            });
    });
}

/// 将 `VmRunState` 映射为状态徽章前景色与底色。
pub fn vm_state_colors(state: VmRunState, p: &Palette) -> (Color32, Color32) {
    match state {
        VmRunState::Running => (p.success, p.success_bg),
        VmRunState::Starting | VmRunState::Stopping => (p.warning, p.warning_bg),
        VmRunState::Stopped => (p.neutral, p.neutral_bg),
    }
}

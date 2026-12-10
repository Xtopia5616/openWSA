//! 命令行参数解析。命令数量很少，保持无依赖。

use std::path::PathBuf;

use crate::gui::{GuiConfig, Page};
use crate::setup::SetupConfig;
use crate::vm::AppAction;
use crate::vm::AppConfig;
use crate::vm::BalloonAction;
use crate::vm::BalloonConfig;
use crate::vm::CameraAction;
use crate::vm::CameraConfig;
use crate::vm::DisplayAction;
use crate::vm::DisplayConfig;
use crate::vm::DisplayPreset;
use crate::vm::GpuMode;
use crate::vm::KeymapValidateConfig;
use crate::vm::LocationAction;
use crate::vm::LocationConfig;
use crate::vm::NativeBridge;
use crate::vm::RunConfig;
use crate::vm::SettingsConfig;
use crate::vm::SnapshotConfig;
use crate::vm::StopConfig;
use crate::vm::TrayConfig;
use crate::vm::VideoAction;
use crate::vm::VideoConfig;
use crate::vm::WindowMode;
use crate::vm::video::VideoBackend;
use crate::vm::video_ffmpeg::HwAccel;

pub enum Command {
    Doctor { strict: bool },
    Setup(SetupConfig),
    Run(Box<RunConfig>),
    Stop(StopConfig),
    Balloon(BalloonConfig),
    Display(DisplayConfig),
    Snapshot(SnapshotConfig),
    Location(LocationConfig),
    Camera(CameraConfig),
    Video(VideoConfig),
    KeymapValidate(KeymapValidateConfig),
    Tray(TrayConfig),
    Settings(SettingsConfig),
    Gui(GuiConfig),
    App(AppConfig),
    Version,
    Help,
}

pub enum ParseError {
    /// 请求帮助，按成功处理。
    Help,
    Unknown(String),
    InvalidValue {
        flag: String,
        reason: String,
    },
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, ParseError> {
    args.next().ok_or_else(|| ParseError::InvalidValue {
        flag: flag.to_string(),
        reason: "缺少参数值".to_string(),
    })
}

fn parse_u32(val: &str, flag: &str) -> Result<u32, ParseError> {
    val.parse::<u32>().map_err(|_| ParseError::InvalidValue {
        flag: flag.to_string(),
        reason: format!("需要正整数，收到 '{val}'"),
    })
}

fn parse_u64(val: &str, flag: &str) -> Result<u64, ParseError> {
    val.parse::<u64>().map_err(|_| ParseError::InvalidValue {
        flag: flag.to_string(),
        reason: format!("需要非负整数，收到 '{val}'"),
    })
}

/// 解析 `--camera-auto-size` 的 `WxH`。
///
/// 必须横向（`h <= w`）：外接摄像头 HAL 在 `VIDIOC_ENUM_FRAMESIZES` 里直接丢弃
/// `height > width` 的档位（`ExternalCameraDevice.cpp`），给竖屏尺寸的结果是 HAL
/// 一档都不报、客机相机应用看不到镜头。宽高取偶数是为了 MJPEG 的 4:2:0 色度抽样。
fn parse_camera_auto_size(raw: &str) -> Result<(u32, u32), ParseError> {
    let (w, h) = raw
        .split_once(['x', 'X'])
        .ok_or_else(|| ParseError::InvalidValue {
            flag: "--camera-auto-size".into(),
            reason: "格式是 WxH，例如 1280x720".into(),
        })?;
    let width = parse_u32(w, "--camera-auto-size")?;
    let height = parse_u32(h, "--camera-auto-size")?;
    if !(160..=4096).contains(&width) || !(120..=4096).contains(&height) {
        return Err(ParseError::InvalidValue {
            flag: "--camera-auto-size".into(),
            reason: format!("宽高范围是 160x120..4096x4096，收到 {width}x{height}"),
        });
    }
    if height > width {
        return Err(ParseError::InvalidValue {
            flag: "--camera-auto-size".into(),
            reason: format!("外接摄像头 HAL 只接受横向尺寸（高 ≤ 宽），收到 {width}x{height}"),
        });
    }
    if width % 2 != 0 || height % 2 != 0 {
        return Err(ParseError::InvalidValue {
            flag: "--camera-auto-size".into(),
            reason: format!("宽高必须是偶数，收到 {width}x{height}"),
        });
    }
    Ok((width, height))
}

fn parse_run(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut cfg = RunConfig::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--media" => cfg.media_dir = Some(PathBuf::from(next_value(&mut args, "--media")?)),
            "--crosvm" => cfg.crosvm = Some(PathBuf::from(next_value(&mut args, "--crosvm")?)),
            "--log-dir" => cfg.log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            "--cpus" => cfg.cpus = parse_u32(&next_value(&mut args, "--cpus")?, "--cpus")?,
            "--mem" => cfg.memory_mib = parse_u32(&next_value(&mut args, "--mem")?, "--mem")?,
            "--gpu" => {
                let raw = next_value(&mut args, "--gpu")?;
                cfg.gpu = GpuMode::parse(&raw).ok_or_else(|| ParseError::InvalidValue {
                    flag: "--gpu".into(),
                    reason: format!("支持 2d / gfxstream-guest-angle，收到 '{raw}'"),
                })?;
            }
            "--display" => {
                let raw = next_value(&mut args, "--display")?;
                cfg.preset =
                    DisplayPreset::parse(&raw).ok_or_else(|| ParseError::InvalidValue {
                        flag: "--display".into(),
                        reason: format!("支持 phone / compact / highres / legacy，收到 '{raw}'"),
                    })?;
            }
            "--dpi" => {
                let raw = next_value(&mut args, "--dpi")?;
                if raw.eq_ignore_ascii_case("auto") {
                    cfg.auto_dpi = true;
                    cfg.dpi = None;
                } else {
                    let dpi = parse_u32(&raw, "--dpi")?;
                    if !(72..=1000).contains(&dpi) {
                        return Err(ParseError::InvalidValue {
                            flag: "--dpi".into(),
                            reason: format!("DPI 范围应为 72..1000，收到 {dpi}"),
                        });
                    }
                    cfg.dpi = Some(dpi);
                    cfg.auto_dpi = false;
                }
            }
            "--block" => cfg.extra_blocks.push(next_value(&mut args, "--block")?),
            "--share" => cfg.share_dirs.push(next_value(&mut args, "--share")?),
            "--sandbox" => cfg.enable_sandbox = true,
            "--disable-sandbox" => cfg.enable_sandbox = false,
            "--guest-ime" => cfg.host_ime = false,
            "--host-ime" => cfg.host_ime = true,
            "--no-clipboard" => cfg.clipboard_enabled = false,
            "--mic" => cfg.mic_capture = true,
            "--no-mic" => cfg.mic_capture = false,
            "--camera-auto" => cfg.camera_auto = true,
            "--no-camera-auto" => cfg.camera_auto = false,
            "--camera-auto-size" => {
                let raw = next_value(&mut args, "--camera-auto-size")?;
                cfg.camera_auto_size = parse_camera_auto_size(&raw)?;
            }
            "--host-proxy" => cfg.host_proxy = true,
            "--restore" => cfg.restore = Some(PathBuf::from(next_value(&mut args, "--restore")?)),
            "--fixed-memory" | "--lock-guest-memory" => cfg.fixed_memory = true,
            "--hugepages" => cfg.hugepages = true,
            "--trim-devices" => cfg.trim_devices = true,
            "--game-mode" => cfg.game_mode = true,
            "--window-mode" => {
                let raw = next_value(&mut args, "--window-mode")?;
                cfg.window_mode =
                    WindowMode::parse(&raw).ok_or_else(|| ParseError::InvalidValue {
                        flag: "--window-mode".into(),
                        reason: format!("支持 single / multi，收到 '{raw}'"),
                    })?;
            }
            "--fps" => {
                let fps = parse_u32(&next_value(&mut args, "--fps")?, "--fps")?;
                if !(30..=240).contains(&fps) {
                    return Err(ParseError::InvalidValue {
                        flag: "--fps".into(),
                        reason: format!("刷新率范围应为 30..240，收到 {fps}"),
                    });
                }
                cfg.fps = fps;
            }
            "--keymap" => cfg.keymap = Some(PathBuf::from(next_value(&mut args, "--keymap")?)),
            "--fair-mode" => cfg.fair_mode = true,
            "--location" => cfg.location = Some(next_value(&mut args, "--location")?),
            "--host-guid" => cfg.host_guid = next_value(&mut args, "--host-guid")?,
            "--quiet-serial" => cfg.quiet_serial = true,
            "--no-boot-probe" => cfg.boot_probe = false,
            "--boot-probe" => cfg.boot_probe = true,
            "--exit-stats" => cfg.exit_stats = true,
            "--balloon-page-reporting" => cfg.balloon_page_reporting = true,
            "--logcat" => cfg.logcat = true,
            "--debug-shell" => cfg.debug_shell = true,
            "--console-script" => {
                cfg.console_script = Some(PathBuf::from(next_value(&mut args, "--console-script")?))
            }
            "--no-sensors" => cfg.enable_sensors = false,
            "--native-bridge" => {
                let raw = next_value(&mut args, "--native-bridge")?;
                let nb = NativeBridge::parse(&raw).map_err(|reason| ParseError::InvalidValue {
                    flag: "--native-bridge".into(),
                    reason,
                })?;
                cfg.native_bridge = Some(nb);
            }
            "--keep-running" => cfg.keep_running = true,
            "--display-follow" => cfg.display_follow = true,
            "--stop-after-idle" => {
                cfg.stop_after_idle_secs = Some(parse_u64(
                    &next_value(&mut args, "--stop-after-idle")?,
                    "--stop-after-idle",
                )?);
            }
            "--timeout" => {
                cfg.timeout_secs = parse_u64(&next_value(&mut args, "--timeout")?, "--timeout")?;
            }
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    Ok(Command::Run(Box::new(cfg)))
}

fn parse_stop(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut cfg = StopConfig {
        crosvm: None,
        control_pipe: None,
        log_dir: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--crosvm" => cfg.crosvm = Some(PathBuf::from(next_value(&mut args, "--crosvm")?)),
            "--control-pipe" => cfg.control_pipe = Some(next_value(&mut args, "--control-pipe")?),
            "--log-dir" => cfg.log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    Ok(Command::Stop(cfg))
}

fn parse_balloon(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut crosvm = None;
    let mut control_pipe = None;
    let mut log_dir = None;
    let mut action: Option<BalloonAction> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--crosvm" => crosvm = Some(PathBuf::from(next_value(&mut args, "--crosvm")?)),
            "--control-pipe" => control_pipe = Some(next_value(&mut args, "--control-pipe")?),
            "--log-dir" => log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            "stats" => action = Some(BalloonAction::Stats),
            other if !other.starts_with('-') => {
                let mib = parse_u64(other, "balloon")?;
                action = Some(BalloonAction::SetMib(mib));
            }
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    let Some(action) = action else {
        return Err(ParseError::InvalidValue {
            flag: "balloon".into(),
            reason: "请提供 stats 或 <MiB> 大小".into(),
        });
    };
    Ok(Command::Balloon(BalloonConfig {
        crosvm,
        control_pipe,
        log_dir,
        action,
    }))
}

fn parse_display(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let Some(sub) = args.next() else {
        return Err(ParseError::InvalidValue {
            flag: "display".into(),
            reason: "请指定子命令：list | add | remove".into(),
        });
    };
    let mut crosvm = None;
    let mut control_pipe = None;
    let mut log_dir = None;
    let mut width = 480u32;
    let mut height = 800u32;
    let mut dpi = 240u32;
    let mut display_ids = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--crosvm" => crosvm = Some(PathBuf::from(next_value(&mut args, "--crosvm")?)),
            "--control-pipe" => control_pipe = Some(next_value(&mut args, "--control-pipe")?),
            "--log-dir" => log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            "--width" => width = parse_u32(&next_value(&mut args, "--width")?, "--width")?,
            "--height" => height = parse_u32(&next_value(&mut args, "--height")?, "--height")?,
            "--dpi" => dpi = parse_u32(&next_value(&mut args, "--dpi")?, "--dpi")?,
            "--id" => display_ids.push(parse_u32(&next_value(&mut args, "--id")?, "--id")?),
            other if sub == "remove" && !other.starts_with('-') => {
                display_ids.push(parse_u32(other, "display remove")?);
            }
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    let action = match sub.as_str() {
        "-h" | "--help" => return Err(ParseError::Help),
        "list" => DisplayAction::List,
        "add" => DisplayAction::Add { width, height, dpi },
        "remove" => {
            if display_ids.is_empty() {
                return Err(ParseError::InvalidValue {
                    flag: "display remove".into(),
                    reason: "请指定至少一个非 0 显示 ID".into(),
                });
            }
            DisplayAction::Remove { display_ids }
        }
        other => return Err(ParseError::Unknown(other.to_string())),
    };
    Ok(Command::Display(DisplayConfig {
        crosvm,
        control_pipe,
        log_dir,
        action,
    }))
}

/// 解析 `apps | launch | kill | install | status | focus | shortcuts`。
///
/// `launch` / `kill` 的位置参数是包名，`install` 的位置参数是 APK 路径；其余子命令不接受位置参数。
fn parse_app(sub: &str, mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut command_pipe = None;
    let mut log_dir = None;
    let mut no_wait = false;
    let mut activity = String::new();
    let mut display_id = None;
    let mut window = false;
    let mut directory = None;
    let mut positional: Option<String> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--command-pipe" => {
                command_pipe = Some(next_value(&mut args, "--command-pipe")?);
            }
            "--log-dir" => log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            "--no-wait" => no_wait = true,
            "--activity" if sub == "launch" => activity = next_value(&mut args, "--activity")?,
            "--display" if sub == "launch" => {
                display_id = Some(parse_u32(
                    &next_value(&mut args, "--display")?,
                    "--display",
                )?);
            }
            "--window" if sub == "launch" => window = true,
            "--dir" if sub == "shortcuts" => {
                directory = Some(PathBuf::from(next_value(&mut args, "--dir")?));
            }
            other
                if !other.starts_with('-')
                    && matches!(sub, "launch" | "kill" | "install" | "ime")
                    && positional.is_none() =>
            {
                positional = Some(other.to_string());
            }
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    let require = |what: &str| {
        positional.clone().ok_or_else(|| ParseError::InvalidValue {
            flag: sub.to_string(),
            reason: format!("请提供{what}"),
        })
    };
    let action = match sub {
        "apps" => AppAction::Apps,
        "launch" => AppAction::Launch {
            package: require("应用包名，例如 com.android.settings")?,
            activity,
            display_id,
            window,
        },
        "kill" => AppAction::Kill {
            package: require("应用包名")?,
        },
        "install" => AppAction::Install {
            apk: PathBuf::from(require("APK 文件路径")?),
        },
        "status" => AppAction::Status,
        "focus" => AppAction::Focus,
        "ime" => AppAction::Ime {
            text: require("要上屏的文本")?,
        },
        "shortcuts" => AppAction::Shortcuts { directory },
        other => return Err(ParseError::Unknown(other.to_string())),
    };
    Ok(Command::App(AppConfig {
        command_pipe,
        log_dir,
        no_wait,
        action,
    }))
}

fn parse_snapshot(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let sub = args.next().ok_or_else(|| ParseError::InvalidValue {
        flag: "snapshot".into(),
        reason: "需要子动作 take <路径>".into(),
    })?;
    if matches!(sub.as_str(), "-h" | "--help") {
        return Err(ParseError::Help);
    }
    if sub != "take" {
        return Err(ParseError::InvalidValue {
            flag: "snapshot".into(),
            reason: format!("支持 take，收到 '{sub}'"),
        });
    }
    let mut crosvm = None;
    let mut control_pipe = None;
    let mut log_dir = None;
    let mut path = None;
    let mut compress = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--crosvm" => crosvm = Some(PathBuf::from(next_value(&mut args, "--crosvm")?)),
            "--control-pipe" => control_pipe = Some(next_value(&mut args, "--control-pipe")?),
            "--log-dir" => log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            "--compress" => compress = true,
            other if !other.starts_with('-') && path.is_none() => path = Some(PathBuf::from(other)),
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    let path = path.ok_or_else(|| ParseError::InvalidValue {
        flag: "snapshot take".into(),
        reason: "缺少快照输出目录路径".into(),
    })?;
    Ok(Command::Snapshot(SnapshotConfig {
        crosvm,
        control_pipe,
        log_dir,
        path,
        compress,
    }))
}

fn parse_location(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut command_pipe = None;
    let mut log_dir = None;
    let mut spec = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--command-pipe" => command_pipe = Some(next_value(&mut args, "--command-pipe")?),
            "--log-dir" => log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            other if !other.starts_with('-') && spec.is_none() => spec = Some(other.to_string()),
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    let action = match spec.as_deref() {
        None => LocationAction::SyncHost,
        Some("host") => LocationAction::SyncHost,
        Some("clear") => LocationAction::Clear,
        Some(s) => LocationAction::Set(s.to_string()),
    };
    Ok(Command::Location(LocationConfig {
        command_pipe,
        log_dir,
        action,
    }))
}

fn parse_camera(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let sub = args.next().ok_or_else(|| ParseError::InvalidValue {
        flag: "camera".into(),
        reason: "需要子动作 list | push [图片] | stream | stop".into(),
    })?;
    if matches!(sub.as_str(), "-h" | "--help") {
        return Err(ParseError::Help);
    }
    let mut command_pipe = None;
    let mut log_dir = None;
    let mut pos = None;
    let mut device: Option<String> = None;
    let mut width = 1280u32;
    let mut height = 720u32;
    let mut fps = 30u32;
    let mut format = "mjpg".to_string();
    let mut source = "host".to_string();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--command-pipe" => command_pipe = Some(next_value(&mut args, "--command-pipe")?),
            "--log-dir" => log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            "--device" => device = Some(next_value(&mut args, "--device")?),
            "--size" => {
                let raw = next_value(&mut args, "--size")?;
                let (w, h) =
                    raw.split_once(['x', 'X'])
                        .ok_or_else(|| ParseError::InvalidValue {
                            flag: "--size".into(),
                            reason: "格式是 WxH，例如 640x480".into(),
                        })?;
                width = parse_u32(w, "--size")?;
                height = parse_u32(h, "--size")?;
            }
            "--width" => width = parse_u32(&next_value(&mut args, "--width")?, "--width")?,
            "--height" => height = parse_u32(&next_value(&mut args, "--height")?, "--height")?,
            "--fps" => fps = parse_u32(&next_value(&mut args, "--fps")?, "--fps")?,
            "--format" => format = next_value(&mut args, "--format")?.to_ascii_lowercase(),
            "--source" => source = next_value(&mut args, "--source")?.to_ascii_lowercase(),
            other if !other.starts_with('-') && pos.is_none() => pos = Some(PathBuf::from(other)),
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    let action = match sub.as_str() {
        "list" => CameraAction::List,
        "push" => CameraAction::Push { image: pos },
        "stream" => CameraAction::Stream {
            device,
            width,
            height,
            fps,
            format,
            source,
        },
        "stop" => CameraAction::Stop,
        other => {
            return Err(ParseError::InvalidValue {
                flag: "camera".into(),
                reason: format!("支持 list | push | stream | stop，收到 '{other}'"),
            });
        }
    };
    Ok(Command::Camera(CameraConfig {
        command_pipe,
        log_dir,
        action,
    }))
}

fn parse_video(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let sub = args.next().ok_or_else(|| ParseError::InvalidValue {
        flag: "video".into(),
        reason: "需要子动作 list | probe <文件>".into(),
    })?;
    if matches!(sub.as_str(), "-h" | "--help") {
        return Err(ParseError::Help);
    }
    let mut codec = crate::vm::video::VideoCodec::Avc;
    let mut backend = VideoBackend::Auto;
    let mut accel = HwAccel::Auto;
    let mut input: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--codec" => {
                let value = next_value(&mut args, "--codec")?;
                codec = crate::vm::video::VideoCodec::parse(&value).ok_or_else(|| {
                    ParseError::InvalidValue {
                        flag: "--codec".into(),
                        reason: format!("支持 avc | hevc，收到 '{value}'"),
                    }
                })?;
            }
            "--out" => out_dir = Some(PathBuf::from(next_value(&mut args, "--out")?)),
            "--backend" => {
                let value = next_value(&mut args, "--backend")?;
                backend = VideoBackend::parse(&value).ok_or_else(|| ParseError::InvalidValue {
                    flag: "--backend".into(),
                    reason: format!("支持 auto | mf | ffmpeg，收到 '{value}'"),
                })?;
            }
            "--hwaccel" => {
                let value = next_value(&mut args, "--hwaccel")?;
                accel = HwAccel::parse(&value).ok_or_else(|| ParseError::InvalidValue {
                    flag: "--hwaccel".into(),
                    reason: format!("支持 auto | qsv | d3d11va | none，收到 '{value}'"),
                })?;
            }
            other if !other.starts_with('-') && input.is_none() => {
                input = Some(PathBuf::from(other));
            }
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    let action = match sub.as_str() {
        "list" => VideoAction::List { codec },
        "probe" => {
            let input = input.ok_or_else(|| ParseError::InvalidValue {
                flag: "video probe".into(),
                reason: "需要 Annex-B 码流文件路径".into(),
            })?;
            VideoAction::Probe {
                codec,
                input,
                out_dir,
                backend,
                accel,
            }
        }
        other => {
            return Err(ParseError::InvalidValue {
                flag: "video".into(),
                reason: format!("支持 list | probe，收到 '{other}'"),
            });
        }
    };
    Ok(Command::Video(VideoConfig { action }))
}

fn parse_keymap(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let sub = args.next().ok_or_else(|| ParseError::InvalidValue {
        flag: "keymap".into(),
        reason: "需要子动作 validate <toml 文件>".into(),
    })?;
    if matches!(sub.as_str(), "-h" | "--help") {
        return Err(ParseError::Help);
    }
    if sub != "validate" {
        return Err(ParseError::InvalidValue {
            flag: "keymap".into(),
            reason: format!("支持 validate，收到 '{sub}'"),
        });
    }
    let mut file = None;
    let mut fair_mode = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--fair-mode" => fair_mode = true,
            other if !other.starts_with('-') && file.is_none() => file = Some(PathBuf::from(other)),
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    let file = file.ok_or_else(|| ParseError::InvalidValue {
        flag: "keymap validate".into(),
        reason: "缺少键位配置文件路径".into(),
    })?;
    Ok(Command::KeymapValidate(KeymapValidateConfig {
        file,
        fair_mode,
    }))
}

fn parse_tray(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut log_dir = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--log-dir" => log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    Ok(Command::Tray(TrayConfig { log_dir }))
}

fn parse_gui(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut log_dir = None;
    let mut initial_page = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--log-dir" => log_dir = Some(PathBuf::from(next_value(&mut args, "--log-dir")?)),
            "--page" => {
                let raw = next_value(&mut args, "--page")?;
                let page = Page::parse(&raw).ok_or_else(|| ParseError::InvalidValue {
                    flag: "--page".into(),
                    reason: format!(
                        "支持 dashboard / components / apps / settings / devices / doctor / logs，收到 '{raw}'"
                    ),
                })?;
                initial_page = Some(page);
            }
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    Ok(Command::Gui(GuiConfig {
        log_dir,
        initial_page,
    }))
}

fn parse_settings(args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut open_ui = true;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--print" => open_ui = false,
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    Ok(Command::Settings(SettingsConfig { open_ui }))
}

fn parse_setup(mut args: impl Iterator<Item = String>) -> Result<Command, ParseError> {
    let mut cfg = SetupConfig::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(ParseError::Help),
            "--apply" | "--auto" => cfg.apply = true,
            "--check" => cfg.check_only = true,
            "--force" => {
                cfg.force = true;
                cfg.apply = true;
            }
            "--enable-whp" => cfg.enable_whp = true,
            "--media" => cfg.media_dir = Some(PathBuf::from(next_value(&mut args, "--media")?)),
            "--crosvm" => cfg.crosvm = Some(PathBuf::from(next_value(&mut args, "--crosvm")?)),
            "--import" => cfg.import_path = Some(PathBuf::from(next_value(&mut args, "--import")?)),
            "--download" => cfg.download_url = Some(next_value(&mut args, "--download")?),
            other => return Err(ParseError::Unknown(other.to_string())),
        }
    }
    Ok(Command::Setup(cfg))
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, ParseError> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Command::Help);
    };

    match first.as_str() {
        "doctor" => {
            let mut strict = false;
            for arg in args {
                match arg.as_str() {
                    "--strict" => strict = true,
                    "-h" | "--help" => return Err(ParseError::Help),
                    other => return Err(ParseError::Unknown(other.to_string())),
                }
            }
            Ok(Command::Doctor { strict })
        }
        "setup" | "init" => parse_setup(args),
        "run" => parse_run(args),
        "stop" => parse_stop(args),
        "balloon" => parse_balloon(args),
        "display" => parse_display(args),
        "snapshot" => parse_snapshot(args),
        "location" => parse_location(args),
        "camera" => parse_camera(args),
        "video" => parse_video(args),
        "keymap" => parse_keymap(args),
        "tray" => parse_tray(args),
        "settings" => parse_settings(args),
        "gui" => parse_gui(args),
        sub @ ("apps" | "launch" | "kill" | "install" | "status" | "focus" | "ime"
        | "shortcuts") => parse_app(sub, args),
        "version" | "--version" | "-V" => Ok(Command::Version),
        "help" | "--help" | "-h" => Ok(Command::Help),
        other => Err(ParseError::Unknown(other.to_string())),
    }
}

pub fn print_help() {
    println!(
        "\
openwsa — OpenWSA 启动器

用法:
  openwsa                          打开图形化启动器（双击 openwsa.exe 同效）
  openwsa setup [选项]            首次使用引导：检查就绪项、按硬件生成推荐配置、导入/下载组件与一键启用 WHP
                                  选项：--apply/--auto、--check、--force、--enable-whp、--import <包>、--download <URL>、--media、--crosvm
  openwsa doctor [--strict]       检查本机是否满足 WHP 与图形条件
  openwsa run [选项]              直接启动 WHP 安卓实例（无需 PowerShell / Python）
  openwsa stop [选项]             向运行中的实例发送优雅关闭请求
  openwsa balloon <MiB|stats>     动态调整气球内存大小或查询统计
  openwsa display <list|add|remove>  管理虚拟显示窗口（Display 0 保留系统弹窗兜底）
  openwsa apps                    列出客机已上报的可启动应用
  openwsa launch <包名>           在 Display 0 主窗口启动应用（--activity <类名> 指定 Activity，
                                  --display <ID> 指定其它屏；--window 在多窗口模式下开宿主窗口）
  openwsa kill <包名>             停止应用
  openwsa install <APK 路径>      把宿主上的 APK 传入客机并安装
  openwsa status                  查看客机代理状态与最近命令结果
  openwsa focus                   把 Display 0 的系统弹窗前置
  openwsa ime <文本>              把文本交给客机辅助输入法上屏（调试用）
  openwsa shortcuts [--dir <目录>]  为客机应用写入开始菜单快捷方式
  openwsa snapshot take <目录>    保存运行时虚拟机快照（M5，--compress 可选）
  openwsa location [lat,lon|host|clear]  下发 Windows 定位或坐标给客机（M6）
  openwsa camera <list|push [图]> 枚举 Windows 摄像头或推送测试帧（M6）
  openwsa camera stream [选项]     把宿主摄像头推成客机连续视频流（/dev/video10），
                                  --device <名字> --size WxH --fps N --format mjpg --source host|test
  openwsa camera stop             停止连续视频流并关闭客机摄像头节点
  openwsa video <list|probe <文件>>  枚举宿主解码后端，或解码一段 Annex-B 码流（M6）\n                                  probe 支持 --backend auto|mf|ffmpeg 与 --hwaccel auto|qsv|d3d11va|none
  openwsa keymap validate <toml>  校验 gameDroid 键位映射与公平模式（M7）
  openwsa tray [--log-dir <目录>] 启动宿主常驻托盘与快捷菜单（M4）
  openwsa settings [--print]      打开设置界面或打印当前配置（M4）
  openwsa gui [--log-dir <目录>] [--page <页面>]
                                  打开图形化启动器（等价于零控制台窗口的 openwsa-gui.exe）
  openwsa version                 输出版本
  openwsa help                    显示本帮助

apps / launch / kill / install / status / focus / ime / shortcuts 共用选项:
  --command-pipe <管道名>         指定命令管道（默认读最近一次 run 的状态文件）
  --log-dir <目录>                指定状态文件所在目录
  --no-wait                       不等待客机回报，命令入队即返回

run 常用选项:
  --media <目录>                  导出镜像目录（含 kernel/initrd.img/cmdline.txt/os.cdisk）
  --crosvm <路径>                 crosvm.exe 路径
  --log-dir <目录>                日志输出根目录
  --cpus <数量>                   vCPU 数量（默认 2）
  --mem <MiB>                     内存大小（默认 3072）
  --gpu <模式>                    2d | gfxstream-guest-angle（默认 gfxstream-guest-angle）
  --display <预设>                phone | compact | highres | legacy（默认 phone）
  --dpi <值|auto>                 显式 DPI 或按宿主显示器自动缩放，启动后动态下发
  --block <规范>                  附加块设备（可多次指定，persistent.cdisk 自动补 00:14.0）
  --share <[别名=]目录>           通过 vsock 共享宿主目录（默认不共享任何路径）
  --sandbox                       启用纯 Win32 crosvm 沙箱（默认关闭）
  --guest-ime                     禁用宿主 IME 上屏桥并切回客机输入法
  --no-clipboard                  禁用双向剪贴板桥接
  --no-mic                        禁用宿主麦克风采集（默认开启 virtio-snd 采集）
  --camera-auto                   启动完成后自动把宿主摄像头推成客机视频流（默认关闭；
                                  打开后物理摄像头指示灯常亮。不用它时，客机相机应用
                                  需要先在宿主执行 openwsa camera stream）
  --camera-auto-size <WxH>        自动开启的分辨率（默认 1280x720，16:9）。外接摄像头
                                  HAL 只报“生产者 S_FMT 成的那个尺寸”，所以这里出多大
                                  客机就只有多大；必须是横向且偶数。1280x720 铺满整宽；
                                  960x960（1:1）会让相机应用反复重开会话，不建议日常用
  --host-proxy                    把 Windows 代理同步到客机（默认关闭；仅当代理在
                                  客机可达的 10.0.2.2 上监听时打开，否则联机探测会失败）
  --restore <目录>                从快照恢复运行（M5）
  --fixed-memory                  禁用 virtio-balloon 页回收，锁定固定内存配额（M5/M7）
  --hugepages                     向内核建议大页映射（M5）
  --trim-devices                  裁剪冗余传统 PC 设备（--no-i8042，保留 Cuttlefish hvc）（M5）
  --game-mode                     游戏模式：固定内存、关闭气球回收、高优先级（M7）
  --window-mode <模式>            single | multi（默认 single；multi 下每个应用一个宿主窗口，
                                  帧经 vsock 回传，不依赖运行期新增 scanout）
  --fps <30..240>                 显示刷新率（默认 60）
  --keymap <toml>                 挂载并校验 gameDroid 键位映射配置（M7）
  --fair-mode                     强制启用键位公平模式校验（M7）
  --location <lat,lon|host>       启动后向客机下发初始位置（M6）
  --quiet-serial                  收敛串口内核日志级别为 loglevel=4
  --no-boot-probe                 不占用 ttyS0、不等待启动完成；串口留给外部控制台
                                  （如 tools/m0/console.py），由它探测启动并下发命令
  --logcat                        落盘客机 /dev/hvc2 logcat 到 logcat.log
  --debug-shell                   把 virtio-console num=6（/dev/hvc5）开成命名管道，
                                  客机执行 `exec sh </dev/hvc5 >/dev/hvc5 2>&1 &` 后可用
                                  tools/m0/console.py pipeshell 连接；路径写在 last-state.env
  --console-script <文件>         启动完成后把追加到该文件的行写进 ttyS0（每条间隔 1.2 秒），
                                  输出落在 console-input.log；用于向客机下发调试命令
  --no-sensors                    禁用内置 sensors HAL 宿主响应
  --native-bridge <模式>          覆盖 bootconfig NativeBridge：berberis | libndk | off
  --balloon-page-reporting        开启 virtio-balloon 空闲页回报
  --exit-stats                    退出时输出 VM exit 统计
  --keep-running                  启动后保持运行并启用命令管道（openwsa apps/launch/install）
  --stop-after-idle <秒>          启动后再运行指定秒数后优雅停止
  --timeout <秒>                  等待启动超时时间（默认 120）"
    );
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn parse_args(args: &[&str]) -> Result<Command, ParseError> {
        parse(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn empty_args_show_help() {
        assert!(matches!(parse_args(&[]), Ok(Command::Help)));
    }

    #[test]
    fn doctor_defaults_to_non_strict() {
        assert!(matches!(
            parse_args(&["doctor"]),
            Ok(Command::Doctor { strict: false })
        ));
    }

    #[test]
    fn doctor_accepts_strict() {
        assert!(matches!(
            parse_args(&["doctor", "--strict"]),
            Ok(Command::Doctor { strict: true })
        ));
    }

    #[test]
    fn doctor_rejects_unknown_option() {
        assert!(matches!(
            parse_args(&["doctor", "--frobnicate"]),
            Err(ParseError::Unknown(arg)) if arg == "--frobnicate"
        ));
    }

    #[test]
    fn run_parses_options() {
        let cmd = parse_args(&[
            "run",
            "--media",
            "D:\\img",
            "--cpus",
            "4",
            "--mem",
            "4096",
            "--display",
            "legacy",
            "--dpi",
            "auto",
            "--quiet-serial",
            "--logcat",
            "--stop-after-idle",
            "5",
        ]);
        let Ok(Command::Run(cfg)) = cmd else {
            panic!("expected Run command");
        };
        assert_eq!(cfg.cpus, 4);
        assert_eq!(cfg.memory_mib, 4096);
        assert_eq!(cfg.preset, DisplayPreset::Legacy);
        assert!(cfg.auto_dpi);
        assert!(cfg.quiet_serial);
        assert!(cfg.logcat);
        assert_eq!(cfg.stop_after_idle_secs, Some(5));
    }

    #[test]
    fn stop_parses_pipe() {
        let cmd = parse_args(&["stop", "--control-pipe", r"\\.\pipe\test"]);
        let Ok(Command::Stop(cfg)) = cmd else {
            panic!("expected Stop command");
        };
        assert_eq!(cfg.control_pipe.as_deref(), Some(r"\\.\pipe\test"));
    }

    #[test]
    fn launch_takes_package_and_options() {
        let Ok(Command::App(cfg)) = parse_args(&[
            "launch",
            "com.android.settings",
            "--activity",
            ".Settings",
            "--display",
            "2",
            "--no-wait",
            "--command-pipe",
            r"\\.\pipe\openwsa-cmd-x",
        ]) else {
            panic!("expected App");
        };
        assert!(cfg.no_wait);
        assert_eq!(cfg.command_pipe.as_deref(), Some(r"\\.\pipe\openwsa-cmd-x"));
        assert_eq!(
            cfg.action,
            AppAction::Launch {
                package: "com.android.settings".into(),
                activity: ".Settings".into(),
                display_id: Some(2),
                window: false,
            }
        );
    }

    #[test]
    fn launch_window_and_window_mode_parse() {
        let Ok(Command::App(cfg)) = parse_args(&["launch", "com.android.settings", "--window"])
        else {
            panic!("expected App");
        };
        assert!(matches!(cfg.action, AppAction::Launch { window: true, .. }));

        let Ok(Command::Run(run)) = parse_args(&["run", "--window-mode", "multi"]) else {
            panic!("expected Run");
        };
        assert!(run.window_mode.is_multi());
        assert!(matches!(
            parse_args(&["run", "--window-mode", "quad"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "--window-mode"
        ));
    }

    #[test]
    fn launch_and_install_require_their_positional() {
        assert!(matches!(
            parse_args(&["launch"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "launch"
        ));
        assert!(matches!(
            parse_args(&["install", "--no-wait"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "install"
        ));
        assert!(matches!(
            parse_args(&["kill"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "kill"
        ));
    }

    #[test]
    fn install_apps_status_focus_shortcuts_parse() {
        let Ok(Command::App(cfg)) = parse_args(&["install", r"D:\apk\demo.apk"]) else {
            panic!("expected App");
        };
        assert_eq!(
            cfg.action,
            AppAction::Install {
                apk: PathBuf::from(r"D:\apk\demo.apk")
            }
        );
        assert!(!cfg.no_wait);

        for (sub, expected) in [
            ("apps", AppAction::Apps),
            ("status", AppAction::Status),
            ("focus", AppAction::Focus),
        ] {
            let Ok(Command::App(cfg)) = parse_args(&[sub]) else {
                panic!("expected App for {sub}");
            };
            assert_eq!(cfg.action, expected);
        }

        let Ok(Command::App(cfg)) = parse_args(&["shortcuts", "--dir", r"D:\menu"]) else {
            panic!("expected App");
        };
        assert_eq!(
            cfg.action,
            AppAction::Shortcuts {
                directory: Some(PathBuf::from(r"D:\menu"))
            }
        );
    }

    #[test]
    fn app_commands_reject_stray_arguments() {
        // 位置参数只属于 launch / kill / install，且只能有一个。
        assert!(matches!(
            parse_args(&["status", "extra"]),
            Err(ParseError::Unknown(arg)) if arg == "extra"
        ));
        assert!(matches!(
            parse_args(&["launch", "a.b", "c.d"]),
            Err(ParseError::Unknown(arg)) if arg == "c.d"
        ));
        // 选项只在对应子命令里有效。
        assert!(matches!(
            parse_args(&["kill", "a.b", "--display", "1"]),
            Err(ParseError::Unknown(arg)) if arg == "--display"
        ));
        assert!(matches!(
            parse_args(&["launch", "a.b", "--display", "x"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "--display"
        ));
    }

    #[test]
    fn version_flags() {
        assert!(matches!(parse_args(&["--version"]), Ok(Command::Version)));
        assert!(matches!(parse_args(&["-V"]), Ok(Command::Version)));
    }

    #[test]
    fn balloon_and_display_parse() {
        let Ok(Command::Balloon(b)) =
            parse_args(&["balloon", "1536", "--control-pipe", r"\\.\pipe\p"])
        else {
            panic!("expected Balloon");
        };
        assert!(matches!(b.action, BalloonAction::SetMib(1536)));

        let Ok(Command::Display(d)) = parse_args(&[
            "display", "add", "--width", "480", "--height", "800", "--dpi", "240",
        ]) else {
            panic!("expected Display");
        };
        assert!(matches!(
            d.action,
            DisplayAction::Add {
                width: 480,
                height: 800,
                dpi: 240
            }
        ));

        let Ok(Command::Run(r)) = parse_args(&[
            "run",
            "--sandbox",
            "--guest-ime",
            "--no-clipboard",
            "--share",
            r"work=D:\tmp",
        ]) else {
            panic!("expected Run");
        };
        assert!(r.enable_sandbox);
        assert!(!r.host_ime);
        assert!(!r.clipboard_enabled);
        assert_eq!(r.share_dirs, vec![r"work=D:\tmp"]);
        assert!(!r.host_proxy, "宿主代理默认不同步给客机");
    }

    #[test]
    fn m4_to_m7_commands_and_run_flags_parse() {
        let Ok(Command::Run(r)) = parse_args(&[
            "run",
            "--restore",
            r"D:\snap",
            "--fixed-memory",
            "--hugepages",
            "--trim-devices",
            "--game-mode",
            "--fps",
            "120",
            "--keymap",
            r"D:\game.toml",
            "--fair-mode",
            "--location",
            "31.23,121.47",
            "--host-proxy",
        ]) else {
            panic!("expected Run");
        };
        assert_eq!(r.restore.as_deref(), Some(Path::new(r"D:\snap")));
        assert!(r.fixed_memory);
        assert!(r.hugepages);
        assert!(r.trim_devices);
        assert!(r.game_mode);
        assert_eq!(r.fps, 120);
        assert_eq!(r.keymap.as_deref(), Some(Path::new(r"D:\game.toml")));
        assert!(r.fair_mode);
        assert_eq!(r.location.as_deref(), Some("31.23,121.47"));
        assert!(r.host_proxy);

        assert!(matches!(
            parse_args(&["snapshot", "take", r"D:\snap", "--compress"]),
            Ok(Command::Snapshot(s)) if s.compress && s.path == Path::new(r"D:\snap")
        ));
        assert!(matches!(
            parse_args(&["location", "clear"]),
            Ok(Command::Location(l)) if matches!(l.action, LocationAction::Clear)
        ));
        assert!(matches!(
            parse_args(&["camera", "list"]),
            Ok(Command::Camera(c)) if matches!(c.action, CameraAction::List)
        ));
        assert!(matches!(
            parse_args(&["keymap", "validate", r"D:\k.toml", "--fair-mode"]),
            Ok(Command::KeymapValidate(k)) if k.fair_mode
        ));
        assert!(matches!(
            parse_args(&["settings", "--print"]),
            Ok(Command::Settings(s)) if !s.open_ui
        ));
        assert!(matches!(
            parse_args(&["gui", "--log-dir", r"D:\logs", "--page", "settings"]),
            Ok(Command::Gui(g))
                if g.log_dir.as_deref() == Some(Path::new(r"D:\logs"))
                    && g.initial_page == Some(Page::Settings)
        ));
        assert!(matches!(
            parse_args(&["gui"]),
            Ok(Command::Gui(g)) if g.log_dir.is_none() && g.initial_page.is_none()
        ));
    }

    #[test]
    fn camera_auto_defaults_off_and_is_opt_in() {
        // 默认不占摄像头：物理指示灯不能因为没加参数就常亮。
        assert!(matches!(
            parse_args(&["run"]),
            Ok(Command::Run(cfg)) if !cfg.camera_auto
        ));
        assert!(matches!(
            parse_args(&["run", "--camera-auto"]),
            Ok(Command::Run(cfg)) if cfg.camera_auto
        ));
        assert!(matches!(
            parse_args(&["run", "--camera-auto", "--no-camera-auto"]),
            Ok(Command::Run(cfg)) if !cfg.camera_auto
        ));
    }

    #[test]
    fn camera_auto_size_defaults_to_720p_and_is_overridable() {
        // 16:9 铺满客机预览宽度；1:1 的 960x960 实测会让相机应用反复重开会话。
        assert!(matches!(
            parse_args(&["run", "--camera-auto"]),
            Ok(Command::Run(cfg)) if cfg.camera_auto_size == (1280, 720)
        ));
        assert!(matches!(
            parse_args(&["run", "--camera-auto", "--camera-auto-size", "1920x1080"]),
            Ok(Command::Run(cfg)) if cfg.camera_auto_size == (1920, 1080)
        ));
        assert!(matches!(
            parse_args(&["run", "--camera-auto-size", "640x480"]),
            Ok(Command::Run(cfg)) if cfg.camera_auto_size == (640, 480)
        ));
    }

    #[test]
    fn camera_auto_size_rejects_portrait_and_odd_sizes() {
        // 外接摄像头 HAL 在 VIDIOC_ENUM_FRAMESIZES 里丢弃 h > w 的档位：竖屏尺寸会让
        // HAL 一档都不报、相机应用看不到镜头，所以在命令行就拒绝。
        assert!(matches!(
            parse_args(&["run", "--camera-auto-size", "720x1280"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "--camera-auto-size"
        ));
        assert!(matches!(
            parse_args(&["run", "--camera-auto-size", "1281x721"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "--camera-auto-size"
        ));
        assert!(matches!(
            parse_args(&["run", "--camera-auto-size", "1280"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "--camera-auto-size"
        ));
    }

    #[test]
    fn camera_stream_parses_device_size_and_source() {
        let Ok(Command::Camera(cfg)) = parse_args(&[
            "camera",
            "stream",
            "--device",
            "Integrated Camera",
            "--size",
            "640x480",
            "--fps",
            "15",
            "--format",
            "mjpg",
            "--source",
            "test",
            "--log-dir",
            r"D:\run",
        ]) else {
            panic!("expected camera stream");
        };
        assert_eq!(cfg.log_dir.as_deref(), Some(Path::new(r"D:\run")));
        match cfg.action {
            CameraAction::Stream {
                device,
                width,
                height,
                fps,
                format,
                source,
            } => {
                assert_eq!(device.as_deref(), Some("Integrated Camera"));
                assert_eq!((width, height, fps), (640, 480, 15));
                assert_eq!(format, "mjpg");
                assert_eq!(source, "test");
            }
            other => panic!("unexpected action {other:?}"),
        }

        // 默认值：1280x720@30、mjpg、host 源（与 --camera-auto-size 的默认档一致）。
        let Ok(Command::Camera(cfg)) = parse_args(&["camera", "stream"]) else {
            panic!("expected default camera stream");
        };
        assert!(matches!(
            cfg.action,
            CameraAction::Stream {
                device: None,
                width: 1280,
                height: 720,
                fps: 30,
                ref format,
                ref source,
            } if format == "mjpg" && source == "host"
        ));

        assert!(matches!(
            parse_args(&["camera", "stop"]),
            Ok(Command::Camera(cfg)) if matches!(cfg.action, CameraAction::Stop)
        ));
        assert!(matches!(
            parse_args(&["camera", "stream", "--size", "640"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "--size"
        ));
    }

    #[test]
    fn setup_and_init_flags_parse() {
        let Ok(Command::Setup(cfg)) = parse_args(&[
            "setup",
            "--auto",
            "--enable-whp",
            "--media",
            r"D:\media",
            "--crosvm",
            r"D:\crosvm.exe",
        ]) else {
            panic!("expected Setup");
        };
        assert!(cfg.apply);
        assert!(cfg.enable_whp);
        assert!(!cfg.check_only);
        assert_eq!(cfg.media_dir.as_deref(), Some(Path::new(r"D:\media")));
        assert_eq!(cfg.crosvm.as_deref(), Some(Path::new(r"D:\crosvm.exe")));

        assert!(matches!(
            parse_args(&["init", "--check"]),
            Ok(Command::Setup(c)) if c.check_only && !c.apply
        ));
    }

    #[test]
    fn run_parses_native_bridge_flag() {
        let Ok(Command::Run(cfg)) = parse_args(&["run", "--native-bridge", "libndk"]) else {
            panic!("expected Run");
        };
        assert_eq!(cfg.native_bridge, Some(NativeBridge::Libndk));

        let Ok(Command::Run(cfg)) = parse_args(&["run", "--native-bridge", "off"]) else {
            panic!("expected Run");
        };
        assert_eq!(cfg.native_bridge, Some(NativeBridge::Off));

        assert!(matches!(
            parse_args(&["run", "--native-bridge", "unknown"]),
            Err(ParseError::InvalidValue { flag, .. }) if flag == "--native-bridge"
        ));
    }
}

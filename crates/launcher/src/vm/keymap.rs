//! 从 gameDroid 移植的触控键位映射（TOML）与公平模式校验（M7）。
//!
//! 典型配置文件结构：
//! ```toml
//! [meta]
//! name = "FPS Default"
//! fair_mode = true
//! width = 1280
//! height = 720
//!
//! [[tap]]
//! key = "Space"
//! x = 1080
//! y = 590
//! label = "Jump"
//!
//! [[dpad]]
//! up = "W"
//! down = "S"
//! left = "A"
//! right = "D"
//! cx = 220
//! cy = 540
//! radius = 120
//!
//! [[aim]]
//! toggle_key = "Backquote"
//! cx = 860
//! cy = 360
//! sensitivity = 1.0
//! ```

use std::collections::HashSet;
use std::path::Path;

use super::bridge::json_escape;

const MIN_FAIR_SWIPE_DURATION_MS: u32 = 25;

#[derive(Debug, Clone, PartialEq)]
pub struct KeymapMeta {
    pub name: String,
    pub fair_mode: bool,
    pub width: u32,
    pub height: u32,
}

impl Default for KeymapMeta {
    fn default() -> Self {
        Self {
            name: "default".to_string(),
            fair_mode: true,
            width: 1280,
            height: 720,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TapBinding {
    pub key: String,
    pub x: u32,
    pub y: u32,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DpadBinding {
    pub up: String,
    pub down: String,
    pub left: String,
    pub right: String,
    pub cx: u32,
    pub cy: u32,
    pub radius: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AimBinding {
    pub toggle_key: String,
    pub cx: u32,
    pub cy: u32,
    pub sensitivity: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SwipeBinding {
    pub key: String,
    pub x1: u32,
    pub y1: u32,
    pub x2: u32,
    pub y2: u32,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeymapProfile {
    pub meta: KeymapMeta,
    pub taps: Vec<TapBinding>,
    pub dpads: Vec<DpadBinding>,
    pub aims: Vec<AimBinding>,
    pub swipes: Vec<SwipeBinding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Root,
    Meta,
    Tap,
    Dpad,
    Aim,
    Swipe,
}

impl KeymapProfile {
    /// 从文件加载并校验键位配置。`enforce_fair` 为真时强制按公平模式检查。
    pub fn load(path: &Path, enforce_fair: bool) -> Result<Self, String> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| format!("读取键位配置 {} 失败: {e}", path.display()))?;
        Self::parse(&content, enforce_fair)
    }

    /// 解析 TOML 键位文本；不依赖第三方 TOML crate 以保持纯离线单二进制构建。
    pub fn parse(src: &str, enforce_fair: bool) -> Result<Self, String> {
        let mut profile = Self::default();
        let mut section = Section::Root;

        for (idx, raw_line) in src.lines().enumerate() {
            let line = strip_toml_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = match line {
                    "[meta]" => Section::Meta,
                    "[[tap]]" => {
                        profile.taps.push(TapBinding {
                            key: String::new(),
                            x: 0,
                            y: 0,
                            label: String::new(),
                        });
                        Section::Tap
                    }
                    "[[dpad]]" => {
                        profile.dpads.push(DpadBinding {
                            up: "W".to_string(),
                            down: "S".to_string(),
                            left: "A".to_string(),
                            right: "D".to_string(),
                            cx: 220,
                            cy: 540,
                            radius: 110,
                        });
                        Section::Dpad
                    }
                    "[[aim]]" => {
                        profile.aims.push(AimBinding {
                            toggle_key: "Backquote".to_string(),
                            cx: 860,
                            cy: 360,
                            sensitivity: 1.0,
                        });
                        Section::Aim
                    }
                    "[[swipe]]" => {
                        profile.swipes.push(SwipeBinding {
                            key: String::new(),
                            x1: 0,
                            y1: 0,
                            x2: 0,
                            y2: 0,
                            duration_ms: 80,
                        });
                        Section::Swipe
                    }
                    other => {
                        return Err(format!("第 {} 行存在未知 TOML 节: {other}", idx + 1));
                    }
                };
                continue;
            }

            let Some((raw_k, raw_v)) = line.split_once('=') else {
                return Err(format!("第 {} 行语法无效（缺少 `=`）: {line}", idx + 1));
            };
            let key = raw_k.trim();
            let val = raw_v.trim();
            match section {
                Section::Root | Section::Meta => apply_meta(&mut profile.meta, key, val, idx + 1)?,
                Section::Tap => apply_tap(profile.taps.last_mut().unwrap(), key, val, idx + 1)?,
                Section::Dpad => apply_dpad(profile.dpads.last_mut().unwrap(), key, val, idx + 1)?,
                Section::Aim => apply_aim(profile.aims.last_mut().unwrap(), key, val, idx + 1)?,
                Section::Swipe => {
                    apply_swipe(profile.swipes.last_mut().unwrap(), key, val, idx + 1)?;
                }
            }
        }

        profile.validate(enforce_fair)?;
        Ok(profile)
    }

    /// 公平模式与基础坐标合法性校验：禁止一键多宏触发与极短连点脚本。
    pub fn validate(&self, enforce_fair: bool) -> Result<(), String> {
        let fair = enforce_fair || self.meta.fair_mode;
        let mut seen_keys = HashSet::new();

        for tap in &self.taps {
            if tap.key.is_empty() {
                return Err("存在缺少 `key` 的 [[tap]] 绑定".to_string());
            }
            let norm = tap.key.to_ascii_lowercase();
            if fair && !seen_keys.insert(norm.clone()) {
                return Err(format!(
                    "公平模式禁止一键多宏映射（重复绑定按键 `{}`）",
                    tap.key
                ));
            }
        }

        for dpad in &self.dpads {
            for k in [&dpad.up, &dpad.down, &dpad.left, &dpad.right] {
                if k.is_empty() {
                    return Err("[[dpad]] 四个方向键不能为空".to_string());
                }
                let norm = k.to_ascii_lowercase();
                if fair && !seen_keys.insert(norm) {
                    return Err(format!("公平模式禁止方向键与其它动作复用（按键 `{k}`）"));
                }
            }
            if dpad.radius == 0 {
                return Err("[[dpad]] radius 必须大于 0".to_string());
            }
        }

        for swipe in &self.swipes {
            if swipe.key.is_empty() {
                return Err("存在缺少 `key` 的 [[swipe]] 绑定".to_string());
            }
            let norm = swipe.key.to_ascii_lowercase();
            if fair && !seen_keys.insert(norm) {
                return Err(format!(
                    "公平模式禁止一键多宏映射（重复绑定按键 `{}`）",
                    swipe.key
                ));
            }
            if fair && swipe.duration_ms < MIN_FAIR_SWIPE_DURATION_MS {
                return Err(format!(
                    "公平模式要求 [[swipe]] duration_ms >= {MIN_FAIR_SWIPE_DURATION_MS}（按键 `{}` 当前为 {}）",
                    swipe.key, swipe.duration_ms
                ));
            }
        }

        Ok(())
    }

    pub fn to_json_summary(&self) -> String {
        format!(
            "{{\"name\":{},\"fair_mode\":{},\"width\":{},\"height\":{},\"taps\":{},\"dpads\":{},\"aims\":{},\"swipes\":{}}}",
            json_escape(&self.meta.name),
            self.meta.fair_mode,
            self.meta.width,
            self.meta.height,
            self.taps.len(),
            self.dpads.len(),
            self.aims.len(),
            self.swipes.len(),
        )
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..i],
            _ => {}
        }
    }
    line
}

fn parse_str_val(val: &str, line_no: usize) -> Result<String, String> {
    if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
        Ok(val[1..val.len() - 1].replace("\\\"", "\""))
    } else if val.len() >= 2 && val.starts_with('\'') && val.ends_with('\'') {
        Ok(val[1..val.len() - 1].to_string())
    } else {
        Err(format!("第 {line_no} 行期望字符串字面量: {val}"))
    }
}

fn parse_u32_val(val: &str, line_no: usize) -> Result<u32, String> {
    val.parse::<u32>()
        .map_err(|_| format!("第 {line_no} 行期望无符号整数: {val}"))
}

fn parse_f32_val(val: &str, line_no: usize) -> Result<f32, String> {
    val.parse::<f32>()
        .map_err(|_| format!("第 {line_no} 行期望浮点数: {val}"))
}

fn parse_bool_val(val: &str, line_no: usize) -> Result<bool, String> {
    match val {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("第 {line_no} 行期望布尔值 true/false: {val}")),
    }
}

fn apply_meta(meta: &mut KeymapMeta, k: &str, v: &str, line: usize) -> Result<(), String> {
    match k {
        "name" => meta.name = parse_str_val(v, line)?,
        "fair_mode" => meta.fair_mode = parse_bool_val(v, line)?,
        "width" => meta.width = parse_u32_val(v, line)?,
        "height" => meta.height = parse_u32_val(v, line)?,
        _ => {}
    }
    Ok(())
}

fn apply_tap(tap: &mut TapBinding, k: &str, v: &str, line: usize) -> Result<(), String> {
    match k {
        "key" => tap.key = parse_str_val(v, line)?,
        "x" => tap.x = parse_u32_val(v, line)?,
        "y" => tap.y = parse_u32_val(v, line)?,
        "label" => tap.label = parse_str_val(v, line)?,
        _ => {}
    }
    Ok(())
}

fn apply_dpad(dpad: &mut DpadBinding, k: &str, v: &str, line: usize) -> Result<(), String> {
    match k {
        "up" => dpad.up = parse_str_val(v, line)?,
        "down" => dpad.down = parse_str_val(v, line)?,
        "left" => dpad.left = parse_str_val(v, line)?,
        "right" => dpad.right = parse_str_val(v, line)?,
        "cx" => dpad.cx = parse_u32_val(v, line)?,
        "cy" => dpad.cy = parse_u32_val(v, line)?,
        "radius" => dpad.radius = parse_u32_val(v, line)?,
        _ => {}
    }
    Ok(())
}

fn apply_aim(aim: &mut AimBinding, k: &str, v: &str, line: usize) -> Result<(), String> {
    match k {
        "toggle_key" => aim.toggle_key = parse_str_val(v, line)?,
        "cx" => aim.cx = parse_u32_val(v, line)?,
        "cy" => aim.cy = parse_u32_val(v, line)?,
        "sensitivity" => aim.sensitivity = parse_f32_val(v, line)?,
        _ => {}
    }
    Ok(())
}

fn apply_swipe(swipe: &mut SwipeBinding, k: &str, v: &str, line: usize) -> Result<(), String> {
    match k {
        "key" => swipe.key = parse_str_val(v, line)?,
        "x1" => swipe.x1 = parse_u32_val(v, line)?,
        "y1" => swipe.y1 = parse_u32_val(v, line)?,
        "x2" => swipe.x2 = parse_u32_val(v, line)?,
        "y2" => swipe.y2 = parse_u32_val(v, line)?,
        "duration_ms" => swipe.duration_ms = parse_u32_val(v, line)?,
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_gamedroid_toml_profile_in_fair_mode() {
        let src = r#"
# Demo FPS profile
[meta]
name = "FPS Fair"
fair_mode = true
width = 1280
height = 720

[[dpad]]
up = "W"
down = "S"
left = "A"
right = "D"
cx = 220
cy = 540
radius = 120

[[tap]]
key = "Space"
x = 1100
y = 600
label = "Jump"

[[aim]]
toggle_key = "Backquote"
cx = 860
cy = 360
sensitivity = 1.25
"#;
        let parsed = KeymapProfile::parse(src, true).expect("parse fair profile");
        assert_eq!(parsed.meta.name, "FPS Fair");
        assert_eq!(parsed.dpads.len(), 1);
        assert_eq!(parsed.taps[0].key, "Space");
        assert_eq!(parsed.aims[0].sensitivity, 1.25);
    }

    #[test]
    fn fair_mode_rejects_duplicate_macro_key_and_subframe_swipe() {
        let dup_macro = r#"
[meta]
fair_mode = true
[[tap]]
key = "F"
x = 100
y = 100
[[tap]]
key = "f"
x = 200
y = 200
"#;
        let err = KeymapProfile::parse(dup_macro, true).unwrap_err();
        assert!(err.contains("公平模式"));

        let fast_swipe = r#"
[meta]
fair_mode = false
[[swipe]]
key = "Q"
x1 = 100
y1 = 100
x2 = 200
y2 = 200
duration_ms = 5
"#;
        assert!(KeymapProfile::parse(fast_swipe, false).is_ok());
        assert!(KeymapProfile::parse(fast_swipe, true).is_err());
    }
}

//! 图形化启动器自己的窗口偏好：上次的窗口尺寸与深浅主题。
//!
//! 与 `settings.toml`（VM 启动配置，`openwsa run` 也会读取）分开存放，避免把纯界面偏好
//! 混进命令行配置。文件保存在 `%LOCALAPPDATA%\OpenWSA\gui.toml`，缺失或损坏时静默回退默认值。

use std::io::Write;
use std::path::{Path, PathBuf};

use eframe::egui::Vec2;

/// 与主窗口 `with_min_inner_size` 保持一致。
pub const MIN_WIDTH: f32 = 880.0;
pub const MIN_HEIGHT: f32 = 620.0;
const DEFAULT_WIDTH: f32 = 1060.0;
const DEFAULT_HEIGHT: f32 = 720.0;
const MAX_WIDTH: f32 = 2560.0;
const MAX_HEIGHT: f32 = 1600.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GuiPrefs {
    pub dark_mode: bool,
    pub window_size: Option<Vec2>,
}

/// 偏好文件路径：`%LOCALAPPDATA%\OpenWSA\gui.toml`。
pub fn default_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("OpenWSA").join("gui.toml")
}

impl GuiPrefs {
    pub fn load() -> Self {
        Self::load_from(&default_path())
    }

    /// 读取失败、缺字段或数值越界时都回退到可用的默认值。
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut prefs = Self::default();
        let mut width = None;
        let mut height = None;
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "dark_mode" => prefs.dark_mode = matches!(value, "true" | "1"),
                "window_width" => width = value.parse::<f32>().ok(),
                "window_height" => height = value.parse::<f32>().ok(),
                _ => {}
            }
        }
        if let (Some(w), Some(h)) = (width, height) {
            prefs.window_size = Some(Vec2::new(
                w.clamp(MIN_WIDTH, MAX_WIDTH),
                h.clamp(MIN_HEIGHT, MAX_HEIGHT),
            ));
        }
        prefs
    }

    /// 尽力写入；失败不影响启动器继续运行。
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut text = String::from("# OpenWSA 图形化启动器窗口偏好（自动生成）\n");
        text.push_str(&format!("dark_mode = {}\n", self.dark_mode));
        if let Some(size) = self.window_size {
            text.push_str(&format!("window_width = {}\n", size.x.round()));
            text.push_str(&format!("window_height = {}\n", size.y.round()));
        }
        let mut file = std::fs::File::create(path)?;
        file.write_all(text.as_bytes())
    }

    pub fn initial_window_size(&self) -> Vec2 {
        self.window_size
            .unwrap_or(Vec2::new(DEFAULT_WIDTH, DEFAULT_HEIGHT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("openwsa-gui-prefs-{}-{tag}", std::process::id()))
            .join("gui.toml")
    }

    #[test]
    fn roundtrips_theme_and_window_size() {
        let path = temp_path("roundtrip");
        let prefs = GuiPrefs {
            dark_mode: true,
            window_size: Some(Vec2::new(1200.0, 800.0)),
        };
        prefs.save_to(&path).unwrap();
        assert_eq!(GuiPrefs::load_from(&path), prefs);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_file_uses_defaults() {
        let path = temp_path("missing");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(GuiPrefs::load_from(&path), GuiPrefs::default());
        assert_eq!(
            GuiPrefs::default().initial_window_size(),
            Vec2::new(1060.0, 720.0)
        );
    }

    #[test]
    fn out_of_range_size_is_clamped_to_usable_window() {
        let path = temp_path("clamp");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "dark_mode = 1\nwindow_width = 10\nwindow_height = 99999\n",
        )
        .unwrap();
        let prefs = GuiPrefs::load_from(&path);
        assert!(prefs.dark_mode);
        assert_eq!(prefs.window_size, Some(Vec2::new(MIN_WIDTH, MAX_HEIGHT)));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}

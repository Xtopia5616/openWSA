//! 显示预设、分辨率与密度计算。

/// 窗口显示的尺寸与默认像素密度预设，对齐 Cuttlefish / run-direct 约定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayPreset {
    Phone,
    Compact,
    HighRes,
    Legacy,
}

impl DisplayPreset {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "phone" => Some(Self::Phone),
            "compact" => Some(Self::Compact),
            "highres" | "high-res" => Some(Self::HighRes),
            "legacy" => Some(Self::Legacy),
            _ => None,
        }
    }

    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Phone => (720, 1600),
            Self::Compact => (432, 960),
            Self::HighRes => (864, 1920),
            Self::Legacy => (720, 1080),
        }
    }

    pub fn default_dpi(self) -> u32 {
        match self {
            Self::Phone => 320,
            Self::Compact => 192,
            Self::HighRes => 384,
            Self::Legacy => 280,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuMode {
    TwoD,
    GfxstreamGuestAngle,
}

impl GpuMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "2d" => Some(Self::TwoD),
            "gfxstream" | "gfxstream-guest-angle" => Some(Self::GfxstreamGuestAngle),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::TwoD => "2d",
            Self::GfxstreamGuestAngle => "gfxstream-guest-angle",
        }
    }

    #[cfg(test)]
    pub fn crosvm_gpu_arg(self, width: u32, height: u32, dpi: u32) -> String {
        self.crosvm_gpu_arg_with_fps(width, height, dpi, 60)
    }

    pub fn crosvm_gpu_arg_with_fps(self, width: u32, height: u32, dpi: u32, fps: u32) -> String {
        let base = match self {
            Self::TwoD => "backend=2d",
            Self::GfxstreamGuestAngle => {
                "backend=gfxstream,context-types=gfxstream-vulkan:gfxstream-composer,\
egl=false,gles=false,glx=false,vulkan=true,wsi=vulkan,surfaceless=true"
            }
        };
        let refresh = fps.clamp(30, 240);
        format!(
            "{base},displays=[[mode=windowed[{width},{height}],dpi=[{dpi},{dpi}],refresh-rate={refresh}]]"
        )
    }
}

/// `--dpi auto` 使用的客机显示密度。
///
/// 窗口客户区就是客机屏幕的物理像素（`mode=windowed[w,h]` 直接当客户区尺寸），宿主的
/// 显示缩放比例已经体现在窗口大小里，不能再乘一次：720×1600 的屏幕按 200% 宿主缩放
/// 算成 640 dpi 时，Android 只看到 180×400 dp，整个界面被放大一倍。这里直接用预设的
/// 基准密度（Phone 为 320，对应 360×800 dp）。
pub fn auto_dpi(preset: DisplayPreset) -> u32 {
    preset.default_dpi()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_dimensions_and_dpi() {
        assert_eq!(DisplayPreset::Phone.dimensions(), (720, 1600));
        assert_eq!(DisplayPreset::Phone.default_dpi(), 320);
        assert_eq!(DisplayPreset::Legacy.dimensions(), (720, 1080));
        assert_eq!(DisplayPreset::Legacy.default_dpi(), 280);
    }

    #[test]
    fn auto_dpi_keeps_the_preset_density() {
        assert_eq!(auto_dpi(DisplayPreset::Phone), 320);
        assert_eq!(auto_dpi(DisplayPreset::Legacy), 280);
    }

    #[test]
    fn gpu_arg_contains_display_params() {
        let arg = GpuMode::GfxstreamGuestAngle.crosvm_gpu_arg(720, 1600, 320);
        assert!(arg.contains("backend=gfxstream"));
        assert!(arg.contains("displays=[[mode=windowed[720,1600],dpi=[320,320],refresh-rate=60]]"));
    }
}

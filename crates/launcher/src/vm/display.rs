//! 显示预设、分辨率与宿主 DPI 计算。

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDpiForSystem() -> u32;
}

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

/// 读取系统当前 DPI 并按基准预设缩放，结果限制在合理范围 `[120, 640]`。
pub fn host_scaled_dpi(preset: DisplayPreset) -> u32 {
    // SAFETY: GetDpiForSystem 无参数，始终安全，失败时返回 0。
    let sys_dpi = unsafe { GetDpiForSystem() };
    scale_dpi_for_host(preset, sys_dpi)
}

pub fn scale_dpi_for_host(preset: DisplayPreset, host_dpi: u32) -> u32 {
    let base = preset.default_dpi();
    if host_dpi == 0 {
        return base;
    }
    let scaled = (u64::from(base) * u64::from(host_dpi) + 48) / 96;
    scaled.clamp(120, 640) as u32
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
    fn host_dpi_scaling() {
        assert_eq!(scale_dpi_for_host(DisplayPreset::Phone, 0), 320);
        assert_eq!(scale_dpi_for_host(DisplayPreset::Phone, 96), 320);
        assert_eq!(scale_dpi_for_host(DisplayPreset::Phone, 144), 480);
        assert_eq!(scale_dpi_for_host(DisplayPreset::Legacy, 288), 640);
    }

    #[test]
    fn gpu_arg_contains_display_params() {
        let arg = GpuMode::GfxstreamGuestAngle.crosvm_gpu_arg(720, 1600, 320);
        assert!(arg.contains("backend=gfxstream"));
        assert!(arg.contains("displays=[[mode=windowed[720,1600],dpi=[320,320],refresh-rate=60]]"));
    }
}

//! 宿主 Windows 定位桥接（M6）：读取 Windows Location API 或手动坐标并下发客机。

use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocationFix {
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
    pub accuracy: f32,
    pub speed: f32,
    pub bearing: f32,
}

/// 解析 `<lat>,<lon>[,<alt>]` 格式的坐标参数，校验 WGS84 范围。
pub fn parse_location_spec(spec: &str) -> Result<LocationFix, String> {
    let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
    if parts.len() < 2 || parts.len() > 3 {
        return Err(format!("位置格式应为 `<lat>,<lon>[,<alt>]`，收到 `{spec}`"));
    }
    let lat: f64 = parts[0]
        .parse()
        .map_err(|_| format!("无效纬度 `{}`", parts[0]))?;
    let lon: f64 = parts[1]
        .parse()
        .map_err(|_| format!("无效经度 `{}`", parts[1]))?;
    let alt: f64 = if parts.len() == 3 {
        parts[2]
            .parse()
            .map_err(|_| format!("无效海拔 `{}`", parts[2]))?
    } else {
        0.0
    };
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(format!("经纬度越界：lat={lat}, lon={lon}"));
    }
    Ok(LocationFix {
        lat,
        lon,
        alt,
        accuracy: 5.0,
        speed: 0.0,
        bearing: 0.0,
    })
}

/// 调用 Windows.Devices.Geolocation.Geolocator 读取本机实时定位。
/// 宿主未开启定位权限或服务时返回明确的阻塞原因，不静默伪造坐标。
pub fn query_windows_location(timeout_secs: u64) -> Result<LocationFix, String> {
    let script = format!(
        "$ErrorActionPreference='Stop';\
        Add-Type -AssemblyName System.Runtime.WindowsRuntime;\
        $null=[Windows.Devices.Geolocation.Geolocator,Windows.Devices.Geolocation,ContentType=WindowsRuntime];\
        $g=[Windows.Devices.Geolocation.Geolocator]::new();\
        $op=$g.GetGeopositionAsync();\
        $deadline=(Get-Date).AddSeconds({timeout_secs});\
        while($op.Status -eq 'Started' -and (Get-Date) -lt $deadline){{ Start-Sleep -Milliseconds 100 }};\
        if($op.Status -ne 'Completed'){{ throw ('status='+$op.Status+';error='+$op.ErrorCode) }};\
        $p=$op.GetResults().Coordinate;\
        \"$($p.Point.Position.Latitude),$($p.Point.Position.Longitude),$($p.Point.Position.Altitude),$($p.Accuracy)\""
    );
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .map_err(|e| format!("启动 Windows Geolocation 查询失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("Windows 定位不可用或已禁用: {stderr}"));
    }
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let cols: Vec<&str> = line.split(',').map(str::trim).collect();
    if cols.len() < 4 {
        return Err(format!("无法解析 Windows 定位输出: `{line}`"));
    }
    let mut fix = parse_location_spec(&format!("{},{},{}", cols[0], cols[1], cols[2]))?;
    if let Ok(acc) = cols[3].parse::<f32>()
        && acc.is_finite()
        && acc > 0.0
    {
        fix.accuracy = acc;
    }
    Ok(fix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_invalid_wgs84_coordinates() {
        let fix = parse_location_spec("31.2304, 121.4737, 12.5").unwrap();
        assert!((fix.lat - 31.2304).abs() < 1e-6);
        assert!((fix.lon - 121.4737).abs() < 1e-6);
        assert!((fix.alt - 12.5).abs() < 1e-6);

        assert!(parse_location_spec("95.0,121.0").is_err());
        assert!(parse_location_spec("31.2").is_err());
    }
}

//! Windows 开始菜单快捷方式（`.lnk`）生成。
//!
//! 仓库离线 vendor 目录里只有 `windows-sys`，它没有 `IShellLinkW` 的 COM 接口定义；
//! 为了不把 `windows` crate 拉进离线依赖，这里直接按 MS-SHLLINK 规范写最小可用的
//! Shell Link：`LinkInfo` 里带绝对路径，`StringData` 里带相对路径、工作目录、命令行
//! 参数与图标位置，全部用 Unicode 字符串。资源管理器按 `LinkInfo` 解析目标。

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;
use std::path::PathBuf;

const HEADER_SIZE: u32 = 0x4C;
const LINK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const SHOW_COMMAND_NORMAL: u32 = 1;

const HAS_LINK_INFO: u32 = 0x0000_0002;
const HAS_RELATIVE_PATH: u32 = 0x0000_0008;
const HAS_WORKING_DIR: u32 = 0x0000_0010;
const HAS_ARGUMENTS: u32 = 0x0000_0020;
const HAS_ICON_LOCATION: u32 = 0x0000_0040;
const IS_UNICODE: u32 = 0x0000_0080;

const LINK_INFO_HEADER_SIZE: u32 = 0x1C;
const LINK_INFO_VOLUME_ID_AND_LOCAL_BASE_PATH: u32 = 0x1;
const DRIVE_FIXED: u32 = 3;

/// 一条快捷方式的描述。文件名由调用方用 [`sanitize_file_name`] 另行决定。
pub struct ShortcutSpec {
    /// 目标可执行文件。
    pub target: PathBuf,
    /// 命令行参数（可为空）。
    pub arguments: String,
    /// 工作目录。
    pub working_dir: PathBuf,
    /// 图标文件路径（缺省时沿用 `target`）。
    pub icon: Option<PathBuf>,
}

impl ShortcutSpec {
    pub fn new(target: &Path, arguments: &str, working_dir: &Path) -> Self {
        Self {
            target: target.to_path_buf(),
            arguments: arguments.to_string(),
            working_dir: working_dir.to_path_buf(),
            icon: None,
        }
    }

    pub fn with_icon(mut self, icon: PathBuf) -> Self {
        self.icon = Some(icon);
        self
    }
}

/// 把 `label` 洗成合法文件名，保留中文与常见符号。
pub fn sanitize_file_name(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for ch in label.chars() {
        if matches!(
            ch,
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'
        ) || ch.is_control()
        {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_end_matches('.').to_string();
    if trimmed.is_empty() {
        "OpenWSA".to_string()
    } else if trimmed.chars().count() > 120 {
        trimmed.chars().take(120).collect()
    } else {
        trimmed
    }
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_string_data(out: &mut Vec<u8>, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    push_u32(out, 0); // 占位，最后回填字符计数
    let start = out.len();
    for unit in &wide {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    let count = ((out.len() - start) / 2) as u16;
    let len_pos = start - 4;
    out[len_pos..len_pos + 2].copy_from_slice(&count.to_le_bytes());
}

/// 序列化一条 Shell Link。`target` 必须是本地绝对路径可执行文件。
pub fn build_shortcut(spec: &ShortcutSpec) -> io::Result<Vec<u8>> {
    let target = spec.target.to_string_lossy().into_owned();
    let working_dir = spec.working_dir.to_string_lossy().into_owned();
    let icon = spec
        .icon
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| target.clone());
    if target.contains('\0')
        || working_dir.contains('\0')
        || spec.arguments.contains('\0')
        || icon.contains('\0')
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "路径包含 NUL"));
    }

    let mut out = Vec::with_capacity(1024);
    push_u32(&mut out, HEADER_SIZE);
    out.extend_from_slice(&LINK_CLSID);
    let flags = HAS_LINK_INFO
        | HAS_RELATIVE_PATH
        | HAS_WORKING_DIR
        | HAS_ARGUMENTS
        | HAS_ICON_LOCATION
        | IS_UNICODE;
    push_u32(&mut out, flags);
    push_u32(&mut out, FILE_ATTRIBUTE_NORMAL);
    for _ in 0..3 {
        out.extend_from_slice(&0u64.to_le_bytes()); // Creation/Access/Write time
    }
    push_u32(&mut out, 0); // FileSize
    push_u32(&mut out, 0); // IconIndex
    push_u32(&mut out, SHOW_COMMAND_NORMAL);
    out.extend_from_slice(&0u16.to_le_bytes()); // HotKey
    out.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    push_u32(&mut out, 0); // Reserved
    push_u32(&mut out, 0); // Reserved
    debug_assert_eq!(out.len(), HEADER_SIZE as usize);

    // LinkInfo：只带绝对路径，不带网络相对链接。
    let base_path = target.as_bytes().to_vec();
    let volume_id_size: u32 = 17; // 16 字节固定头 + 1 字节空卷标
    let local_base_path_offset = LINK_INFO_HEADER_SIZE + volume_id_size;
    let common_path_suffix_offset = local_base_path_offset + base_path.len() as u32 + 1;
    let link_info_size = common_path_suffix_offset + 1;
    push_u32(&mut out, link_info_size);
    push_u32(&mut out, LINK_INFO_HEADER_SIZE);
    push_u32(&mut out, LINK_INFO_VOLUME_ID_AND_LOCAL_BASE_PATH);
    push_u32(&mut out, LINK_INFO_HEADER_SIZE);
    push_u32(&mut out, local_base_path_offset);
    push_u32(&mut out, 0); // CommonNetworkRelativeLinkOffset
    push_u32(&mut out, common_path_suffix_offset);
    push_u32(&mut out, volume_id_size);
    push_u32(&mut out, DRIVE_FIXED);
    push_u32(&mut out, 0); // DriveSerialNumber
    push_u32(&mut out, 0x10); // VolumeLabelOffset
    out.push(0); // 空卷标
    out.extend_from_slice(&base_path);
    out.push(0);
    out.push(0); // CommonPathSuffix 为空

    // StringData
    push_string_data(&mut out, &target); // RELATIVE_PATH（绝对路径同样可解析）
    push_string_data(&mut out, &working_dir); // WORKING_DIR
    push_string_data(&mut out, &spec.arguments); // COMMAND_LINE_ARGUMENTS
    push_string_data(&mut out, &icon); // ICON_LOCATION

    // ExtraData 终止块
    push_u32(&mut out, 0);
    Ok(out)
}

/// 写一条快捷方式到 `path`（父目录自动创建）。
pub fn write_shortcut(path: &Path, spec: &ShortcutSpec) -> io::Result<()> {
    let bytes = build_shortcut(spec)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// 最小无依赖 Base64 解码器，用于把客机上报的 PNG 图标还原为字节。
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            break;
        }
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1;
        }
    }
    Some(out)
}

/// 把 PNG 图像包装为 Windows `.ico`（Vista+ 资源管理器与任务栏原生支持 PNG 帧）。
pub fn png_to_ico(png: &[u8]) -> Option<Vec<u8>> {
    // 8 字节 PNG 头 + 4 字节 IHDR 长度 + 4 字节 "IHDR" + 8 字节宽高。
    if png.len() < 24 || png[0..8] != PNG_SIGNATURE || &png[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(png[20..24].try_into().ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    let size = u32::try_from(png.len()).ok()?;
    let mut out = Vec::with_capacity(22 + png.len());
    // ICONDIR: Reserved(0), Type(1=ICO), Count(1)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    // ICONDIRENTRY: 0 表示 256px
    out.push(if width >= 256 { 0 } else { width as u8 });
    out.push(if height >= 256 { 0 } else { height as u8 });
    out.push(0); // bColorCount
    out.push(0); // bReserved
    out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
    out.extend_from_slice(&size.to_le_bytes()); // dwBytesInRes
    out.extend_from_slice(&22u32.to_le_bytes()); // dwImageOffset
    out.extend_from_slice(png);
    Some(out)
}

/// 生成结果统计。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ShortcutReport {
    pub written: usize,
    pub removed: usize,
    pub icons_written: usize,
    pub directory: PathBuf,
}

/// 记录上一次由 OpenWSA 写入的快捷方式文件名，每行一个。
///
/// 清理只针对清单里的名字，目录里用户自己的 `.lnk`（例如 `--dir` 指到了桌面）不会被碰。
const MANIFEST_NAME: &str = ".openwsa-shortcuts";
const ICONS_DIR_NAME: &str = ".icons";

fn read_manifest(directory: &Path) -> BTreeSet<String> {
    fs::read_to_string(directory.join(MANIFEST_NAME))
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 为 `(label, package)` 列表生成开始菜单快捷方式，并清理此前由本命令写入、现已卸载应用的快捷方式。
#[cfg(test)]
pub fn sync_shortcuts(
    apps: &[(String, String)],
    openwsa_exe: &Path,
    directory: &Path,
) -> io::Result<ShortcutReport> {
    let entries: Vec<(String, String, String)> = apps
        .iter()
        .map(|(label, package)| (label.clone(), package.clone(), String::new()))
        .collect();
    sync_shortcuts_with_icons(&entries, openwsa_exe, directory)
}

/// 为 `(label, package, icon_png_b64)` 列表生成开始菜单快捷方式与 `.ico` 图标。
pub fn sync_shortcuts_with_icons(
    apps: &[(String, String, String)],
    openwsa_exe: &Path,
    directory: &Path,
) -> io::Result<ShortcutReport> {
    fs::create_dir_all(directory)?;
    let working_dir = openwsa_exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let icons_dir = directory.join(ICONS_DIR_NAME);
    let previous = read_manifest(directory);
    let mut wanted = BTreeSet::new();
    let mut wanted_icons = BTreeSet::new();
    let mut written = 0;
    let mut icons_written = 0;
    for (label, package, icon_b64) in apps {
        let file_name = format!("{}.lnk", sanitize_file_name(label));
        let path = directory.join(&file_name);
        // 两个应用标签相同会落到同一文件名，后写的覆盖先写的；只计一次。
        if !wanted.insert(file_name) {
            continue;
        }
        let mut spec = ShortcutSpec::new(openwsa_exe, &format!("launch {package}"), &working_dir);
        if !icon_b64.is_empty()
            && let Some(png) = decode_base64(icon_b64)
            && let Some(ico) = png_to_ico(&png)
        {
            fs::create_dir_all(&icons_dir)?;
            let ico_name = format!("{}.ico", sanitize_file_name(package));
            let ico_path = icons_dir.join(&ico_name);
            if fs::write(&ico_path, ico).is_ok() {
                wanted_icons.insert(ico_name);
                spec = spec.with_icon(ico_path);
                icons_written += 1;
            }
        }
        write_shortcut(&path, &spec)?;
        written += 1;
    }

    let mut removed = 0;
    for name in previous.difference(&wanted) {
        // 清单是普通文本文件，只接受纯文件名，防止被改成带路径的内容后删到目录之外。
        if name.contains(['/', '\\']) || !name.to_ascii_lowercase().ends_with(".lnk") {
            continue;
        }
        if fs::remove_file(directory.join(name)).is_ok() {
            removed += 1;
        }
    }
    if icons_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&icons_dir)
    {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().ends_with(".ico") && !wanted_icons.contains(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let manifest: String = wanted.iter().map(|name| format!("{name}\n")).collect();
    fs::write(directory.join(MANIFEST_NAME), manifest)?;

    Ok(ShortcutReport {
        written,
        removed,
        icons_written,
        directory: directory.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> ShortcutSpec {
        ShortcutSpec::new(
            Path::new(r"C:\Program Files\OpenWSA\openwsa.exe"),
            "launch com.android.settings",
            Path::new(r"C:\Program Files\OpenWSA"),
        )
    }

    #[test]
    fn header_matches_shell_link_layout() {
        let bytes = build_shortcut(&spec()).unwrap();
        assert_eq!(&bytes[0..4], &HEADER_SIZE.to_le_bytes());
        assert_eq!(&bytes[4..20], &LINK_CLSID);
        let flags = u32::from_le_bytes(bytes[20..24].try_into().unwrap());
        assert_eq!(
            flags,
            HAS_LINK_INFO
                | HAS_RELATIVE_PATH
                | HAS_WORKING_DIR
                | HAS_ARGUMENTS
                | HAS_ICON_LOCATION
                | IS_UNICODE
        );
        // 末尾是 ExtraData 终止块。
        assert_eq!(&bytes[bytes.len() - 4..], &[0, 0, 0, 0]);
    }

    #[test]
    fn link_info_points_at_the_target() {
        let bytes = build_shortcut(&spec()).unwrap();
        let link_info_start = HEADER_SIZE as usize;
        let link_info_size = u32::from_le_bytes(
            bytes[link_info_start..link_info_start + 4]
                .try_into()
                .unwrap(),
        );
        let local_base_path_offset = u32::from_le_bytes(
            bytes[link_info_start + 16..link_info_start + 20]
                .try_into()
                .unwrap(),
        ) as usize;
        let path_start = link_info_start + local_base_path_offset;
        let path_end = bytes[path_start..]
            .iter()
            .position(|byte| *byte == 0)
            .unwrap()
            + path_start;
        let target = String::from_utf8_lossy(&bytes[path_start..path_end]);
        assert_eq!(target, r"C:\Program Files\OpenWSA\openwsa.exe");
        assert!(link_info_size as usize >= local_base_path_offset);
    }

    #[test]
    fn sanitize_replaces_windows_specials() {
        assert_eq!(sanitize_file_name("a/b:c*d"), "a_b_c_d");
        assert_eq!(sanitize_file_name("  . "), "OpenWSA");
        assert_eq!(sanitize_file_name("设置"), "设置");
    }

    #[test]
    fn sync_writes_and_prunes() {
        let dir = std::env::temp_dir().join(format!(
            "openwsa-shortcuts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let exe = dir.join("openwsa.exe");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&exe, b"stub").unwrap();
        let menu = dir.join("menu");
        fs::create_dir_all(&menu).unwrap();
        // 用户自己的快捷方式，不在清单里，任何时候都不该被清理。
        fs::write(menu.join("mine.lnk"), b"user").unwrap();

        let settings = ("设置".to_string(), "com.android.settings".to_string());
        let clock = ("时钟".to_string(), "com.android.deskclock".to_string());

        let report = sync_shortcuts(&[settings.clone(), clock], &exe, &menu).unwrap();
        assert_eq!((report.written, report.removed), (2, 0));
        assert!(menu.join("设置.lnk").is_file());
        assert!(menu.join("时钟.lnk").is_file());

        // 时钟被卸载：只清掉我们写过的 时钟.lnk，mine.lnk 原样保留。
        let report = sync_shortcuts(&[settings], &exe, &menu).unwrap();
        assert_eq!((report.written, report.removed), (1, 1));
        assert!(menu.join("设置.lnk").is_file());
        assert!(!menu.join("时钟.lnk").exists());
        assert_eq!(fs::read(menu.join("mine.lnk")).unwrap(), b"user");

        // 清单被改成带路径的内容也不能删到目录外。
        let outside = dir.join("outside.lnk");
        fs::write(&outside, b"keep").unwrap();
        fs::write(
            menu.join(MANIFEST_NAME),
            "..\\outside.lnk\n../outside.lnk\n",
        )
        .unwrap();
        let report = sync_shortcuts(&[], &exe, &menu).unwrap();
        assert_eq!(report.removed, 0);
        assert!(outside.is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_icon_is_wrapped_into_ico_and_pruned() {
        // 最小合法 PNG（仅含签名 + IHDR 96x96）。
        let mut fake_png = PNG_SIGNATURE.to_vec();
        fake_png.extend_from_slice(&13u32.to_be_bytes());
        fake_png.extend_from_slice(b"IHDR");
        fake_png.extend_from_slice(&96u32.to_be_bytes());
        fake_png.extend_from_slice(&96u32.to_be_bytes());
        fake_png.extend_from_slice(&[8, 6, 0, 0, 0]);

        let ico = png_to_ico(&fake_png).unwrap();
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico[6], 96);
        assert_eq!(ico[7], 96);
        assert_eq!(&ico[22..], fake_png.as_slice());
        assert!(png_to_ico(b"not-a-png").is_none());

        // "iVBORw0KGgoAAAAN" -> prefix of PNG; test full base64 roundtrip on known bytes
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");

        let dir = std::env::temp_dir().join(format!(
            "openwsa-ico-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let exe = dir.join("openwsa.exe");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&exe, b"stub").unwrap();
        let menu = dir.join("menu");

        // 构造一个带 96x96 IHDR 的 base64 串（29 字节 -> 可手写或简单编码）
        let b64 = "iVBORw0KGgoAAAANSUhEUgAAAGAAAABgCAYAAADimHc4";
        let report = sync_shortcuts_with_icons(
            &[("设置".into(), "com.android.settings".into(), b64.into())],
            &exe,
            &menu,
        )
        .unwrap();
        assert_eq!(report.written, 1);
        assert_eq!(report.icons_written, 1);
        assert!(
            menu.join(".icons")
                .join("com.android.settings.ico")
                .is_file()
        );

        // 卸载后旧图标一并清理。
        let report = sync_shortcuts_with_icons(&[], &exe, &menu).unwrap();
        assert_eq!(report.removed, 1);
        assert!(
            !menu
                .join(".icons")
                .join("com.android.settings.ico")
                .exists()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

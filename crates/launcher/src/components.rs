//! OpenWSA 运行时组件获取、GitHub Releases 发现与离线包自动安装。
//!
//! 职责：
//! 1. 通过 Windows 11 内置的 `curl.exe` 查询 GitHub Releases（支持自定义仓库与加速镜像前缀，
//!    并自动兼容 pre-release），识别完整整合包、VMM 运行时（`crosvm.exe` + `gfxstream_backend.dll`）
//!    与 Android 系统镜像（`media/`）。
//! 2. 支持在应用内实时展示下载进度、取消下载，或直接粘贴任意直链 URL 下载安装。
//! 3. 通过 Windows 11 内置的 `tar.exe`（回退 PowerShell `Expand-Archive`）解压 `.zip` / `.tar.gz` 等压缩包，
//!    自动识别其中的 `crosvm.exe`、`gfxstream_backend.dll` 与 `media/` 镜像目录并安装到
//!    `%LOCALAPPDATA%\OpenWSA\`，实现"下载/导入即就绪"。

use std::collections::BTreeMap;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::vm;

/// 创建隐藏控制台子进程，避免在图形界面中闪出黑色终端窗口。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 默认开源发布仓库（可在应用内「组件与下载」页面修改，或通过环境变量 `OPENWSA_RELEASE_REPO` 覆盖）。
/// 指向本项目的 GitHub Releases；发行包命名见 `tools/installer/pack-release.ps1`。
pub const DEFAULT_RELEASE_REPO: &str = "Xtopia5616/openWSA";

/// 组件发行包分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AssetKind {
    AllInOne,
    VmmRuntime,
    SystemImage,
    Launcher,
    Other,
}

impl AssetKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::AllInOne => "完整整合包（开箱即用）",
            Self::VmmRuntime => "VMM 运行时（crosvm + gfxstream）",
            Self::SystemImage => "Android 系统镜像",
            Self::Launcher => "启动器程序",
            Self::Other => "其他附件",
        }
    }

    pub fn is_recommended_installable(self) -> bool {
        matches!(self, Self::AllInOne | Self::VmmRuntime | Self::SystemImage)
    }
}

/// 单个 GitHub Release 资产条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    pub kind: AssetKind,
}

/// GitHub Release 摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub repo: String,
    pub tag_name: String,
    pub name: String,
    pub html_url: String,
    pub published_at: String,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

/// 下载与安装阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallStage {
    Downloading,
    Extracting,
    Installing,
}

impl InstallStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Downloading => "正在下载",
            Self::Extracting => "正在解压",
            Self::Installing => "正在部署组件",
        }
    }
}

/// 实时进度回调载荷。
#[derive(Clone, Debug)]
pub struct InstallProgress {
    pub stage: InstallStage,
    pub label: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub detail: String,
}

/// 组件安装结果汇总。
#[derive(Clone, Debug, Default)]
pub struct InstallSummary {
    pub crosvm_installed: Option<PathBuf>,
    pub gfxstream_installed: Option<PathBuf>,
    pub media_installed: Option<PathBuf>,
    pub files_copied: usize,
    pub notes: Vec<String>,
}

impl InstallSummary {
    pub fn has_any_component(&self) -> bool {
        self.crosvm_installed.is_some()
            || self.gfxstream_installed.is_some()
            || self.media_installed.is_some()
    }

    pub fn short_summary(&self) -> String {
        let mut parts = Vec::new();
        if self.crosvm_installed.is_some() {
            parts.push("crosvm.exe");
        }
        if self.gfxstream_installed.is_some() {
            parts.push("gfxstream_backend.dll");
        }
        if self.media_installed.is_some() {
            parts.push("Android 系统镜像");
        }
        if parts.is_empty() {
            "未发现可安装的组件".to_string()
        } else {
            format!("已安装：{}", parts.join(" + "))
        }
    }
}

/// 规范化 GitHub 仓库标识：支持 `owner/repo` 或 `https://github.com/owner/repo(.git)`。
pub fn normalize_repo_slug(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    for prefix in [
        "https://github.com/",
        "http://github.com/",
        "github.com/",
        "https://www.github.com/",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
            break;
        }
    }
    let s = s.trim_matches('/').trim_end_matches(".git");
    let mut parts = s.split('/').filter(|p| !p.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        Some(format!("{owner}/{repo}"))
    } else {
        None
    }
}

/// 解析当前生效的发布仓库 `owner/repo`。
pub fn effective_repo(configured: &str) -> String {
    if let Some(slug) = normalize_repo_slug(configured) {
        return slug;
    }
    if let Ok(env_val) = std::env::var("OPENWSA_RELEASE_REPO")
        && let Some(slug) = normalize_repo_slug(&env_val)
    {
        return slug;
    }
    DEFAULT_RELEASE_REPO.to_string()
}

pub fn repo_home_url(repo: &str) -> String {
    let slug = effective_repo(repo);
    format!("https://github.com/{slug}")
}

pub fn releases_page_url(repo: &str) -> String {
    let slug = effective_repo(repo);
    format!("https://github.com/{slug}/releases")
}

/// 为 GitHub 下载链接叠加可选的镜像前缀（例如 `https://gh-proxy.com/`）。
pub fn apply_mirror(url: &str, mirror_prefix: &str) -> String {
    let prefix = mirror_prefix.trim();
    if prefix.is_empty() {
        return url.to_string();
    }
    if !(url.starts_with("https://github.com/")
        || url.starts_with("https://objects.githubusercontent.com/"))
    {
        return url.to_string();
    }
    if prefix.ends_with('/') {
        format!("{prefix}{url}")
    } else {
        format!("{prefix}/{url}")
    }
}

/// 默认组件安装根目录（`%LOCALAPPDATA%\OpenWSA`）。
pub fn install_root_dir() -> PathBuf {
    vm::installed_data_dir()
        .or_else(vm::exe_dir)
        .unwrap_or_else(|| std::env::temp_dir().join("OpenWSA"))
}

/// 使用系统默认浏览器打开 HTTP/HTTPS 链接。
pub fn open_url_in_browser(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(format!("仅支持打开 http:// 或 https:// 链接：{trimmed}"));
    }
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
    let res = unsafe {
        ShellExecuteW(
            null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if (res as isize) > 32 {
        Ok(())
    } else {
        Err(format!("无法打开浏览器（错误码 {}）", res as isize))
    }
}

/// 根据附件文件名自动分类。
pub fn classify_asset(name: &str) -> AssetKind {
    let lower = name.to_ascii_lowercase();
    for ignored in [".sha256", ".sha512", ".sig", ".asc", ".txt", ".md", ".json"] {
        if lower.ends_with(ignored) {
            return AssetKind::Other;
        }
    }
    if lower.contains("bundle")
        || lower.contains("all-in-one")
        || lower.contains("allinone")
        || lower.contains("full")
    {
        return AssetKind::AllInOne;
    }
    if lower.contains("crosvm")
        || lower.contains("vmm")
        || lower.contains("runtime")
        || lower.contains("gfxstream")
    {
        return AssetKind::VmmRuntime;
    }
    if lower.contains("media")
        || lower.contains("image")
        || lower.contains("android")
        || lower.contains("aosp")
        || lower.contains("system")
        || lower.contains("whp-")
    {
        return AssetKind::SystemImage;
    }
    if lower.contains("launcher") || lower.contains("openwsa-gui") {
        return AssetKind::Launcher;
    }
    AssetKind::Other
}

/// 查询 GitHub 仓库的最新 Release（自动回退到最新 Pre-release）。
pub fn fetch_latest_release(repo_input: &str) -> Result<ReleaseInfo, String> {
    let slug = effective_repo(repo_input);
    let latest_url = format!("https://api.github.com/repos/{slug}/releases/latest");
    let (status, body) = curl_get_text(&latest_url)?;
    if status == 200 {
        return parse_release_object(&slug, &body);
    }
    if status == 404 {
        // 许多开源项目首个版本会标记为 Pre-release，`/releases/latest` 会返回 404，这里回退查列表第一条。
        let list_url = format!("https://api.github.com/repos/{slug}/releases?per_page=1");
        let (list_status, list_body) = curl_get_text(&list_url)?;
        if list_status == 200 {
            let val = parse_json(&list_body).map_err(|e| format!("解析 Release 列表失败：{e}"))?;
            let arr = val
                .as_array()
                .ok_or_else(|| "GitHub API 返回的 Release 列表格式异常".to_string())?;
            if let Some(first) = arr.first() {
                return release_from_json_value(&slug, first);
            }
            return Err(format!(
                "仓库 {slug} 尚未发布任何 Release。可先在下方导入本地压缩包或粘贴自定义直链，也可以前往项目仓库查看构建指南。"
            ));
        }
        return Err(format!(
            "未找到仓库 {slug} 或尚未发布 Release（HTTP {list_status}）。请确认仓库地址已填写正确，或改用下方「导入离线包 / 直链下载」。"
        ));
    }
    if status == 403 {
        return Err(
            "GitHub API 请求达到匿名速率限制（HTTP 403），可点击「浏览器打开 Releases」手动下载后在此导入离线包。"
                .to_string(),
        );
    }
    Err(format!(
        "查询 GitHub Releases 失败（HTTP {status}）。请检查网络连接或改用本地离线包导入。"
    ))
}

fn curl_get_text(url: &str) -> Result<(u16, String), String> {
    let output = Command::new("curl.exe")
        .args([
            "-sSL",
            "--connect-timeout",
            "15",
            "--max-time",
            "30",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: OpenWSA-Launcher",
            "-w",
            "\n%{http_code}",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("无法调用系统 curl.exe：{e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("网络请求失败（curl 退出码 {:?}）", output.status.code())
        } else {
            format!("网络请求失败：{stderr}")
        });
    }

    let full = String::from_utf8_lossy(&output.stdout);
    let (body, code_str) = full.rsplit_once('\n').unwrap_or(("", full.trim()));
    let status = code_str.trim().parse::<u16>().unwrap_or(0);
    Ok((status, body.to_string()))
}

fn parse_release_object(repo: &str, body: &str) -> Result<ReleaseInfo, String> {
    let val = parse_json(body).map_err(|e| format!("解析 Release JSON 失败：{e}"))?;
    release_from_json_value(repo, &val)
}

fn release_from_json_value(repo: &str, val: &JsonValue) -> Result<ReleaseInfo, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "GitHub Release JSON 根节点不是对象".to_string())?;
    let tag_name = obj
        .get("tag_name")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let name = obj
        .get("name")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&tag_name)
        .to_string();
    let html_url = obj
        .get("html_url")
        .and_then(JsonValue::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| releases_page_url(repo));
    let published_at = obj
        .get("published_at")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let prerelease = obj
        .get("prerelease")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);

    let mut assets = Vec::new();
    if let Some(arr) = obj.get("assets").and_then(JsonValue::as_array) {
        for item in arr {
            let Some(aobj) = item.as_object() else {
                continue;
            };
            let Some(aname) = aobj.get("name").and_then(JsonValue::as_str) else {
                continue;
            };
            let Some(url) = aobj.get("browser_download_url").and_then(JsonValue::as_str) else {
                continue;
            };
            let size = aobj.get("size").and_then(JsonValue::as_u64).unwrap_or(0);
            assets.push(ReleaseAsset {
                name: aname.to_string(),
                download_url: url.to_string(),
                size,
                kind: classify_asset(aname),
            });
        }
    }
    assets.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));

    Ok(ReleaseInfo {
        repo: repo.to_string(),
        tag_name,
        name,
        html_url,
        published_at,
        prerelease,
        assets,
    })
}

fn unique_staging_dir(root: &Path) -> Result<PathBuf, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dir = root
        .join(".staging")
        .join(format!("pkg-{ts}-{}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建临时目录 {}：{e}", dir.display()))?;
    Ok(dir)
}

fn infer_filename_from_url(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let last = without_query
        .rsplit('/')
        .next()
        .unwrap_or("openwsa-package.zip");
    let sanitized: String = last
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        "openwsa-package.zip".to_string()
    } else {
        sanitized
    }
}

/// 从 URL 下载组件包（或单个 `crosvm.exe`）并自动解压部署到 `%LOCALAPPDATA%\OpenWSA\`。
pub fn download_and_install<F>(
    url: &str,
    expected_size: Option<u64>,
    label: &str,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<InstallSummary, String>
where
    F: FnMut(InstallProgress),
{
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("下载地址必须以 http:// 或 https:// 开头".to_string());
    }
    let install_root = install_root_dir();
    fs::create_dir_all(&install_root)
        .map_err(|e| format!("无法创建安装目录 {}：{e}", install_root.display()))?;
    let staging = unique_staging_dir(&install_root)?;
    let result = download_and_install_inner(
        trimmed,
        expected_size,
        label,
        &install_root,
        &staging,
        cancel,
        &mut on_progress,
    );
    let _ = fs::remove_dir_all(&staging);
    result
}

fn download_and_install_inner(
    url: &str,
    expected_size: Option<u64>,
    label: &str,
    install_root: &Path,
    staging: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<InstallSummary, String> {
    let file_name = infer_filename_from_url(url);
    let part_path = staging.join(format!("{file_name}.part"));
    let final_path = staging.join(&file_name);

    on_progress(InstallProgress {
        stage: InstallStage::Downloading,
        label: label.to_string(),
        downloaded_bytes: 0,
        total_bytes: expected_size,
        detail: format!("正在连接并下载 {file_name}..."),
    });

    let mut child = Command::new("curl.exe")
        .args([
            "-fSL",
            "--retry",
            "3",
            "--retry-delay",
            "2",
            "--connect-timeout",
            "20",
            "-A",
            "OpenWSA-Launcher",
            "-o",
        ])
        .arg(&part_path)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("无法启动 curl.exe：{e}"))?;

    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("已取消下载".to_string());
        }
        let downloaded = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        on_progress(InstallProgress {
            stage: InstallStage::Downloading,
            label: label.to_string(),
            downloaded_bytes: downloaded,
            total_bytes: expected_size,
            detail: format_download_detail(&file_name, downloaded, expected_size),
        });
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    let mut err_text = String::new();
                    if let Some(mut stderr) = child.stderr.take() {
                        use std::io::Read;
                        let _ = stderr.read_to_string(&mut err_text);
                    }
                    let msg = err_text.trim();
                    return Err(if msg.is_empty() {
                        format!("下载失败（curl 退出码 {:?}）", status.code())
                    } else {
                        format!("下载失败：{msg}")
                    });
                }
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(200)),
            Err(e) => return Err(format!("等待下载进程失败：{e}")),
        }
    }

    fs::rename(&part_path, &final_path).map_err(|e| format!("保存下载文件失败：{e}"))?;

    install_from_local_path_with_root(&final_path, install_root, label, cancel, on_progress)
}

fn format_download_detail(name: &str, downloaded: u64, total: Option<u64>) -> String {
    match total.filter(|&t| t > 0) {
        Some(t) => {
            let pct = ((downloaded as f64 / t as f64) * 100.0).min(100.0);
            format!(
                "{name}  {} / {} ({pct:.1}%)",
                format_size(downloaded),
                format_size(t)
            )
        }
        None => format!("{name}  已下载 {}", format_size(downloaded)),
    }
}

/// 从本地压缩包、单文件（`crosvm.exe` / `gfxstream_backend.dll`）或目录自动识别并安装组件到
/// `%LOCALAPPDATA%\OpenWSA\`。
pub fn install_from_local_path<F>(
    source: &Path,
    label: &str,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<InstallSummary, String>
where
    F: FnMut(InstallProgress),
{
    let install_root = install_root_dir();
    fs::create_dir_all(&install_root)
        .map_err(|e| format!("无法创建安装目录 {}：{e}", install_root.display()))?;
    install_from_local_path_with_root(source, &install_root, label, cancel, &mut on_progress)
}

pub fn install_from_local_path_with_root(
    source: &Path,
    install_root: &Path,
    label: &str,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(InstallProgress),
) -> Result<InstallSummary, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("已取消操作".to_string());
    }
    if !source.exists() {
        return Err(format!("文件或目录不存在：{}", source.display()));
    }
    fs::create_dir_all(install_root)
        .map_err(|e| format!("无法创建安装目录 {}：{e}", install_root.display()))?;

    if source.is_dir() {
        on_progress(InstallProgress {
            stage: InstallStage::Installing,
            label: label.to_string(),
            downloaded_bytes: 0,
            total_bytes: None,
            detail: format!("正在扫描并部署目录 {}...", source.display()),
        });
        return install_from_directory(source, install_root);
    }

    let file_name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // 1. 直接选择单个 crosvm.exe 或 gfxstream_backend.dll
    if file_name == "crosvm.exe" {
        on_progress(InstallProgress {
            stage: InstallStage::Installing,
            label: label.to_string(),
            downloaded_bytes: 0,
            total_bytes: None,
            detail: "正在部署 crosvm.exe...".to_string(),
        });
        let mut summary = InstallSummary::default();
        let dst = install_root.join("crosvm.exe");
        copy_file_checked(source, &dst)?;
        summary.crosvm_installed = Some(dst.clone());
        summary.files_copied += 1;
        summary
            .notes
            .push(format!("已部署 crosvm.exe → {}", dst.display()));
        if let Some(parent) = source.parent() {
            let sibling_gfx = parent.join("gfxstream_backend.dll");
            if sibling_gfx.is_file() {
                let gfx_dst = install_root.join("gfxstream_backend.dll");
                copy_file_checked(&sibling_gfx, &gfx_dst)?;
                summary.gfxstream_installed = Some(gfx_dst.clone());
                summary.files_copied += 1;
                summary.notes.push(format!(
                    "已同步复制同目录 gfxstream_backend.dll → {}",
                    gfx_dst.display()
                ));
            }
        }
        return Ok(summary);
    }
    if file_name == "gfxstream_backend.dll" {
        let mut summary = InstallSummary::default();
        let dst = install_root.join("gfxstream_backend.dll");
        copy_file_checked(source, &dst)?;
        summary.gfxstream_installed = Some(dst.clone());
        summary.files_copied += 1;
        summary
            .notes
            .push(format!("已部署 gfxstream_backend.dll → {}", dst.display()));
        return Ok(summary);
    }

    // 2. 压缩包（.zip / .tar.gz / .tgz / .tar.xz / .tar / .7z）
    if !is_supported_archive(source) {
        return Err(format!(
            "不支持的文件类型：{}（支持 .zip / .tar.gz / .tgz / .tar / crosvm.exe / gfxstream_backend.dll）",
            source.display()
        ));
    }

    let staging = unique_staging_dir(install_root)?;
    let extract_dir = staging.join("extracted");
    fs::create_dir_all(&extract_dir).map_err(|e| format!("无法创建解压临时目录：{e}"))?;

    on_progress(InstallProgress {
        stage: InstallStage::Extracting,
        label: label.to_string(),
        downloaded_bytes: 0,
        total_bytes: None,
        detail: format!(
            "正在解压 {}...",
            source
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("压缩包")
        ),
    });

    let res = extract_archive(source, &extract_dir).and_then(|()| {
        if cancel.load(Ordering::Acquire) {
            return Err("已取消安装".to_string());
        }
        on_progress(InstallProgress {
            stage: InstallStage::Installing,
            label: label.to_string(),
            downloaded_bytes: 0,
            total_bytes: None,
            detail: "正在识别并安装解压后的组件...".to_string(),
        });
        install_from_directory(&extract_dir, install_root)
    });

    let _ = fs::remove_dir_all(&staging);
    res
}

pub fn is_supported_archive(path: &Path) -> bool {
    let lower = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    lower.ends_with(".zip")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".tar")
        || lower.ends_with(".7z")
}

fn extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    // 优先使用 Windows 11 内置的 bsdtar（tar.exe），解压大体积 .zip / .tar.gz 比 Expand-Archive 快得多。
    let tar_out = Command::new("tar.exe")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    if let Ok(out) = tar_out {
        if out.status.success() {
            return Ok(());
        }
        let is_zip = archive
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if !is_zip {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("tar.exe 解压失败：{err}"));
        }
    }

    // .zip 回退到 PowerShell Expand-Archive
    let ps_cmd = format!(
        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
        escape_ps_single_quoted(&archive.to_string_lossy()),
        escape_ps_single_quoted(&dest.to_string_lossy()),
    );
    let ps_out = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &ps_cmd,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("无法执行 PowerShell 解压：{e}"))?;

    if ps_out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&ps_out.stderr).trim().to_string();
        Err(format!("解压失败：{err}"))
    }
}

fn escape_ps_single_quoted(s: &str) -> String {
    s.replace('\'', "''")
}

/// 扫描目录并把发现的 `crosvm.exe`、`gfxstream_backend.dll`（及同目录运行时 DLL）和 `media/` 镜像目录安装到目标目录。
pub fn install_from_directory(
    src_dir: &Path,
    install_root: &Path,
) -> Result<InstallSummary, String> {
    let mut found_crosvm: Option<PathBuf> = None;
    let mut found_gfxstream: Option<PathBuf> = None;
    let mut found_media: Option<PathBuf> = None;

    scan_components_recursive(
        src_dir,
        0,
        5,
        &mut found_crosvm,
        &mut found_gfxstream,
        &mut found_media,
    );

    let mut summary = InstallSummary::default();

    if let Some(crosvm_src) = found_crosvm {
        let crosvm_dst = install_root.join("crosvm.exe");
        copy_file_checked(&crosvm_src, &crosvm_dst)?;
        summary.crosvm_installed = Some(crosvm_dst.clone());
        summary.files_copied += 1;
        summary
            .notes
            .push(format!("已安装 crosvm.exe → {}", crosvm_dst.display()));

        // 复制 crosvm.exe 同目录的 *.dll（例如 gfxstream_backend.dll 等运行时依赖）。
        // crosvm 静态加载 libslirp-0.dll 与 r8Brain.dll，缺任一文件进程会在加载阶段
        // 直接退出（0xC0000135），日志里什么也不留，所以这里不能只认 gfxstream。
        if let Some(parent) = crosvm_src.parent()
            && let Ok(rd) = fs::read_dir(parent)
        {
            for entry in rd.filter_map(Result::ok) {
                let p = entry.path();
                if p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
                    && let Some(name) = p.file_name()
                {
                    let dst = install_root.join(name);
                    copy_file_checked(&p, &dst)?;
                    summary.files_copied += 1;
                    summary.notes.push(format!(
                        "已安装运行时 DLL {} → {}",
                        name.to_string_lossy(),
                        dst.display()
                    ));
                    if name
                        .to_string_lossy()
                        .eq_ignore_ascii_case("gfxstream_backend.dll")
                    {
                        summary.gfxstream_installed = Some(dst.clone());
                    }
                }
            }
            // 装完立刻确认 crosvm 能加载依赖，避免装出一台起不来的实例。
            match Command::new(&crosvm_dst)
                .arg("--help")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .status()
            {
                Ok(status) if status.code() == Some(-1073741515) => {
                    return Err(format!(
                        "crosvm.exe 无法加载依赖 DLL（0xC0000135）：{} 里缺少 gfxstream_backend.dll、libslirp-0.dll 或 r8Brain.dll",
                        install_root.display()
                    ));
                }
                Ok(_) => {}
                Err(e) => {
                    summary
                        .notes
                        .push(format!("未能试运行 crosvm.exe 自检：{e}"));
                }
            }
        }
    }

    if summary.gfxstream_installed.is_none()
        && let Some(gfx_src) = found_gfxstream
    {
        let gfx_dst = install_root.join("gfxstream_backend.dll");
        copy_file_checked(&gfx_src, &gfx_dst)?;
        summary.gfxstream_installed = Some(gfx_dst.clone());
        summary.files_copied += 1;
        summary.notes.push(format!(
            "已安装 gfxstream_backend.dll → {}",
            gfx_dst.display()
        ));
    }

    if let Some(media_src) = found_media {
        let media_dst = install_root.join("media");
        let copied = copy_dir_recursive(&media_src, &media_dst)?;
        summary.media_installed = Some(media_dst.clone());
        summary.files_copied += copied;
        summary.notes.push(format!(
            "已安装 Android 系统镜像（{copied} 个文件）→ {}",
            media_dst.display()
        ));
    }

    if !summary.has_any_component() {
        return Err(
            "未在压缩包或目录中识别到 OpenWSA 组件（需含 crosvm.exe、gfxstream_backend.dll 或包含 kernel/initrd.img/cmdline.txt/os.cdisk 的镜像目录）"
                .to_string(),
        );
    }

    Ok(summary)
}

fn scan_components_recursive(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    crosvm: &mut Option<PathBuf>,
    gfxstream: &mut Option<PathBuf>,
    media: &mut Option<PathBuf>,
) {
    if depth > max_depth {
        return;
    }
    if media.is_none() && vm::is_media_dir(dir) {
        *media = Some(dir.to_path_buf());
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in rd.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if crosvm.is_none() && name.eq_ignore_ascii_case("crosvm.exe") {
                    *crosvm = Some(path);
                } else if gfxstream.is_none() && name.eq_ignore_ascii_case("gfxstream_backend.dll")
                {
                    *gfxstream = Some(path);
                }
            }
        } else if path.is_dir() {
            subdirs.push(path);
        }
    }
    subdirs.sort();
    for sub in subdirs {
        if crosvm.is_some() && gfxstream.is_some() && media.is_some() {
            break;
        }
        scan_components_recursive(&sub, depth + 1, max_depth, crosvm, gfxstream, media);
    }
}

fn copy_file_checked(src: &Path, dst: &Path) -> Result<(), String> {
    if paths_same(src, dst) {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建目录 {}：{e}", parent.display()))?;
    }
    fs::copy(src, dst).map_err(|e| {
        format!(
            "复制 {} 到 {} 失败：{e}（若目标正在运行请先停止 OpenWSA 实例）",
            src.display(),
            dst.display()
        )
    })?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<usize, String> {
    if paths_same(src, dst) {
        return Ok(0);
    }
    fs::create_dir_all(dst).map_err(|e| format!("无法创建目录 {}：{e}", dst.display()))?;
    let mut count = 0;
    let rd = fs::read_dir(src).map_err(|e| format!("无法读取目录 {}：{e}", src.display()))?;
    for entry in rd.filter_map(Result::ok) {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            count += copy_dir_recursive(&from, &to)?;
        } else if from.is_file() {
            copy_file_checked(&from, &to)?;
            count += 1;
        }
    }
    Ok(count)
}

fn paths_same(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// 格式化人类可读的文件大小。
pub fn format_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

// ----------------------------------------------------------------------------
// 零依赖轻量 JSON 解析器（仅用于解析 GitHub Releases API 响应）
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(arr) => Some(arr),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) if *n >= 0.0 => Some(*n as u64),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\n' | b'\r' | b'\t') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b't') => self.consume_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.consume_literal(b"false", JsonValue::Bool(false)),
            Some(b'n') => self.consume_literal(b"null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(format!("意外字符 '{}'（位置 {}）", other as char, self.pos)),
            None => Err("JSON 意外结束".to_string()),
        }
    }

    fn consume_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("无效字面量（位置 {}）", self.pos))
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("对象键必须为字符串（位置 {}）", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("缺少冒号 ':'（位置 {}）", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => return Err(format!("对象缺少 ',' 或 '}}'（位置 {}）", self.pos)),
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut arr = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(arr));
        }
        loop {
            let val = self.parse_value()?;
            arr.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(arr));
                }
                _ => return Err(format!("数组缺少 ',' 或 ']'（位置 {}）", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .bytes
                    .get(self.pos)
                    .ok_or_else(|| "转义序列未结束".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u") {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                    }
                                }
                            }
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        }
                    }
                    _ => return Err(format!("不支持的转义符 '\\{}'", esc as char)),
                }
            } else {
                let rest = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "字符串包含无效 UTF-8".to_string())?;
                let ch = rest.chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("字符串未闭合".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "Unicode 转义不足 4 位".to_string())?;
        let s = std::str::from_utf8(slice).map_err(|_| "无效 Unicode 转义".to_string())?;
        let val = u16::from_str_radix(s, 16).map_err(|_| format!("无效十六进制：{s}"))?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "无效数字".to_string())?;
        let num = s.parse::<f64>().map_err(|_| format!("无效数字：{s}"))?;
        Ok(JsonValue::Number(num))
    }
}

fn parse_json(input: &str) -> Result<JsonValue, String> {
    let mut parser = JsonParser::new(input);
    let val = parser.parse_value()?;
    parser.skip_ws();
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("openwsa-comp-{tag}-{ts}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn normalize_repo_accepts_slug_and_urls() {
        assert_eq!(
            normalize_repo_slug("OpenWSA/OpenWSA").as_deref(),
            Some("OpenWSA/OpenWSA")
        );
        assert_eq!(
            normalize_repo_slug("https://github.com/my-org/openwsa.git/").as_deref(),
            Some("my-org/openwsa")
        );
        assert_eq!(normalize_repo_slug("   "), None);
    }

    #[test]
    fn apply_mirror_prefixes_github_urls_only() {
        assert_eq!(
            apply_mirror(
                "https://github.com/OpenWSA/OpenWSA/releases/download/v0.1.0/a.zip",
                "https://gh-proxy.com"
            ),
            "https://gh-proxy.com/https://github.com/OpenWSA/OpenWSA/releases/download/v0.1.0/a.zip"
        );
        assert_eq!(
            apply_mirror("https://example.com/a.zip", "https://gh-proxy.com/"),
            "https://example.com/a.zip"
        );
    }

    #[test]
    fn classify_assets_distinguishes_bundle_vmm_media() {
        assert_eq!(
            classify_asset("OpenWSA-v0.1.0-win64-bundle.zip"),
            AssetKind::AllInOne
        );
        assert_eq!(
            classify_asset("openwsa-crosvm-gfxstream-win64.zip"),
            AssetKind::VmmRuntime
        );
        assert_eq!(
            classify_asset("openwsa-android17-media.tar.gz"),
            AssetKind::SystemImage
        );
        assert_eq!(
            classify_asset("OpenWSA-v0.1.0-win64-bundle.zip.sha256"),
            AssetKind::Other
        );
    }

    #[test]
    fn parse_github_release_json_extracts_sorted_assets() {
        let sample = r#"{
            "tag_name": "v0.1.0",
            "name": "OpenWSA v0.1.0 首发预览",
            "html_url": "https://github.com/OpenWSA/OpenWSA/releases/tag/v0.1.0",
            "published_at": "2026-12-06T10:00:00Z",
            "prerelease": true,
            "assets": [
                {
                    "name": "OpenWSA-media-aosp17.zip",
                    "browser_download_url": "https://github.com/OpenWSA/OpenWSA/releases/download/v0.1.0/OpenWSA-media-aosp17.zip",
                    "size": 1073741824
                },
                {
                    "name": "OpenWSA-win64-bundle.zip",
                    "browser_download_url": "https://github.com/OpenWSA/OpenWSA/releases/download/v0.1.0/OpenWSA-win64-bundle.zip",
                    "size": 1200000000
                },
                {
                    "name": "OpenWSA-vmm-crosvm.zip",
                    "browser_download_url": "https://github.com/OpenWSA/OpenWSA/releases/download/v0.1.0/OpenWSA-vmm-crosvm.zip",
                    "size": 45000000
                }
            ]
        }"#;

        let info = parse_release_object("OpenWSA/OpenWSA", sample).unwrap();
        assert_eq!(info.tag_name, "v0.1.0");
        assert!(info.prerelease);
        assert_eq!(info.assets.len(), 3);
        assert_eq!(info.assets[0].kind, AssetKind::AllInOne);
        assert_eq!(info.assets[1].kind, AssetKind::VmmRuntime);
        assert_eq!(info.assets[2].kind, AssetKind::SystemImage);
    }

    #[test]
    fn install_from_directory_detects_nested_crosvm_gfxstream_and_media() {
        let src = temp_dir("src");
        let dst = temp_dir("dst");

        let nested = src.join("OpenWSA-bundle");
        let media = nested.join("media");
        fs::create_dir_all(&media).unwrap();
        fs::write(nested.join("crosvm.exe"), b"fake-crosvm").unwrap();
        fs::write(nested.join("gfxstream_backend.dll"), b"fake-gfx").unwrap();
        for f in ["kernel", "initrd.img", "cmdline.txt", "os.cdisk"] {
            fs::write(media.join(f), b"data").unwrap();
        }

        let summary = install_from_directory(&src, &dst).unwrap();
        assert_eq!(
            summary.crosvm_installed.as_deref(),
            Some(dst.join("crosvm.exe").as_path())
        );
        assert_eq!(
            summary.gfxstream_installed.as_deref(),
            Some(dst.join("gfxstream_backend.dll").as_path())
        );
        assert_eq!(
            summary.media_installed.as_deref(),
            Some(dst.join("media").as_path())
        );
        assert!(dst.join("crosvm.exe").is_file());
        assert!(dst.join("gfxstream_backend.dll").is_file());
        assert!(vm::is_media_dir(&dst.join("media")));

        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }
}

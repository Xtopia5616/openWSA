//! 客机 bootconfig 的 2D 图形属性改写。
//!
//! Cuttlefish 的持久化 bootconfig 由 `assemble_cvd --gpu_mode=gfxstream_guest_angle`
//! 生成，把客机 Vulkan 固定成 gfxstream（`ranchu`）。crosvm 的 `backend=2d`（Rutabaga2D）
//! 不提供 gfxstream 上下文，ANGLE 初始化 Vulkan 失败，SurfaceFlinger 的 SkiaGL 拿不到
//! EGLConfig 后 SIGABRT。镜像的 `com.google.cf.vulkan` APEX 里同时带着 SwiftShader
//! （`vulkan.pastel.so`），因此 2D 时把该属性换成 `pastel`，ANGLE 就能在软件 Vulkan 上
//! 初始化，不需要重编镜像。
//!
//! bootconfig 以 `#BOOTCONFIG\n` 结尾，紧邻前面是 `<body 长度 u32><body 校验和 u32>`
//! （`image/prepare-whp.py` 的写法人眼可读），这里按同一格式重写。

const MAGIC: &[u8] = b"#BOOTCONFIG\n";
const TRAILER_LEN: usize = 8;
pub const VULKAN_KEY: &str = "androidboot.hardware.vulkan";
const TWO_D_VULKAN: &str = "pastel";
/// bootconfig 中声明 NativeBridge 模式的键名（对应客机 `ro.boot.openwsa.native_bridge`）。
pub const NATIVE_BRIDGE_KEY: &str = "androidboot.openwsa.native_bridge";

/// 2D 模式需要的客机 Vulkan 实现。
pub const TWO_D_VULKAN_DRIVER: &str = TWO_D_VULKAN;

/// 把 initrd 末尾 bootconfig 的 `androidboot.hardware.vulkan` 改成 SwiftShader。
#[cfg(test)]
pub fn rewrite_for_2d(initrd: &[u8]) -> Result<Vec<u8>, String> {
    rewrite_keys(initrd, &[(VULKAN_KEY, TWO_D_VULKAN)])
}

/// 批量覆盖或追加 initrd 末尾 bootconfig 的键值（`#BOOTCONFIG\n` trailer 按同格式重写）。
pub fn rewrite_keys(initrd: &[u8], updates: &[(&str, &str)]) -> Result<Vec<u8>, String> {
    let end = initrd
        .len()
        .checked_sub(MAGIC.len())
        .filter(|_| initrd.ends_with(MAGIC))
        .ok_or_else(|| "initrd 末尾没有 #BOOTCONFIG 标记".to_string())?;
    if end < TRAILER_LEN {
        return Err("initrd 的 bootconfig 尾部不足 8 字节".to_string());
    }
    let body_len = u32::from_le_bytes(
        initrd[end - TRAILER_LEN..end - 4]
            .try_into()
            .expect("4-byte slice"),
    ) as usize;
    let body_start = end
        .checked_sub(TRAILER_LEN + body_len)
        .ok_or_else(|| "initrd 的 bootconfig 长度越界".to_string())?;
    let body = std::str::from_utf8(&initrd[body_start..end - TRAILER_LEN])
        .map_err(|e| format!("bootconfig 不是 UTF-8：{e}"))?;

    let mut lines: Vec<String> = body
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    for &(target_key, target_val) in updates {
        let mut replaced = false;
        for line in &mut lines {
            let key = line.split(" = ").next().unwrap_or("").trim();
            if key == target_key {
                *line = format!("{target_key} = {target_val}");
                replaced = true;
            }
        }
        if !replaced {
            lines.push(format!("{target_key} = {target_val}"));
        }
    }

    let mut new_body = String::new();
    for line in &lines {
        new_body.push_str(line);
        new_body.push('\n');
    }
    let new_body = new_body.into_bytes();
    let checksum = new_body
        .iter()
        .fold(0u32, |acc, byte| acc.wrapping_add(u32::from(*byte)));

    let mut out = Vec::with_capacity(body_start + new_body.len() + TRAILER_LEN + MAGIC.len());
    out.extend_from_slice(&initrd[..body_start]);
    out.extend_from_slice(&new_body);
    out.extend_from_slice(&(new_body.len() as u32).to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(MAGIC);
    Ok(out)
}

/// 读出 bootconfig 里某个键的值（用于启动前校验 media 是否匹配 GPU 模式）。
#[cfg(test)]
pub fn boot_value(initrd: &[u8], key: &str) -> Option<String> {
    let end = initrd
        .len()
        .checked_sub(MAGIC.len())
        .filter(|_| initrd.ends_with(MAGIC))?;
    let body_len =
        u32::from_le_bytes(initrd.get(end - TRAILER_LEN..end - 4)?.try_into().ok()?) as usize;
    let body_start = end.checked_sub(TRAILER_LEN + body_len)?;
    let body = std::str::from_utf8(initrd.get(body_start..end - TRAILER_LEN)?).ok()?;
    body.split('\n')
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(" = "))
        .map(|value| value.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(initrd_prefix: &[u8], body: &str) -> Vec<u8> {
        let body = body.as_bytes();
        let checksum = body.iter().map(|b| u32::from(*b)).sum::<u32>();
        let mut out = initrd_prefix.to_vec();
        out.extend_from_slice(body);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&checksum.to_le_bytes());
        out.extend_from_slice(MAGIC);
        out
    }

    #[test]
    fn rewrites_vulkan_and_keeps_other_keys() {
        let initrd = build(
            b"ramdisk",
            "androidboot.hardware = cutf_cvm\nandroidboot.hardware.egl = angle\nandroidboot.hardware.vulkan = ranchu\n",
        );
        let patched = rewrite_for_2d(&initrd).unwrap();
        let body = "androidboot.hardware = cutf_cvm\nandroidboot.hardware.egl = angle\nandroidboot.hardware.vulkan = pastel\n";
        assert_eq!(boot_value(&patched, VULKAN_KEY).as_deref(), Some("pastel"));
        assert_eq!(
            boot_value(&patched, "androidboot.hardware.egl").as_deref(),
            Some("angle")
        );
        assert_eq!(
            &patched[..patched.len() - body.len() - TRAILER_LEN - MAGIC.len()],
            b"ramdisk"
        );
        assert_eq!(
            patched.len(),
            initrd.len() - "ranchu".len() + "pastel".len()
        );
    }

    #[test]
    fn appends_vulkan_when_missing() {
        let initrd = build(b"", "androidboot.hardware.egl = angle\n");
        let patched = rewrite_for_2d(&initrd).unwrap();
        assert_eq!(boot_value(&patched, VULKAN_KEY).as_deref(), Some("pastel"));
    }

    #[test]
    fn is_idempotent() {
        let initrd = build(b"", "androidboot.hardware.vulkan = pastel\n");
        let once = rewrite_for_2d(&initrd).unwrap();
        let twice = rewrite_for_2d(&once).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn rejects_initrd_without_bootconfig() {
        assert!(rewrite_for_2d(b"no bootconfig here").is_err());
    }

    #[test]
    fn rewrites_multiple_keys_including_native_bridge() {
        let initrd = build(
            b"ramdisk",
            "androidboot.hardware.vulkan = ranchu\nandroidboot.openwsa.native_bridge = berberis\n",
        );
        let patched = rewrite_keys(
            &initrd,
            &[(VULKAN_KEY, TWO_D_VULKAN), (NATIVE_BRIDGE_KEY, "libndk")],
        )
        .unwrap();
        assert_eq!(boot_value(&patched, VULKAN_KEY).as_deref(), Some("pastel"));
        assert_eq!(
            boot_value(&patched, NATIVE_BRIDGE_KEY).as_deref(),
            Some("libndk")
        );
    }
}

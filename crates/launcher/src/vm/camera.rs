//! 宿主摄像头转发（M6）：通过 Windows Media Foundation 枚举视频采集设备，
//! 并支持通过 5001 数据通道向客机推送静态/实时帧。

use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use super::bridge::json_escape;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDeviceInfo {
    pub index: usize,
    pub name: String,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE = {C60AC5FE-252A-478F-A0EF-BC8FA5F7CAD3}
const MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE: Guid = Guid {
    data1: 0xc60a_c5fe,
    data2: 0x252a,
    data3: 0x478f,
    data4: [0xa0, 0xef, 0xbc, 0x8f, 0xa5, 0xf7, 0xca, 0xd3],
};

// MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID = {8AC3587A-4AE7-42D8-99E0-0A6013EEF90F}
const MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID: Guid = Guid {
    data1: 0x8ac3_587a,
    data2: 0x4ae7,
    data3: 0x42d8,
    data4: [0x99, 0xe0, 0x0a, 0x60, 0x13, 0xee, 0xf9, 0x0f],
};

// MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME = {60D0E559-52F8-4FA2-BBCE-ACDB34A8EC01}
const MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME: Guid = Guid {
    data1: 0x60d0_e559,
    data2: 0x52f8,
    data3: 0x4fa2,
    data4: [0xbb, 0xce, 0xac, 0xdb, 0x34, 0xa8, 0xec, 0x01],
};

const MF_VERSION: u32 = 0x0002_0070;

type FnCoInitializeEx = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type FnCoTaskMemFree = unsafe extern "system" fn(*mut c_void);
type FnMfStartup = unsafe extern "system" fn(u32, u32) -> i32;
type FnMfShutdown = unsafe extern "system" fn() -> i32;
type FnMfCreateAttributes = unsafe extern "system" fn(*mut *mut c_void, u32) -> i32;
type FnMfEnumDeviceSources =
    unsafe extern "system" fn(*mut c_void, *mut *mut *mut c_void, *mut u32) -> i32;

/// 使用 Media Foundation 枚举当前 Windows 主机上可用的视频捕获设备（摄像头）。
pub fn enumerate_cameras() -> Result<Vec<CameraDeviceInfo>, String> {
    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    // SAFETY: 动态加载系统 DLL 并按官方 Win32/Media Foundation 函数签名调用，结束时释放所有 COM 接口与 DLL 句柄。
    unsafe {
        let ole32 = LoadLibraryW(to_wide("ole32.dll").as_ptr());
        let mfplat = LoadLibraryW(to_wide("mfplat.dll").as_ptr());
        let mf = LoadLibraryW(to_wide("mf.dll").as_ptr());
        if ole32.is_null() || mfplat.is_null() || mf.is_null() {
            if !mf.is_null() {
                FreeLibrary(mf);
            }
            if !mfplat.is_null() {
                FreeLibrary(mfplat);
            }
            if !ole32.is_null() {
                FreeLibrary(ole32);
            }
            return Err("无法加载 Windows Media Foundation (mfplat.dll/mf.dll)".to_string());
        }

        let res = (|| -> Result<Vec<CameraDeviceInfo>, String> {
            unsafe fn proc_ptr(m: HMODULE, sym: &'static [u8]) -> Result<*const c_void, String> {
                // SAFETY: 调用方确保模块句柄有效且 `sym` 以 NUL 结尾。
                let p = unsafe { GetProcAddress(m, sym.as_ptr()) }
                    .ok_or_else(|| format!("缺少符号 {}", String::from_utf8_lossy(sym)))?;
                Ok(p as *const c_void)
            }
            let co_init: FnCoInitializeEx =
                std::mem::transmute(proc_ptr(ole32, b"CoInitializeEx\0")?);
            let co_free: FnCoTaskMemFree =
                std::mem::transmute(proc_ptr(ole32, b"CoTaskMemFree\0")?);
            let mf_startup: FnMfStartup = std::mem::transmute(proc_ptr(mfplat, b"MFStartup\0")?);
            let mf_shutdown: FnMfShutdown = std::mem::transmute(proc_ptr(mfplat, b"MFShutdown\0")?);
            let mf_attrs: FnMfCreateAttributes =
                std::mem::transmute(proc_ptr(mfplat, b"MFCreateAttributes\0")?);
            let mf_enum: FnMfEnumDeviceSources =
                std::mem::transmute(proc_ptr(mf, b"MFEnumDeviceSources\0")?);

            let _ = co_init(std::ptr::null_mut(), 0); // COINIT_MULTITHREADED
            let hr = mf_startup(MF_VERSION, 0);
            if hr < 0 {
                return Err(format!("MFStartup 失败: 0x{:08X}", hr as u32));
            }

            let mut attrs: *mut c_void = std::ptr::null_mut();
            let mut devices: *mut *mut c_void = std::ptr::null_mut();
            let mut count: u32 = 0;

            let list_res = (|| -> Result<Vec<CameraDeviceInfo>, String> {
                let hr_a = mf_attrs(&mut attrs, 1);
                if hr_a < 0 || attrs.is_null() {
                    return Err(format!("MFCreateAttributes 失败: 0x{:08X}", hr_a as u32));
                }
                // IMFAttributes::SetGUID 是 vtable 第 24 槽
                let vtbl = *(attrs as *const *const usize);
                let set_guid: unsafe extern "system" fn(
                    *mut c_void,
                    *const Guid,
                    *const Guid,
                ) -> i32 = std::mem::transmute(*vtbl.add(24));
                let hr_g = set_guid(
                    attrs,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                );
                if hr_g < 0 {
                    return Err(format!("SetGUID(VIDCAP) 失败: 0x{:08X}", hr_g as u32));
                }

                let hr_e = mf_enum(attrs, &mut devices, &mut count);
                if hr_e < 0 {
                    return Err(format!("MFEnumDeviceSources 失败: 0x{:08X}", hr_e as u32));
                }

                let mut out = Vec::with_capacity(count as usize);
                for idx in 0..count as usize {
                    let dev = *devices.add(idx);
                    if dev.is_null() {
                        continue;
                    }
                    let dev_vtbl = *(dev as *const *const usize);
                    // IMFActivate::GetAllocatedString 是 vtable 第 13 槽（继承自 IMFAttributes）
                    let get_alloc_str: unsafe extern "system" fn(
                        *mut c_void,
                        *const Guid,
                        *mut *mut u16,
                        *mut u32,
                    ) -> i32 = std::mem::transmute(*dev_vtbl.add(13));
                    let mut wide: *mut u16 = std::ptr::null_mut();
                    let mut len: u32 = 0;
                    let hr_s = get_alloc_str(
                        dev,
                        &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                        &mut wide,
                        &mut len,
                    );
                    let name = if hr_s >= 0 && !wide.is_null() {
                        let slice = std::slice::from_raw_parts(wide, len as usize);
                        let s = String::from_utf16_lossy(slice);
                        co_free(wide.cast());
                        s
                    } else {
                        format!("Camera {idx}")
                    };
                    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                        std::mem::transmute(*dev_vtbl.add(2));
                    release(dev);
                    out.push(CameraDeviceInfo { index: idx, name });
                }
                Ok(out)
            })();

            if !devices.is_null() {
                co_free(devices.cast());
            }
            if !attrs.is_null() {
                let vtbl = *(attrs as *const *const usize);
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*vtbl.add(2));
                release(attrs);
            }
            let _ = mf_shutdown();
            list_res
        })();

        FreeLibrary(mf);
        FreeLibrary(mfplat);
        FreeLibrary(ole32);
        res
    }
}

/// 生成供单元测试或无实体摄像头主机使用的标准 SVG/BMP 占位帧，或读取指定图片。
pub fn load_or_generate_frame(image_path: Option<&Path>) -> Result<(String, Vec<u8>), String> {
    if let Some(path) = image_path {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("读取摄像头输入图片 {} 失败: {e}", path.display()))?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("camera_frame.jpg")
            .to_string();
        return Ok((name, bytes));
    }
    Ok((
        "openwsa_camera_probe.bmp".to_string(),
        build_test_bmp(64, 48),
    ))
}

fn build_test_bmp(w: u32, h: u32) -> Vec<u8> {
    let row_bytes = (w * 3).div_ceil(4) * 4;
    let pixel_bytes = row_bytes * h;
    let file_size = 54 + pixel_bytes;
    let mut buf = Vec::with_capacity(file_size as usize);
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&file_size.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(w as i32).to_le_bytes());
    buf.extend_from_slice(&(h as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&24u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&pixel_bytes.to_le_bytes());
    buf.extend_from_slice(&[0; 16]);
    for y in 0..h {
        for x in 0..w {
            buf.push(((x * 255) / w.max(1)) as u8);
            buf.push(((y * 255) / h.max(1)) as u8);
            buf.push(0x40);
        }
        while (buf.len() - 54) % (row_bytes as usize) != 0 {
            buf.push(0);
        }
    }
    buf
}

pub fn devices_to_json(devices: &[CameraDeviceInfo]) -> String {
    let items: Vec<String> = devices
        .iter()
        .map(|d| {
            format!(
                "{{\"index\":{},\"name\":{}}}",
                d.index,
                json_escape(&d.name)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_bmp_probe_frame() {
        let (name, data) = load_or_generate_frame(None).unwrap();
        assert_eq!(name, "openwsa_camera_probe.bmp");
        assert!(data.starts_with(b"BM"));
        assert_eq!(data.len(), 54 + 64 * 3 * 48);
    }

    #[test]
    fn mf_enumeration_runs_without_crashing() {
        // 本机可能有摄像头也可能没有，但 Media Foundation 初始化与枚举必须安全返回而不崩溃。
        let res = enumerate_cameras();
        assert!(res.is_ok(), "enumerate_cameras failed: {:?}", res.err());
    }
}

//! Windows 环境探测，只使用 Win32 文档化接口。
//!
//! 不引入第三方依赖，离线构建机也能编译。所有探测只读取状态，不创建虚拟机、不修改系统配置。

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

type Handle = *mut c_void;
type Hkey = isize;
type Lstatus = i32;

/// HKEY_LOCAL_MACHINE。按 32 位有符号值扩展到指针宽度。
const HKLM: Hkey = 0x8000_0002u32 as i32 as isize;
const KEY_READ: u32 = 0x0002_0019;

const ERROR_SUCCESS: Lstatus = 0;
const ERROR_MORE_DATA: Lstatus = 234;
const ERROR_NO_MORE_ITEMS: Lstatus = 259;

const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ELEVATION: u32 = 20;

/// PF_VIRT_FIRMWARE_ENABLED
const PF_VIRT_FIRMWARE_ENABLED: u32 = 21;

/// WHP 要求的最低 Windows 版本（Windows 11 首个正式版）。
pub const MIN_WINDOWS_BUILD: u32 = 22_000;

const HYPERV_SIGNATURE: [u32; 3] = [0x7263_694D, 0x666F_736F, 0x7648_2074];

#[repr(C)]
#[derive(Default)]
struct MemoryStatusEx {
    length: u32,
    memory_load: u32,
    total_physical: u64,
    available_physical: u64,
    total_page_file: u64,
    available_page_file: u64,
    total_virtual: u64,
    available_virtual: u64,
    available_extended_virtual: u64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, length: u32) -> u32;
    fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    fn IsProcessorFeaturePresent(feature: u32) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(
        token: Handle,
        class: u32,
        info: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn LoadLibraryW(name: *const u16) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn FreeLibrary(module: Handle) -> i32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(
        key: Hkey,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        data_length: *mut u32,
    ) -> Lstatus;
    fn RegOpenKeyExW(
        key: Hkey,
        subkey: *const u16,
        options: u32,
        access: u32,
        result: *mut Hkey,
    ) -> Lstatus;
    fn RegEnumKeyExW(
        key: Hkey,
        index: u32,
        name: *mut u16,
        name_length: *mut u32,
        reserved: *mut u32,
        class: *mut u16,
        class_length: *mut u32,
        last_write: *mut c_void,
    ) -> Lstatus;
    fn RegCloseKey(key: Hkey) -> Lstatus;
}

pub struct OsInfo {
    pub name: String,
    pub display_version: Option<String>,
    pub build: u32,
    pub ubr: u32,
    pub arch: &'static str,
}

pub struct CpuInfo {
    pub brand: String,
    pub logical_cores: usize,
    pub firmware_virtualization: bool,
}

pub struct MemoryInfo {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

pub struct HypervisorInfo {
    /// 有值表示检测到 Hyper-V 式虚拟机监控程序，内容为供应商标识。
    pub vendor: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WhpStatus {
    Available,
    /// WHP 接口存在，但虚拟机监控程序没有运行。
    HypervisorAbsent,
    DllMissing,
    ApiMissing,
    LoadFailed,
    CallFailed(i32),
}

pub struct GpuInfo {
    pub name: String,
    pub driver_version: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum VulkanStatus {
    NotInstalled,
    /// 加载器存在，但缺少必要的导出函数。
    Incomplete,
    NoDevices,
    Devices(u32),
    Error(i32),
}

pub struct EnvInfo {
    pub os: OsInfo,
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub hypervisor: HypervisorInfo,
    pub whp: WhpStatus,
    pub vbs: Option<u32>,
    pub gpus: Vec<GpuInfo>,
    pub vulkan: VulkanStatus,
    pub elevated: bool,
}

pub fn collect() -> EnvInfo {
    EnvInfo {
        os: os(),
        cpu: CpuInfo {
            brand: cpu_brand(),
            logical_cores: std::thread::available_parallelism().map_or(1, |count| count.get()),
            firmware_virtualization: firmware_virtualization(),
        },
        memory: memory(),
        hypervisor: HypervisorInfo {
            vendor: hypervisor_vendor(),
        },
        whp: whp_status(),
        vbs: vbs_enabled(),
        gpus: gpus(),
        vulkan: vulkan_status(),
        elevated: is_elevated(),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn reg_bytes(root: Hkey, subkey: &str, value_name: &str, flags: u32) -> Option<Vec<u8>> {
    let subkey = wide(subkey);
    let value_name = wide(value_name);

    let mut size = 0u32;
    // SAFETY: 传入 NUL 结尾的路径；首个调用只查询所需长度，缓冲区为空。
    let status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            value_name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
        return None;
    }
    if size == 0 {
        return None;
    }

    let mut buffer = vec![0u8; size as usize];
    // SAFETY: buffer 的长度等于 size 参数。
    let status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            value_name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    buffer.truncate(size as usize);
    Some(buffer)
}

fn reg_string(root: Hkey, subkey: &str, value_name: &str) -> Option<String> {
    let bytes = reg_bytes(root, subkey, value_name, RRF_RT_REG_SZ)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

fn reg_u32(root: Hkey, subkey: &str, value_name: &str) -> Option<u32> {
    let subkey = wide(subkey);
    let value_name = wide(value_name);
    let mut data = 0u32;
    let mut size = 4u32;
    // SAFETY: 缓冲区为 4 字节，与传入长度一致。
    let status = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    (status == ERROR_SUCCESS && size == 4).then_some(data)
}

struct RegKey(Hkey);

impl RegKey {
    fn open(subkey: &str) -> Option<Self> {
        let path = wide(subkey);
        let mut key: Hkey = 0;
        // SAFETY: path 以 NUL 结尾，key 在成功后由 Drop 关闭。
        let status = unsafe { RegOpenKeyExW(HKLM, path.as_ptr(), 0, KEY_READ, &mut key) };
        (status == ERROR_SUCCESS).then_some(Self(key))
    }

    fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        for index in 0.. {
            let mut buffer = [0u16; 256];
            let mut length = buffer.len() as u32;
            // SAFETY: buffer 有 256 个 UTF-16 单元，length 与之匹配。
            let status = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    buffer.as_mut_ptr(),
                    &mut length,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if status != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buffer[..length as usize]));
        }
        names
    }
}

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: self.0 由 RegOpenKeyExW 成功打开，只在这里关闭一次。
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn system32_dir() -> PathBuf {
    let mut buffer = [0u16; 260];
    // SAFETY: buffer 长度为 260 个 UTF-16 单元。
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 {
        return PathBuf::from(r"C:\Windows\System32");
    }
    if length < buffer.len() {
        return PathBuf::from(String::from_utf16_lossy(&buffer[..length]));
    }

    // 路径超长时按返回长度重新取一次。
    let mut buffer = vec![0u16; length + 1];
    // SAFETY: buffer 长度不小于上一步要求的长度。
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    PathBuf::from(String::from_utf16_lossy(&buffer[..length]))
}

fn os() -> OsInfo {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

    let product = reg_string(HKLM, KEY, "ProductName").unwrap_or_else(|| "Windows".to_string());
    let display_version = reg_string(HKLM, KEY, "DisplayVersion");
    let build = reg_string(HKLM, KEY, "CurrentBuildNumber")
        .and_then(|text| text.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let ubr = reg_u32(HKLM, KEY, "UBR").unwrap_or(0);

    OsInfo {
        name: os_display_name(&product, build),
        display_version,
        build,
        ubr,
        arch: std::env::consts::ARCH,
    }
}

/// 注册表的 ProductName 在 Windows 11 上仍写 "Windows 10"，按版本号纠正。
fn os_display_name(product: &str, build: u32) -> String {
    if build >= MIN_WINDOWS_BUILD && product.starts_with("Windows 10") {
        product.replacen("Windows 10", "Windows 11", 1)
    } else {
        product.to_string()
    }
}

fn memory() -> MemoryInfo {
    let mut status = MemoryStatusEx {
        length: std::mem::size_of::<MemoryStatusEx>() as u32,
        ..MemoryStatusEx::default()
    };
    // SAFETY: status 的 length 字段已按结构体大小填写。
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return MemoryInfo {
            total_bytes: 0,
            available_bytes: 0,
        };
    }
    MemoryInfo {
        total_bytes: status.total_physical,
        available_bytes: status.available_physical,
    }
}

fn firmware_virtualization() -> bool {
    // SAFETY: 只查询处理器特性标记。
    unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) != 0 }
}

fn is_elevated() -> bool {
    let mut token: Handle = std::ptr::null_mut();
    // SAFETY: 伪句柄在 OpenProcessToken 中可以安全使用。
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return false;
    }

    let mut elevated = 0u32;
    let mut returned = 0u32;
    // SAFETY: elevated 为 4 字节，长度参数为 4。
    let queried = unsafe {
        GetTokenInformation(
            token,
            TOKEN_ELEVATION,
            (&mut elevated as *mut u32).cast(),
            4,
            &mut returned,
        )
    };
    // SAFETY: token 由 OpenProcessToken 成功返回，只关闭一次。
    unsafe {
        CloseHandle(token);
    }
    queried != 0 && elevated != 0
}

fn whp_status() -> WhpStatus {
    let dll = system32_dir().join("WinHvPlatform.dll");
    if !dll.is_file() {
        return WhpStatus::DllMissing;
    }

    let path: Vec<u16> = dll
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: path 以 NUL 结尾；加载成功后由 FreeLibrary 释放。
    let library = unsafe { LoadLibraryW(path.as_ptr()) };
    if library.is_null() {
        return WhpStatus::LoadFailed;
    }

    let status = whp_capability(library);
    // SAFETY: library 由 LoadLibraryW 成功返回，只释放一次。
    unsafe {
        FreeLibrary(library);
    }
    status
}

fn whp_capability(library: Handle) -> WhpStatus {
    // SAFETY: library 有效；导出名以 NUL 结尾。
    let procedure = unsafe { GetProcAddress(library, c"WHvGetCapability".as_ptr().cast()) };
    if procedure.is_null() {
        return WhpStatus::ApiMissing;
    }

    // SAFETY: procedure 指向 WinHvPlatform.dll 导出的 WHvGetCapability，
    // 签名与 Win32 声明一致。
    let get_capability: unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32 =
        unsafe { std::mem::transmute(procedure) };

    const WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT: u32 = 0;
    let mut present = 0u32;
    let mut written = 0u32;
    // SAFETY: present 为 4 字节 BOOL，长度参数与之匹配。
    let result = unsafe {
        get_capability(
            WHV_CAPABILITY_CODE_HYPERVISOR_PRESENT,
            (&mut present as *mut u32).cast(),
            4,
            &mut written,
        )
    };
    if result != 0 {
        return WhpStatus::CallFailed(result);
    }
    if present == 0 {
        WhpStatus::HypervisorAbsent
    } else {
        WhpStatus::Available
    }
}

#[cfg(target_arch = "x86_64")]
fn cpu_brand() -> String {
    use std::arch::x86_64::__cpuid;

    // CPUID 在 x86_64 上始终可用，读取叶 0x8000_0000 无副作用。
    let max_extended = __cpuid(0x8000_0000).eax;
    if max_extended < 0x8000_0004 {
        return "unknown".to_string();
    }

    let mut bytes = Vec::with_capacity(48);
    for leaf in 0x8000_0002..=0x8000_0004 {
        // 叶号在上一步确认的范围之内。
        let data = __cpuid(leaf);
        for word in [data.eax, data.ebx, data.ecx, data.edx] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    String::from_utf8_lossy(&bytes)
        .trim_matches(char::from(0))
        .trim()
        .to_string()
}

#[cfg(not(target_arch = "x86_64"))]
fn cpu_brand() -> String {
    "unknown".to_string()
}

#[cfg(target_arch = "x86_64")]
fn hypervisor_vendor() -> Option<String> {
    use std::arch::x86_64::__cpuid;

    // CPUID 在 x86_64 上始终可用。
    let leaf = __cpuid(0x4000_0000);
    if [leaf.ebx, leaf.ecx, leaf.edx] != HYPERV_SIGNATURE {
        return None;
    }

    let mut bytes = Vec::with_capacity(12);
    for word in [leaf.ebx, leaf.ecx, leaf.edx] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    Some(String::from_utf8_lossy(&bytes).trim().to_string())
}

#[cfg(not(target_arch = "x86_64"))]
fn hypervisor_vendor() -> Option<String> {
    None
}

fn vbs_enabled() -> Option<u32> {
    reg_u32(
        HKLM,
        r"SYSTEM\CurrentControlSet\Control\DeviceGuard",
        "EnableVirtualizationBasedSecurity",
    )
}

fn gpus() -> Vec<GpuInfo> {
    const BASE: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4D36E968-E325-11CE-BFC1-08002BE10318}";

    let Some(key) = RegKey::open(BASE) else {
        return Vec::new();
    };

    let mut gpus = Vec::new();
    for subkey in key.subkeys() {
        let path = format!("{BASE}\\{subkey}");
        let Some(name) = reg_string(HKLM, &path, "DriverDesc") else {
            continue;
        };
        if name.trim().is_empty() {
            continue;
        }
        gpus.push(GpuInfo {
            name,
            driver_version: reg_string(HKLM, &path, "DriverVersion"),
        });
    }
    gpus
}

const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;

#[repr(C)]
struct VkInstanceCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    application_info: *const c_void,
    enabled_layer_count: u32,
    enabled_layer_names: *const *const u8,
    enabled_extension_count: u32,
    enabled_extension_names: *const *const u8,
}

/// 直接调用 Vulkan 加载器枚举物理设备。
///
/// 新版加载器不只通过 `SOFTWARE\Khronos\Vulkan\Drivers` 发现 ICD，还会读取设备的
/// PnP 注册信息。只查注册表会误报“没有 Vulkan”，因此这里走实际调用。
fn vulkan_status() -> VulkanStatus {
    let dll = system32_dir().join("vulkan-1.dll");
    if !dll.is_file() {
        return VulkanStatus::NotInstalled;
    }

    let path: Vec<u16> = dll
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: path 以 NUL 结尾，加载成功后由 FreeLibrary 释放。
    let library = unsafe { LoadLibraryW(path.as_ptr()) };
    if library.is_null() {
        return VulkanStatus::NotInstalled;
    }

    let status = vulkan_devices(library);
    // SAFETY: library 由 LoadLibraryW 成功返回，只释放一次。
    unsafe {
        FreeLibrary(library);
    }
    status
}

fn vulkan_devices(library: Handle) -> VulkanStatus {
    // SAFETY: library 有效；导出名以 NUL 结尾。
    let create = unsafe { GetProcAddress(library, c"vkCreateInstance".as_ptr().cast()) };
    let enumerate =
        unsafe { GetProcAddress(library, c"vkEnumeratePhysicalDevices".as_ptr().cast()) };
    let destroy = unsafe { GetProcAddress(library, c"vkDestroyInstance".as_ptr().cast()) };
    if create.is_null() || enumerate.is_null() || destroy.is_null() {
        return VulkanStatus::Incomplete;
    }

    // SAFETY: 三个地址来自 Vulkan 加载器导出的同名函数，签名与 Vulkan 规范一致。
    let create: unsafe extern "system" fn(
        *const VkInstanceCreateInfo,
        *const c_void,
        *mut *mut c_void,
    ) -> i32 = unsafe { std::mem::transmute(create) };
    let enumerate: unsafe extern "system" fn(*mut c_void, *mut u32, *mut *mut c_void) -> i32 =
        unsafe { std::mem::transmute(enumerate) };
    let destroy: unsafe extern "system" fn(*mut c_void, *const c_void) =
        unsafe { std::mem::transmute(destroy) };

    let info = VkInstanceCreateInfo {
        s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        p_next: std::ptr::null(),
        flags: 0,
        application_info: std::ptr::null(),
        enabled_layer_count: 0,
        enabled_layer_names: std::ptr::null(),
        enabled_extension_count: 0,
        enabled_extension_names: std::ptr::null(),
    };
    let mut instance: *mut c_void = std::ptr::null_mut();
    // SAFETY: info 指向栈上合法结构体，instance 为输出参数。
    let result = unsafe { create(&info, std::ptr::null(), &mut instance) };
    if result != 0 {
        return VulkanStatus::Error(result);
    }

    let mut count = 0u32;
    // SAFETY: instance 由 vkCreateInstance 返回；只查询设备数量。
    let result = unsafe { enumerate(instance, &mut count, std::ptr::null_mut()) };
    // SAFETY: instance 有效，只销毁一次。
    unsafe {
        destroy(instance, std::ptr::null());
    }

    if result != 0 {
        return VulkanStatus::Error(result);
    }
    if count == 0 {
        VulkanStatus::NoDevices
    } else {
        VulkanStatus::Devices(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_11_is_derived_from_build() {
        assert_eq!(os_display_name("Windows 10 Pro", 26_100), "Windows 11 Pro");
        assert_eq!(os_display_name("Windows 10 Pro", 19_045), "Windows 10 Pro");
        assert_eq!(
            os_display_name("Windows Server 2025", 26_100),
            "Windows Server 2025"
        );
    }

    #[test]
    fn system_directory_is_absolute() {
        assert!(system32_dir().is_absolute());
    }

    #[test]
    fn memory_status_size_is_stable() {
        assert_eq!(std::mem::size_of::<MemoryStatusEx>(), 64);
    }

    #[test]
    fn vk_instance_create_info_layout_matches_vulkan_abi() {
        assert_eq!(std::mem::size_of::<VkInstanceCreateInfo>(), 64);
    }
}

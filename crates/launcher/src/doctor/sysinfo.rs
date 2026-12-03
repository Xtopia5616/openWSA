//! Windows 环境探测，只使用 Win32 文档化接口。
//!
//! 注册表读写用 `windows-sys` 的绑定，其余调用仍是这里手写的少量 FFI：需要的函数
//! 只有十来个，手写可以让构建不依赖外部 crate 的大部分，同时用 `cargo vendor`
//! 保留离线构建能力。所有探测只读取状态，不创建虚拟机、不修改系统配置。

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey,
    RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};

type Handle = *mut c_void;

/// `Windows` 错误码是 `WIN32_ERROR`（u32），这里只用到三个取值。
const ERROR_SUCCESS: u32 = 0;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;

const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ELEVATION: u32 = 20;

/// PF_VIRT_FIRMWARE_ENABLED
const PF_VIRT_FIRMWARE_ENABLED: u32 = 21;

/// WHP 要求的最低 Windows 版本（Windows 11 首个正式版）。
pub const MIN_WINDOWS_BUILD: u32 = 22_000;

/// Hyper-V 的厂商标识字符串。CPUID 0x40000000 按 EBX、ECX、EDX 的小端 32 位字
/// 返回同一段字节（`0x7263_694D`、`0x666F_736F`、`0x7648_2074`）。
pub const HYPERV_VENDOR: &str = "Microsoft Hv";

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
    fn CloseHandle(handle: Handle) -> i32;
    fn LoadLibraryW(name: *const u16) -> Handle;
    fn GetProcAddress(module: Handle, name: *const u8) -> *mut c_void;
    fn FreeLibrary(module: Handle) -> i32;
}

// 令牌相关调用来自 advapi32，之前误放在 kernel32 块里，靠注册表那块的 #[link] 顺带
// 链入；注册表改用 windows-sys 后必须显式声明，否则链接时找不到符号。
#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(
        token: Handle,
        class: u32,
        info: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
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
    /// 可用提交内存（`MEMORYSTATUSEX::ullAvailPageFile`）。启动客机要在提交额度里
    /// 预留等同内存大小的空间，额度不足时 crosvm 会拿到 Win32 1455。
    pub commit_available_bytes: u64,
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
    Devices(VulkanDeviceCounts),
    Error(i32),
}

/// 枚举到的物理设备按类型分开计数。软件 ICD（SwiftShader、lavapipe 之类）的
/// `deviceType` 是 `VK_PHYSICAL_DEVICE_TYPE_CPU`，不能当成显卡来渲染。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VulkanDeviceCounts {
    pub total: u32,
    pub software: u32,
}

impl VulkanDeviceCounts {
    pub fn hardware(self) -> u32 {
        self.total.saturating_sub(self.software)
    }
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

fn reg_bytes(root: HKEY, subkey: &str, value_name: &str, flags: u32) -> Option<Vec<u8>> {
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

fn reg_string(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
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

fn reg_u32(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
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

struct RegKey(HKEY);

impl RegKey {
    fn open(subkey: &str) -> Option<Self> {
        let path = wide(subkey);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: path 以 NUL 结尾，key 在成功后由 Drop 关闭。
        let status =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) };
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

    let product =
        reg_string(HKEY_LOCAL_MACHINE, KEY, "ProductName").unwrap_or_else(|| "Windows".to_string());
    let display_version = reg_string(HKEY_LOCAL_MACHINE, KEY, "DisplayVersion");
    let build = reg_string(HKEY_LOCAL_MACHINE, KEY, "CurrentBuildNumber")
        .and_then(|text| text.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let ubr = reg_u32(HKEY_LOCAL_MACHINE, KEY, "UBR").unwrap_or(0);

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
            commit_available_bytes: 0,
        };
    }
    MemoryInfo {
        total_bytes: status.total_physical,
        available_bytes: status.available_physical,
        commit_available_bytes: status.available_page_file,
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

    // CPUID 0x40000000 的 EBX/ECX/EDX 是 12 字节监控程序厂商标识。没有监控程序时
    // 这三者通常返回全零，此时与真正的空厂商串无法区分，一并按“未检测到”处理。
    let leaf = __cpuid(0x4000_0000);
    if [leaf.ebx, leaf.ecx, leaf.edx] == [0, 0, 0] {
        return None;
    }

    let mut bytes = Vec::with_capacity(12);
    for word in [leaf.ebx, leaf.ecx, leaf.edx] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    let vendor = String::from_utf8_lossy(&bytes)
        .trim_matches(char::from(0))
        .trim()
        .to_string();
    (!vendor.is_empty()).then_some(vendor)
}

/// 是否由 Hyper-V 式监控程序接管。WHP 依赖它；VMware、VirtualBox、KVM 这些
/// 厂商标识不同，WHP 一般不可用。
pub fn is_hyperv(vendor: &str) -> bool {
    vendor == HYPERV_VENDOR
}

#[cfg(not(target_arch = "x86_64"))]
fn hypervisor_vendor() -> Option<String> {
    None
}

fn vbs_enabled() -> Option<u32> {
    reg_u32(
        HKEY_LOCAL_MACHINE,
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
        let Some(name) = reg_string(HKEY_LOCAL_MACHINE, &path, "DriverDesc") else {
            continue;
        };
        if name.trim().is_empty() {
            continue;
        }
        gpus.push(GpuInfo {
            name,
            driver_version: reg_string(HKEY_LOCAL_MACHINE, &path, "DriverVersion"),
        });
    }
    gpus
}

const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;

/// `VK_PHYSICAL_DEVICE_TYPE_CPU`：由宿主 CPU 实现的软件 Vulkan 设备。
const VK_PHYSICAL_DEVICE_TYPE_CPU: u32 = 4;

/// `VkPhysicalDeviceProperties` 在 1.0 之后只增不减，当前布局约 816 字节。
/// 这里给足空间，只读前 20 字节里的 `deviceType`。
const VK_DEVICE_PROPERTIES_BUFFER: usize = 1024;

/// `VkPhysicalDeviceProperties::deviceType` 的字节偏移：
/// apiVersion、driverVersion、vendorID、deviceID 各 4 字节。
const VK_DEVICE_TYPE_OFFSET: usize = 16;

fn classify_device_types(types: &[u32]) -> VulkanDeviceCounts {
    let software = types
        .iter()
        .filter(|&&kind| kind == VK_PHYSICAL_DEVICE_TYPE_CPU)
        .count();
    VulkanDeviceCounts {
        total: types.len() as u32,
        software: software as u32,
    }
}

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
    let get_props =
        unsafe { GetProcAddress(library, c"vkGetPhysicalDeviceProperties".as_ptr().cast()) };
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
    if result != 0 {
        // SAFETY: instance 有效，只销毁一次。
        unsafe {
            destroy(instance, std::ptr::null());
        }
        return VulkanStatus::Error(result);
    }
    if count == 0 {
        // SAFETY: instance 有效，只销毁一次。
        unsafe {
            destroy(instance, std::ptr::null());
        }
        return VulkanStatus::NoDevices;
    }

    let mut devices = vec![std::ptr::null_mut(); count as usize];
    let mut written = count;
    // SAFETY: devices 的长度等于 count，written 由驱动回填。
    let result = unsafe { enumerate(instance, &mut written, devices.as_mut_ptr()) };
    let counts = if result != 0 {
        None
    } else {
        let devices = &devices[..written as usize];
        // SAFETY: devices 来自加载器，句柄在 instance 销毁前有效。
        Some(if get_props.is_null() {
            VulkanDeviceCounts {
                total: written,
                software: 0,
            }
        } else {
            classify_device_types(&unsafe { device_types(get_props, devices) })
        })
    };
    // SAFETY: instance 有效，只销毁一次；设备句柄在销毁前已经用完。
    unsafe {
        destroy(instance, std::ptr::null());
    }

    match counts {
        Some(counts) if counts.total > 0 => VulkanStatus::Devices(counts),
        Some(_) => VulkanStatus::NoDevices,
        None => VulkanStatus::Error(result),
    }
}

/// 逐个读取物理设备的 `deviceType`。缺少 `vkGetPhysicalDeviceProperties` 时返回空表，
/// 由调用方按“无法分类”处理。
unsafe fn device_types(get_props: *mut c_void, devices: &[*mut c_void]) -> Vec<u32> {
    // SAFETY: get_props 来自加载器导出，签名与 Vulkan 规范一致。
    let get_props: unsafe extern "system" fn(*mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(get_props) };
    devices
        .iter()
        .map(|&device| {
            let mut buffer = [0u8; VK_DEVICE_PROPERTIES_BUFFER];
            // SAFETY: 输出缓冲区远大于 VkPhysicalDeviceProperties 的当前布局。
            unsafe {
                get_props(device, buffer.as_mut_ptr().cast());
            }
            u32::from_ne_bytes(
                buffer[VK_DEVICE_TYPE_OFFSET..VK_DEVICE_TYPE_OFFSET + 4]
                    .try_into()
                    .unwrap_or([0; 4]),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyperv_vendor_matches_cpuid_layout() {
        // EBX="Micr"、ECX="osof"、EDX="t Hv"，即 CPUID 0x40000000 的返回顺序。
        let mut bytes = Vec::new();
        for word in [0x7263_694Du32, 0x666F_736F, 0x7648_2074] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        assert_eq!(String::from_utf8_lossy(&bytes).trim(), HYPERV_VENDOR);
    }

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

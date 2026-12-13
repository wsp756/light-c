// ============================================================================
// 真实应用图标提取
//
// Windows 没有跨进程“给我某应用的图标”接口，但可以从 exe 路径用 Shell 的
// SHGetFileInfoW 拿到系统图标 HICON，再用 GDI 把图标绘制进 32bpp DIBSection，
// 读出 RGBA 像素编码成 PNG，以 data URL 交前端显示真实软件图标。
//
// 能力边界：
// - 只读取图标，不修改任何文件/注册表，纯只读。
// - SHGetFileInfoW 对无图标 / 权限受限路径会返回 0，此时返回 None，
//   前端降级到内置的 emoji / 首字母方块，界面不会空白。
// - 结果按 (路径, 尺寸) 缓存，避免进程列表频繁刷新时重复提取。
// ============================================================================

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn cache() -> &'static Mutex<HashMap<(String, u32), Option<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, u32), Option<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 提取单个文件或可执行程序的图标，返回 `data:image/png;base64,...`。
/// 失败返回 None（调用方降级到内置图标）。
#[tauri::command]
pub fn get_app_icon(path: String, size: u32) -> Option<String> {
    let key = (path.to_ascii_lowercase(), size);
    if let Some(cached) = cache().lock().ok()?.get(&key) {
        return cached.clone();
    }
    let result = platform::extract_icon(&path, size);
    if let Ok(mut map) = cache().lock() {
        map.insert(key, result.clone());
    }
    result
}

/// 批量提取图标：前端一次请求多个路径，减少 IPC 往返。
/// 返回 `路径 -> data URL`，只含成功提取的项。
#[tauri::command]
pub fn get_app_icons(paths: Vec<String>, size: u32) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    for path in paths {
        if let Some(url) = get_app_icon(path.clone(), size) {
            out.insert(path, url);
        }
    }
    out
}

/// 清空图标缓存（切换主题/缩放后可调用）。
#[tauri::command]
pub fn clear_app_icon_cache() {
    if let Ok(mut map) = cache().lock() {
        map.clear();
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use winapi::ctypes::c_void;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use winapi::shared::minwindef::{DWORD, UINT};
    use winapi::shared::windef::{HDC, HGDIOBJ, HICON};
    use winapi::um::shellapi::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON};
    use winapi::um::wingdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use winapi::um::winuser::{DestroyIcon, DrawIconEx};

    // winapi 0.3 未导出 DI_* 常量，按 MSDN 定义：DI_IMAGE=1, DI_MASK=2, DI_NORMAL=3。
    const DI_MASK: UINT = 0x0001;
    const DI_IMAGE: UINT = 0x0002;
    const DI_NORMAL: UINT = DI_MASK | DI_IMAGE;

    fn to_wide(value: &str) -> Vec<u16> {
        OsStr::new(value).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// SHGetFileInfoW 取 HICON → GDI 绘到 32bpp DIB → BGRA 转 RGBA → PNG → base64。
    pub fn extract_icon(path: &str, size: u32) -> Option<String> {
        if path.is_empty() || size == 0 || size > 256 {
            return None;
        }
        let wide = to_wide(path);
        let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let flags: UINT = SHGFI_ICON
            | if size <= 16 { SHGFI_SMALLICON } else { SHGFI_LARGEICON };
        // SAFETY: wide 以 0 结尾；info 缓冲区大小按文档传入；只读注册表/文件Shell信息。
        let ok = unsafe {
            SHGetFileInfoW(
                wide.as_ptr(),
                0,
                &mut info,
                std::mem::size_of::<SHFILEINFOW>() as UINT,
                flags,
            )
        };
        if ok == 0 || info.hIcon.is_null() {
            return None;
        }
        let png_bytes = unsafe { icon_to_png(info.hIcon, size) };
        // HICON 由 SHGetFileInfoW 分配，用完必须释放，否则长列表扫描会泄漏 GDI 对象。
        unsafe { DestroyIcon(info.hIcon) };
        let bytes = png_bytes?;
        Some(format!(
            "data:image/png;base64,{}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
        ))
    }

    /// 把 HICON 画进 32bpp 自顶向下 DIB，读出像素并编码 PNG。
    unsafe fn icon_to_png(icon: HICON, size: u32) -> Option<Vec<u8>> {
        let hdc: HDC = CreateCompatibleDC(std::ptr::null_mut());
        if hdc.is_null() {
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as DWORD;
        bmi.bmiHeader.biWidth = size as i32;
        // 负高度 = 自顶向下，像素顺序与前端一致，免去上下翻转。
        bmi.bmiHeader.biHeight = -(size as i32);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            hdc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            DeleteDC(hdc);
            return None;
        }
        let old = SelectObject(hdc, bitmap as HGDIOBJ);
        // 先清成全透明，避免图标透明区域残留未初始化像素。
        std::ptr::write_bytes(bits, 0, (size * size * 4) as usize);
        let drawn = DrawIconEx(
            hdc,
            0,
            0,
            icon,
            size as i32,
            size as i32,
            0,
            std::ptr::null_mut(),
            DI_NORMAL,
        );
        SelectObject(hdc, old);

        let result = if drawn != 0 {
            let len = (size * size * 4) as usize;
            let bgra = std::slice::from_raw_parts(bits as *const u8, len);
            let mut rgba = Vec::with_capacity(len);
            for chunk in bgra.chunks_exact(4) {
                // DIB 32bpp 通道顺序是 B,G,R,A；PNG 需要 R,G,B,A。
                rgba.push(chunk[2]);
                rgba.push(chunk[1]);
                rgba.push(chunk[0]);
                rgba.push(chunk[3]);
            }
            encode_png(size, &rgba)
        } else {
            None
        };

        DeleteObject(bitmap as *mut _);
        DeleteDC(hdc);
        result
    }

    fn encode_png(size: u32, rgba: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, size, size);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().ok()?;
            writer.write_image_data(rgba).ok()?;
        }
        Some(out)
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    pub fn extract_icon(_path: &str, _size: u32) -> Option<String> { None }
}

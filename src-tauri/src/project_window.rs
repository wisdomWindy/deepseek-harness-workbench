use crate::store::Result;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{ffi::OsString, io::Cursor, os::windows::ffi::OsStringExt, path::{Path, PathBuf}, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, RECT},
    Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    },
    Storage::Xps::PrintWindow,
    System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
    UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId,
        IsHungAppWindow, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindowAsync,
        GW_OWNER, SW_RESTORE,
    },
};

pub fn project_executable(root: &str, relative: &str) -> Result<PathBuf> {
    let path = crate::workspace::resolve_at(Path::new(root), relative)?;
    if !path.is_file() || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) {
        return Err("请提供工作区内运行程序的相对 exe 路径".into());
    }
    Ok(path)
}

fn process_path(window: HWND) -> Option<PathBuf> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let mut buffer = [0u16; 4096];
    let mut length = buffer.len() as u32;
    let read = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) };
    unsafe { CloseHandle(process) };
    if read == 0 {
        return None;
    }
    PathBuf::from(OsString::from_wide(&buffer[..length as usize])).canonicalize().ok()
}

pub fn find(executable: &Path) -> Option<HWND> {
    struct Search<'a> {
        executable: &'a Path,
        windows: Vec<HWND>,
    }
    unsafe extern "system" fn each(window: HWND, pointer: LPARAM) -> i32 {
        let search = unsafe { &mut *(pointer as *mut Search<'_>) };
        let main_window = unsafe {
            IsWindowVisible(window) != 0 && GetWindowTextLengthW(window) > 0
                && GetWindow(window, GW_OWNER).is_null()
        };
        if main_window && process_path(window).as_deref() == Some(search.executable) {
            search.windows.push(window);
        }
        i32::from(search.windows.len() < 2)
    }
    let mut search = Search { executable, windows: Vec::new() };
    unsafe { EnumWindows(Some(each), (&mut search as *mut Search<'_>) as LPARAM) };
    (search.windows.len() == 1).then(|| search.windows[0])
}

pub fn focus(executable: &Path) -> Result<()> {
    let window = find(executable).ok_or("项目程序窗口已关闭或已变化")?;
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, SW_RESTORE);
        }
        if SetForegroundWindow(window) == 0 {
            return Err("无法切换到项目程序窗口".into());
        }
    }
    Ok(())
}

pub fn snapshot(executable: &Path) -> Option<String> {
    static CAPTURE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = CAPTURE.try_lock().ok()?;
    let window = find(executable)?;
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(window, &mut rect) == 0 || IsIconic(window) != 0 || IsHungAppWindow(window) != 0 } {
        return None;
    }
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if !(1..=7680).contains(&width) || !(1..=4320).contains(&height)
        || width as u32 * height as u32 > 16_777_216 {
        return None;
    }
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB,
        ..Default::default()
    };
    let mut pixels = null_mut();
    let dc = unsafe { CreateCompatibleDC(null_mut()) };
    if dc.is_null() {
        return None;
    }
    let bitmap = unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0) };
    if bitmap.is_null() || pixels.is_null() {
        if !bitmap.is_null() {
            unsafe { DeleteObject(bitmap) };
        }
        unsafe { DeleteDC(dc) };
        return None;
    }
    let image = unsafe {
        let previous = SelectObject(dc, bitmap);
        const RENDER_FULL_CONTENT: u32 = 2;
        let printed = !previous.is_null() && PrintWindow(window, dc, RENDER_FULL_CONTENT) != 0;
        let image = if printed {
            let raw = std::slice::from_raw_parts(pixels.cast::<u8>(), width as usize * height as usize * 4);
            let mut data = Vec::with_capacity(raw.len() / 4 * 3);
            for pixel in raw.chunks_exact(4) {
                data.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
            }
            data.iter().any(|&value| value != 0)
                .then(|| image::RgbImage::from_raw(width as u32, height as u32, data)).flatten()
        } else { None };
        if !previous.is_null() {
            SelectObject(dc, previous);
        }
        DeleteObject(bitmap);
        DeleteDC(dc);
        image
    }?;
    let image = image::DynamicImage::ImageRgb8(image).thumbnail(1280, 800);
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(png.into_inner())))
}

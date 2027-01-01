//! Real Win32 desktop providers (`window`, `display`, `input-control`).
#![cfg(all(windows, feature = "desktop"))]
#![allow(unsafe_op_in_unsafe_fn, clippy::result_large_err)]

use monio_native_core::display::{
    DisplayInfo, DisplayProvider, Format, MAX_SNAPSHOT_BYTES, Region, Shot, SnapshotBuffer,
    SnapshotEncoding, png_rgb_stored, resolve_region,
};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::input::{
    Action, Delivery, InputProvider, MAX_INPUT_TEXT, foreground_required, outside_window,
};
use monio_native_core::window::{WindowInfo, WindowProvider};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, HDC,
    HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetSystemMetrics, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    MONITORINFOF_PRIMARY, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SetForegroundWindow, WS_EX_TOOLWINDOW,
};
use windows::core::PWSTR;

/// Real Win32 [`WindowProvider`] using `EnumWindows` (read-only, never prompts).
pub struct Win32WindowProvider;

impl WindowProvider for Win32WindowProvider {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn windows(&self) -> Result<Vec<WindowInfo>, RpcError> {
        let mut out: Vec<WindowInfo> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(enum_window_proc), LPARAM(&mut out as *mut _ as isize));
        }
        Ok(out)
    }
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    if GetWindow(hwnd, GW_OWNER).is_ok() {
        return BOOL(1);
    }
    let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return BOOL(1);
    }
    let mut cloaked: u32 = 0;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    let got_rect = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    )
    .is_ok()
        || GetWindowRect(hwnd, &mut rect).is_ok();
    if !got_rect {
        return BOOL(1);
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return BOOL(1);
    }

    let title_len = GetWindowTextLengthW(hwnd);
    let title = if title_len > 0 {
        let mut buf = vec![0u16; (title_len as usize) + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    } else {
        String::new()
    };

    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let app = process_basename(pid);

    let out = &mut *(lparam.0 as *mut Vec<WindowInfo>);
    out.push(WindowInfo {
        id: format!("{}", hwnd.0 as usize),
        pid: pid as i32,
        proc_start_time: None,
        app,
        title,
        on_screen: true,
        frame: [rect.left as f64, rect.top as f64, w as f64, h as f64],
    });
    BOOL(1)
}

unsafe fn process_basename(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
        return String::new();
    };
    let mut buf = vec![0u16; 512];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(
        proc_h,
        PROCESS_NAME_WIN32,
        PWSTR(buf.as_mut_ptr()),
        &mut len,
    )
    .is_ok();
    let _ = CloseHandle(proc_h);
    if !ok || len == 0 {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    std::path::Path::new(&full)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

/// Real Win32 [`DisplayProvider`] using `EnumDisplayMonitors` + GDI `BitBlt`.
pub struct Win32DisplayProvider;

impl DisplayProvider for Win32DisplayProvider {
    fn name(&self) -> &'static str {
        "win32-gdi"
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn screen_recording(&self) -> Option<bool> {
        Some(true)
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError> {
        let mut out: Vec<DisplayInfo> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(enum_monitor_proc),
                LPARAM(&mut out as *mut _ as isize),
            );
        }
        Ok(out)
    }

    fn capture(
        &self,
        display: &DisplayInfo,
        region: Region,
        format: Format,
        max_bytes: u64,
    ) -> Result<Shot, RpcError> {
        if format != Format::Png {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                "display.capture",
                "win32-gdi display provider only produces png",
            )
            .reason("unsupportedFormat"));
        }
        let src_x = display.frame[0] as i32 + region.x as i32;
        let src_y = display.frame[1] as i32 + region.y as i32;
        let w = region.w;
        let h = region.h;

        let rgb = unsafe { capture_gdi_rgb(src_x, src_y, w, h) }.map_err(|e| {
            RpcError::new(
                ErrorCode::Internal,
                "display.capture",
                format!("GDI BitBlt failed: {e}"),
            )
        })?;
        let bytes = png_rgb_stored(w, h, &rgb);
        if bytes.len() as u64 > max_bytes {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                "display.capture",
                format!("screenshot is {} bytes; max is {max_bytes}", bytes.len()),
            )
            .reason("imageTooLarge"));
        }
        Ok(Shot {
            bytes,
            width: w,
            height: h,
            format,
        })
    }

    fn snapshot(
        &self,
        display: &DisplayInfo,
        region: Region,
        encoding: SnapshotEncoding,
    ) -> Result<SnapshotBuffer, RpcError> {
        const STAGE: &str = "display.snapshot";
        let r = resolve_region(
            display,
            Some((
                region.x as i64,
                region.y as i64,
                region.w as i64,
                region.h as i64,
            )),
        )
        .map_err(|mut e| {
            e.stage = STAGE.into();
            e
        })?;
        let raw_bytes = (r.w as u64)
            .checked_mul(r.h as u64)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                RpcError::new(
                    ErrorCode::ResourceLimit,
                    STAGE,
                    "snapshot dimensions overflow size limit",
                )
                .reason("maxBytesExceeded")
            })?;
        if raw_bytes > MAX_SNAPSHOT_BYTES {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                STAGE,
                format!("snapshot requires {raw_bytes} bytes; max is {MAX_SNAPSHOT_BYTES}"),
            )
            .reason("maxBytesExceeded"));
        }

        let src_x = display.frame[0] as i32 + r.x as i32;
        let src_y = display.frame[1] as i32 + r.y as i32;
        let bgra = unsafe { capture_gdi_bgra(src_x, src_y, r.w, r.h) }.map_err(|e| {
            RpcError::new(
                ErrorCode::Internal,
                STAGE,
                format!("GDI BitBlt failed: {e}"),
            )
        })?;
        let captured_at_monotonic_ns = monotonic_now_ns();
        let stride = r.w.saturating_mul(4);

        let payload: Vec<u8> = match encoding {
            SnapshotEncoding::Bgra8Premul => bgra,
            SnapshotEncoding::Png => {
                let rgb = bgra_to_rgb(&bgra);
                png_rgb_stored(r.w, r.h, &rgb)
            }
        };
        if payload.len() as u64 > MAX_SNAPSHOT_BYTES {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                STAGE,
                format!(
                    "snapshot is {} bytes; max is {MAX_SNAPSHOT_BYTES}",
                    payload.len()
                ),
            )
            .reason("maxBytesExceeded"));
        }

        Ok(SnapshotBuffer {
            width: r.w,
            height: r.h,
            stride,
            encoding,
            color_space: "sRGB".into(),
            captured_at_monotonic_ns,
            bytes: Arc::from(payload.into_boxed_slice()),
        })
    }
}

fn monotonic_now_ns() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let origin = EPOCH.get_or_init(Instant::now);
    let ns = Instant::now().saturating_duration_since(*origin).as_nanos();
    u64::try_from(ns).unwrap_or(u64::MAX).max(1)
}

fn bgra_to_rgb(bgra: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((bgra.len() / 4) * 3);
    let (chunks, _) = bgra.as_chunks::<4>();
    for chunk in chunks {
        rgb.push(chunk[2]);
        rgb.push(chunk[1]);
        rgb.push(chunk[0]);
    }
    rgb
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !GetMonitorInfoW(hmon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
        return BOOL(1);
    }
    let r = mi.monitorInfo.rcMonitor;
    let w = (r.right - r.left).max(0) as u32;
    let h = (r.bottom - r.top).max(0) as u32;
    if w == 0 || h == 0 {
        return BOOL(1);
    }
    let out = &mut *(lparam.0 as *mut Vec<DisplayInfo>);
    out.push(DisplayInfo {
        id: format!("{}", hmon.0 as usize),
        frame: [r.left as f64, r.top as f64, w as f64, h as f64],
        pixel_size: [w, h],
        scale: 1.0,
        primary: (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
    });
    BOOL(1)
}

unsafe fn capture_gdi_bgra(src_x: i32, src_y: i32, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let screen_dc = GetDC(None);
    if screen_dc.is_invalid() {
        return Err("GetDC(None) failed".into());
    }
    let mem_dc = CreateCompatibleDC(Some(screen_dc));
    if mem_dc.is_invalid() {
        let _ = ReleaseDC(None, screen_dc);
        return Err("CreateCompatibleDC failed".into());
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbmp = match CreateDIBSection(
        Some(screen_dc),
        &bmi,
        DIB_RGB_COLORS,
        &mut bits_ptr,
        None,
        0,
    ) {
        Ok(b) if !b.is_invalid() && !bits_ptr.is_null() => b,
        _ => {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return Err("CreateDIBSection failed".into());
        }
    };

    let old_obj = SelectObject(mem_dc, hbmp.into());
    let blt_res = BitBlt(
        mem_dc,
        0,
        0,
        w as i32,
        h as i32,
        Some(screen_dc),
        src_x,
        src_y,
        SRCCOPY,
    );

    let result = if blt_res.is_ok() {
        let px_count = (w as usize) * (h as usize);
        let src = std::slice::from_raw_parts(bits_ptr.cast::<u8>(), px_count * 4);
        let mut bgra = src.to_vec();
        // GDI BitBlt from an opaque desktop DC leaves the high byte as 0; normalize to opaque
        // premultiplied alpha (0xFF) so consumers see valid bgra8-premul pixels.
        let (chunks, _) = bgra.as_chunks_mut::<4>();
        for px in chunks {
            px[3] = 255;
        }
        Ok(bgra)
    } else {
        Err("BitBlt failed".into())
    };

    let _ = SelectObject(mem_dc, old_obj);
    let _ = DeleteObject(hbmp.into());
    let _ = DeleteDC(mem_dc);
    let _ = ReleaseDC(None, screen_dc);
    result
}

unsafe fn capture_gdi_rgb(src_x: i32, src_y: i32, w: u32, h: u32) -> Result<Vec<u8>, String> {
    let bgra = capture_gdi_bgra(src_x, src_y, w, h)?;
    Ok(bgra_to_rgb(&bgra))
}

/// Real Win32 [`InputProvider`] using `SendInput` (requires `foreground_allowed`).
pub struct Win32InputProvider;

impl InputProvider for Win32InputProvider {
    fn name(&self) -> &'static str {
        "win32-sendinput"
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn trusted(&self) -> Option<bool> {
        Some(true)
    }

    fn act(&self, a: &Action) -> Result<Delivery, RpcError> {
        if !a.foreground_allowed {
            return Err(foreground_required());
        }
        let hwnd_raw = a
            .window_id
            .parse::<usize>()
            .map_err(|_| RpcError::new(ErrorCode::BadRequest, "input.act", "invalid window id"))?;
        let hwnd = HWND(hwnd_raw as *mut c_void);
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return Err(RpcError::new(
                ErrorCode::StaleTarget,
                "input.act",
                "window no longer exists",
            )
            .reason("windowClosed"));
        }
        let mut rect = RECT::default();
        unsafe {
            GetWindowRect(hwnd, &mut rect).map_err(|_| {
                RpcError::new(ErrorCode::Internal, "input.act", "GetWindowRect failed")
            })?;
        }

        let _ = unsafe { SetForegroundWindow(hwnd) };
        match a.op.as_str() {
            "click" => {
                let p = a.point.ok_or_else(|| {
                    RpcError::new(ErrorCode::BadRequest, "input.act", "click requires point")
                })?;
                let (sx, sy) = window_to_screen(&rect, p)?;
                send_mouse_move(sx, sy)?;
                let (down, up) = match a.button.as_str() {
                    "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
                    _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
                };
                for _ in 0..a.count.max(1) {
                    send_mouse_flags(down | up)?;
                }
            }
            "drag" => {
                let from = a.point.ok_or_else(|| {
                    RpcError::new(ErrorCode::BadRequest, "input.act", "drag requires point")
                })?;
                let to = a.to.ok_or_else(|| {
                    RpcError::new(ErrorCode::BadRequest, "input.act", "drag requires to")
                })?;
                let (x0, y0) = window_to_screen(&rect, from)?;
                let (x1, y1) = window_to_screen(&rect, to)?;
                send_mouse_move(x0, y0)?;
                send_mouse_flags(MOUSEEVENTF_LEFTDOWN)?;
                send_mouse_move(x1, y1)?;
                send_mouse_flags(MOUSEEVENTF_LEFTUP)?;
            }
            "scroll" => {
                if let Some(p) = a.point {
                    let (sx, sy) = window_to_screen(&rect, p)?;
                    send_mouse_move(sx, sy)?;
                }
                let wheel = (-a.delta[1].round() as i32) * 120;
                if wheel != 0 {
                    send_wheel(wheel)?;
                }
            }
            "type" => {
                let text = a.text.as_deref().ok_or_else(|| {
                    RpcError::new(ErrorCode::BadRequest, "input.act", "type requires text")
                })?;
                if text.chars().count() > MAX_INPUT_TEXT {
                    return Err(RpcError::new(
                        ErrorCode::BadRequest,
                        "input.act",
                        "text too long",
                    ));
                }
                send_unicode_text(text)?;
            }
            "key" => {
                let key = a.key.as_deref().ok_or_else(|| {
                    RpcError::new(ErrorCode::BadRequest, "input.act", "key requires key")
                })?;
                let vk = map_vk(key).ok_or_else(|| {
                    RpcError::new(
                        ErrorCode::Unsupported,
                        "input.act",
                        format!("unsupported key: {key}"),
                    )
                })?;
                let mods: Vec<VIRTUAL_KEY> = a
                    .modifiers
                    .iter()
                    .filter_map(|m| match m.as_str() {
                        "ctrl" | "cmd" => Some(VK_CONTROL),
                        "shift" => Some(VK_SHIFT),
                        "alt" => Some(VK_MENU),
                        _ => None,
                    })
                    .collect();
                send_key_combo(&mods, vk)?;
            }
            other => {
                return Err(RpcError::new(
                    ErrorCode::Unsupported,
                    "input.act",
                    format!("win32-sendinput does not support op {other}"),
                ));
            }
        }

        Ok(Delivery {
            mode: "foreground".into(),
            effect: "unverifiable".into(),
        })
    }
}

fn window_to_screen(rect: &RECT, pt: [f64; 2]) -> Result<(i32, i32), RpcError> {
    let w = (rect.right - rect.left) as f64;
    let h = (rect.bottom - rect.top) as f64;
    if pt[0] < 0.0 || pt[1] < 0.0 || pt[0] > w || pt[1] > h {
        return Err(outside_window());
    }
    Ok((
        rect.left + pt[0].round() as i32,
        rect.top + pt[1].round() as i32,
    ))
}

fn send_mouse_move(sx: i32, sy: i32) -> Result<(), RpcError> {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
    let dx = (((sx - vx) as f64 * 65535.0) / vw as f64).round() as i32;
    let dy = (((sy - vy) as f64 * 65535.0) / vh as f64).round() as i32;
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    dispatch_inputs(&[inp])
}

fn send_mouse_flags(
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
) -> Result<(), RpcError> {
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    dispatch_inputs(&[inp])
}

fn send_wheel(delta: i32) -> Result<(), RpcError> {
    let inp = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    dispatch_inputs(&[inp])
}

fn send_unicode_text(text: &str) -> Result<(), RpcError> {
    let mut inputs = Vec::with_capacity(text.len() * 2);
    for unit in text.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    if inputs.is_empty() {
        return Ok(());
    }
    dispatch_inputs(&inputs)
}

fn send_key_combo(mods: &[VIRTUAL_KEY], vk: VIRTUAL_KEY) -> Result<(), RpcError> {
    let mut inputs = Vec::with_capacity(mods.len() * 2 + 2);
    for &m in mods {
        inputs.push(key_input(m, false));
    }
    inputs.push(key_input(vk, false));
    inputs.push(key_input(vk, true));
    for &m in mods.iter().rev() {
        inputs.push(key_input(m, true));
    }
    dispatch_inputs(&inputs)
}

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn map_vk(name: &str) -> Option<VIRTUAL_KEY> {
    match name.to_ascii_lowercase().as_str() {
        "return" | "enter" => Some(VK_RETURN),
        "tab" => Some(VK_TAB),
        "space" => Some(VK_SPACE),
        "escape" | "esc" => Some(VK_ESCAPE),
        "backspace" => Some(VK_BACK),
        "delete" => Some(VK_DELETE),
        "up" => Some(VK_UP),
        "down" => Some(VK_DOWN),
        "left" => Some(VK_LEFT),
        "right" => Some(VK_RIGHT),
        "home" => Some(VK_HOME),
        "end" => Some(VK_END),
        "pageup" => Some(VK_PRIOR),
        "pagedown" => Some(VK_NEXT),
        s if s.len() == 1 => {
            let ch = s.as_bytes()[0];
            if ch.is_ascii_alphanumeric() {
                Some(VIRTUAL_KEY(ch.to_ascii_uppercase() as u16))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn dispatch_inputs(inputs: &[INPUT]) -> Result<(), RpcError> {
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(RpcError::new(
            ErrorCode::Internal,
            "input.act",
            "SendInput did not inject all events",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::display::{Region, decode_stored_png, resolve_region};

    #[test]
    fn win32_window_provider_lists_windows_without_prompt() {
        let p = Win32WindowProvider;
        assert_eq!(p.name(), "win32");
        assert!(!p.is_simulated());
        let wins = p.windows().expect("EnumWindows should succeed");
        for w in &wins {
            assert!(!w.id.is_empty());
            assert!(w.frame[2] > 0.0 && w.frame[3] > 0.0);
        }
    }

    #[test]
    fn win32_display_provider_lists_displays_and_captures_png() {
        let p = Win32DisplayProvider;
        assert_eq!(p.name(), "win32-gdi");
        assert!(!p.is_simulated());
        assert_eq!(p.screen_recording(), Some(true));
        let disps = p.displays().expect("EnumDisplayMonitors should succeed");
        assert!(!disps.is_empty(), "expected at least one display");
        let d = &disps[0];
        let region = resolve_region(
            d,
            Some((
                0,
                0,
                16.min(d.pixel_size[0] as i64),
                16.min(d.pixel_size[1] as i64),
            )),
        )
        .expect("small top-left region must resolve");
        let shot = p
            .capture(d, region, Format::Png, 1 << 20)
            .expect("GDI BitBlt PNG capture should succeed");
        let (w, h, rgb) = decode_stored_png(&shot.bytes).expect("captured PNG must decode");
        assert_eq!((w, h), (region.w, region.h));
        assert_eq!(rgb.len(), (w as usize) * (h as usize) * 3);
        let err = p
            .capture(
                d,
                Region {
                    x: 0,
                    y: 0,
                    w: 4,
                    h: 4,
                },
                Format::Jpeg,
                1 << 20,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
    }

    #[test]
    fn win32_display_provider_snapshots_bgra8_and_png_and_enforces_bounds() {
        let p = Win32DisplayProvider;
        let disps = p.displays().expect("EnumDisplayMonitors should succeed");
        let d = &disps[0];
        let region = resolve_region(
            d,
            Some((
                0,
                0,
                64.min(d.pixel_size[0] as i64),
                48.min(d.pixel_size[1] as i64),
            )),
        )
        .expect("small region must resolve");

        // 1) Raw 32-bit premultiplied BGRA8 capture
        let bgra = p
            .snapshot(d, region, SnapshotEncoding::Bgra8Premul)
            .expect("bgra8-premul snapshot should succeed");
        assert_eq!((bgra.width, bgra.height), (region.w, region.h));
        assert_eq!(bgra.stride, region.w * 4);
        assert_eq!(bgra.bytes.len(), (region.w * region.h * 4) as usize);
        assert_eq!(bgra.color_space, "sRGB");
        assert!(bgra.captured_at_monotonic_ns > 0);
        let (chunks, _) = bgra.bytes.as_chunks::<4>();
        assert!(
            chunks.iter().all(|px| px[3] == 255),
            "all BGRA pixels must carry opaque alpha=255"
        );

        // 2) Lossless PNG snapshot capture
        let png = p
            .snapshot(d, region, SnapshotEncoding::Png)
            .expect("png snapshot should succeed");
        let (w, h, rgb) = decode_stored_png(&png.bytes).expect("snapshot PNG must decode");
        assert_eq!((w, h), (region.w, region.h));
        assert_eq!(rgb.len(), (w as usize) * (h as usize) * 3);

        // 3) Exact un-clamped region bounds refusal
        let oob = p
            .snapshot(
                d,
                Region {
                    x: d.pixel_size[0].saturating_sub(4),
                    y: 0,
                    w: 8,
                    h: 4,
                },
                SnapshotEncoding::Bgra8Premul,
            )
            .unwrap_err();
        assert_eq!(oob.code, ErrorCode::BadRequest);
        assert_eq!(oob.reason.as_deref(), Some("regionOutsideDisplay"));

        // 4) MAX_SNAPSHOT_BYTES refusal before DIB allocation
        let huge_disp = DisplayInfo {
            id: "huge".into(),
            frame: [0.0, 0.0, 8192.0, 6000.0],
            pixel_size: [8192, 6000],
            scale: 1.0,
            primary: false,
        };
        let over = p
            .snapshot(
                &huge_disp,
                Region {
                    x: 0,
                    y: 0,
                    w: 8192,
                    h: 6000,
                },
                SnapshotEncoding::Bgra8Premul,
            )
            .unwrap_err();
        assert_eq!(over.code, ErrorCode::ResourceLimit);
        assert_eq!(over.reason.as_deref(), Some("maxBytesExceeded"));
    }

    #[test]
    fn win32_input_provider_refuses_without_foreground_allowed() {
        let p = Win32InputProvider;
        assert_eq!(p.name(), "win32-sendinput");
        assert!(!p.is_simulated());
        assert_eq!(p.trusted(), Some(true));
        let err = p
            .act(&Action {
                op: "click".into(),
                window_id: "0".into(),
                element: None,
                point: Some([1.0, 1.0]),
                to: None,
                button: "left".into(),
                count: 1,
                text: None,
                key: None,
                modifiers: vec![],
                delta: [0.0, 0.0],
                value: None,
                foreground_allowed: false,
                foreground: false,
            })
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotAuthorized);
        assert_eq!(err.reason.as_deref(), Some("foregroundRequired"));
    }
}

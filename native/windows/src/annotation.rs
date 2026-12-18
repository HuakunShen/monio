//! Real Win32 screen annotation overlay (`annotation` feature / `screen.annotate`).
//!
//! Runs a dedicated background HWND message thread hosting a top-most, non-activating,
//! click-through layered window (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE |
//! WS_EX_TOPMOST | WS_EX_TOOLWINDOW`) rendered via a 32-bit premultiplied BGRA DIB and
//! `UpdateLayeredWindow`.
#![allow(unsafe_op_in_unsafe_fn, clippy::result_large_err)]

#[cfg(test)]
mod common_tests {
    #[test]
    fn feature_is_built() {}
}

#[cfg(windows)]
mod win_impl {
    use monio_native_core::annotation::{
        AnnotationAnchor, AnnotationDrawCommand, AnnotationGeometry, AnnotationProvider,
        AnnotationReceipt, AnnotationShapeKind, AnnotationStyle, MAX_LASER_HZ,
    };
    use monio_native_core::error::{ErrorCode, RpcError};
    use std::collections::HashMap;
    use std::ffi::{OsStr, c_void};
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{
        BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
        EnumDisplayMonitors, GetDC, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
        ReleaseDC, SelectObject,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GWLP_USERDATA, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HTTRANSPARENT,
        HWND_TOPMOST, KillTimer, MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage,
        RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SendMessageW, SetTimer, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA, UnregisterClassW,
        UpdateLayeredWindow, WM_APP, WM_DESTROY, WM_MOUSEACTIVATE, WM_NCCREATE, WM_NCDESTROY,
        WM_NCHITTEST, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    use windows::core::PCWSTR;

    const WM_APP_REDRAW: u32 = WM_APP + 1;
    const WM_APP_QUIT: u32 = WM_APP + 2;
    const TTL_TIMER_ID: usize = 1;

    static CLASS_SEQ: AtomicU64 = AtomicU64::new(1);

    #[derive(Clone)]
    struct ActiveMark {
        cmd: AnnotationDrawCommand,
        expires_at: Option<Instant>,
        updated_at: Instant,
    }

    #[derive(Default)]
    struct OverlayState {
        marks: HashMap<(String, String, String), ActiveMark>,
        render_count: u64,
        last_non_transparent_pixels: usize,
    }

    impl OverlayState {
        fn prune_expired(&mut self, now: Instant) -> bool {
            let before = self.marks.len();
            self.marks
                .retain(|_, v| v.expires_at.is_none_or(|deadline| deadline > now));
            self.marks.len() != before
        }

        fn next_expiry(&self) -> Option<Instant> {
            self.marks.values().filter_map(|m| m.expires_at).min()
        }
    }

    struct OverlayThread {
        hwnd_raw: isize,
        join: Option<JoinHandle<()>>,
    }

    struct OverlayWindowCtx {
        state: Arc<Mutex<OverlayState>>,
        origin_x: i32,
        origin_y: i32,
        width: u32,
        height: u32,
    }

    /// Real Win32 layered-window [`AnnotationProvider`] with software premultiplied BGRA8
    /// rendering, true click-through pass-through, zero focus steal, and TTL timer expiry.
    pub struct Win32AnnotationProvider {
        state: Arc<Mutex<OverlayState>>,
        thread: Mutex<Option<OverlayThread>>,
    }

    impl Default for Win32AnnotationProvider {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Win32AnnotationProvider {
        pub fn new() -> Self {
            Self {
                state: Arc::new(Mutex::new(OverlayState::default())),
                thread: Mutex::new(None),
            }
        }

        fn ensure_thread(&self) -> Result<isize, RpcError> {
            let mut guard = self.thread.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(ref rt) = *guard {
                return Ok(rt.hwnd_raw);
            }
            let (tx, rx) = mpsc::sync_channel::<Result<isize, String>>(1);
            let state = self.state.clone();
            let handle = std::thread::Builder::new()
                .name("monio-win32-annotation".into())
                .spawn(move || run_overlay_thread(state, tx))
                .map_err(|e| {
                    RpcError::new(
                        ErrorCode::Internal,
                        "annotation",
                        format!("failed to spawn Win32 annotation thread: {e}"),
                    )
                    .reason("backendUnavailable")
                })?;

            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(hwnd_raw)) => {
                    *guard = Some(OverlayThread {
                        hwnd_raw,
                        join: Some(handle),
                    });
                    Ok(hwnd_raw)
                }
                Ok(Err(msg)) => {
                    let _ = handle.join();
                    Err(RpcError::new(ErrorCode::Unsupported, "annotation", msg)
                        .reason("backendUnavailable"))
                }
                Err(_) => Err(RpcError::new(
                    ErrorCode::Internal,
                    "annotation",
                    "timed out starting Win32 annotation overlay window",
                )
                .reason("backendUnavailable")),
            }
        }

        fn sync_redraw(&self, create_if_missing: bool) -> Result<(), RpcError> {
            let hwnd_raw = if create_if_missing {
                self.ensure_thread()?
            } else {
                let guard = self.thread.lock().unwrap_or_else(|p| p.into_inner());
                match *guard {
                    Some(ref rt) => rt.hwnd_raw,
                    None => return Ok(()),
                }
            };
            unsafe {
                let hwnd = HWND(hwnd_raw as *mut c_void);
                let _ = SendMessageW(hwnd, WM_APP_REDRAW, Some(WPARAM(0)), Some(LPARAM(0)));
            }
            Ok(())
        }

        #[cfg(test)]
        pub(crate) fn active_count(&self) -> usize {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.prune_expired(Instant::now());
            st.marks.len()
        }

        #[cfg(test)]
        pub(crate) fn hwnd_raw(&self) -> Option<isize> {
            self.thread
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
                .map(|t| t.hwnd_raw)
        }

        #[cfg(test)]
        pub(crate) fn last_non_transparent_pixels(&self) -> usize {
            self.state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .last_non_transparent_pixels
        }
    }

    impl Drop for Win32AnnotationProvider {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    impl AnnotationProvider for Win32AnnotationProvider {
        fn name(&self) -> &'static str {
            "win32-layered-overlay"
        }

        fn is_simulated(&self) -> bool {
            false
        }

        fn check_ready(&self) -> Result<(), RpcError> {
            let (w, h) = primary_screen_size();
            if w == 0 || h == 0 {
                return Err(RpcError::new(
                    ErrorCode::Unsupported,
                    "annotation",
                    "no interactive Win32 desktop available for annotation overlay",
                )
                .reason("backendUnavailable"));
            }
            Ok(())
        }

        fn draw(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError> {
            let now = Instant::now();
            {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.prune_expired(now);
                let key = (
                    cmd.session_id.clone(),
                    cmd.layer_id.clone(),
                    cmd.annotation_id.clone(),
                );
                st.marks.insert(
                    key,
                    ActiveMark {
                        cmd: cmd.clone(),
                        expires_at: cmd.ttl_ms.map(|ms| now + Duration::from_millis(ms)),
                        updated_at: now,
                    },
                );
            }
            self.sync_redraw(true)?;
            Ok(AnnotationReceipt {
                annotation_id: cmd.annotation_id.clone(),
                layer_id: cmd.layer_id.clone(),
                revision: cmd.revision,
                expires_at_ms: cmd.ttl_ms,
                delivery_state: "rendered".into(),
                provider: self.name().into(),
                simulated: false,
            })
        }

        fn update(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError> {
            let now = Instant::now();
            {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.prune_expired(now);
                let key = (
                    cmd.session_id.clone(),
                    cmd.layer_id.clone(),
                    cmd.annotation_id.clone(),
                );
                if let Some(prev) = st.marks.get(&key) {
                    if prev.cmd.revision >= cmd.revision {
                        return Err(RpcError::new(
                            ErrorCode::Conflict,
                            "annotation.update",
                            "stale annotation revision",
                        )
                        .reason("staleRevision"));
                    }
                    if cmd.shape == AnnotationShapeKind::Laser {
                        let min_dt = Duration::from_micros(1_000_000 / MAX_LASER_HZ);
                        if now.saturating_duration_since(prev.updated_at) < min_dt {
                            return Err(RpcError::new(
                                ErrorCode::ResourceLimit,
                                "annotation.pointer",
                                format!("laser update rate exceeds {MAX_LASER_HZ} Hz"),
                            ));
                        }
                    }
                }
                st.marks.insert(
                    key,
                    ActiveMark {
                        cmd: cmd.clone(),
                        expires_at: cmd.ttl_ms.map(|ms| now + Duration::from_millis(ms)),
                        updated_at: now,
                    },
                );
            }
            self.sync_redraw(true)?;
            Ok(AnnotationReceipt {
                annotation_id: cmd.annotation_id.clone(),
                layer_id: cmd.layer_id.clone(),
                revision: cmd.revision,
                expires_at_ms: cmd.ttl_ms,
                delivery_state: "rendered".into(),
                provider: self.name().into(),
                simulated: false,
            })
        }

        fn remove(
            &self,
            session_id: &str,
            layer_id: &str,
            annotation_id: &str,
        ) -> Result<bool, RpcError> {
            let removed = {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.prune_expired(Instant::now());
                st.marks
                    .remove(&(
                        session_id.to_string(),
                        layer_id.to_string(),
                        annotation_id.to_string(),
                    ))
                    .is_some()
            };
            if removed {
                let _ = self.sync_redraw(false);
            }
            Ok(removed)
        }

        fn clear(&self, session_id: &str, layer_id: Option<&str>) -> Result<usize, RpcError> {
            let cleared = {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.prune_expired(Instant::now());
                let before = st.marks.len();
                st.marks.retain(|(s, l, _), _| {
                    !(s == session_id && layer_id.is_none_or(|target| l == target))
                });
                before - st.marks.len()
            };
            if cleared > 0 {
                let _ = self.sync_redraw(false);
            }
            Ok(cleared)
        }

        fn session_ended(&self, session_id: &str) {
            let changed = {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let before = st.marks.len();
                st.marks.retain(|(s, _, _), _| s != session_id);
                st.marks.len() != before
            };
            if changed {
                let _ = self.sync_redraw(false);
            }
        }

        fn shutdown(&self) {
            {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.marks.clear();
            }
            let rt = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(mut rt) = rt {
                unsafe {
                    let hwnd = HWND(rt.hwnd_raw as *mut c_void);
                    let _ = PostMessageW(Some(hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0));
                }
                if let Some(j) = rt.join.take() {
                    let _ = j.join();
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn primary_screen_size() -> (u32, u32) {
        let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        (w.max(0) as u32, h.max(0) as u32)
    }

    fn display_rect_by_id(display_id: &str) -> Option<RECT> {
        struct Query<'a> {
            target: &'a str,
            found: Option<RECT>,
        }
        unsafe extern "system" fn proc(
            hmon: HMONITOR,
            _hdc: HDC,
            _rect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            let q = &mut *(lparam.0 as *mut Query<'_>);
            if format!("{}", hmon.0 as usize) == q.target {
                let mut mi = MONITORINFOEXW::default();
                mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
                if GetMonitorInfoW(hmon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO)
                    .as_bool()
                {
                    q.found = Some(mi.monitorInfo.rcMonitor);
                    return BOOL(0);
                }
            }
            BOOL(1)
        }
        let mut q = Query {
            target: display_id,
            found: None,
        };
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(proc),
                LPARAM(&mut q as *mut Query<'_> as isize),
            );
        }
        q.found
    }

    fn run_overlay_thread(
        state: Arc<Mutex<OverlayState>>,
        ready: mpsc::SyncSender<Result<isize, String>>,
    ) {
        let (w, h) = primary_screen_size();
        if w == 0 || h == 0 {
            let _ = ready.send(Err("primary screen dimensions are zero".into()));
            return;
        }
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
        let class_name = format!(
            "MonioWin32AnnotationOverlay_{}_{}",
            std::process::id(),
            CLASS_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let w_class = wide(&class_name);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinst,
            lpszClassName: PCWSTR(w_class.as_ptr()),
            ..Default::default()
        };
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            let _ = ready.send(Err("RegisterClassExW failed".into()));
            return;
        }

        let ctx = Box::new(OverlayWindowCtx {
            state,
            origin_x: 0,
            origin_y: 0,
            width: w,
            height: h,
        });
        let ctx_ptr = Box::into_raw(ctx);

        let ex_style =
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(w_class.as_ptr()),
                PCWSTR(w_class.as_ptr()),
                WS_POPUP,
                0,
                0,
                w as i32,
                h as i32,
                None,
                None,
                Some(hinst),
                Some(ctx_ptr.cast()),
            )
        };
        let hwnd = match hwnd {
            Ok(h) if !h.0.is_null() => h,
            _ => {
                unsafe {
                    drop(Box::from_raw(ctx_ptr));
                    let _ = UnregisterClassW(PCWSTR(w_class.as_ptr()), Some(hinst));
                }
                let _ = ready.send(Err("CreateWindowExW failed".into()));
                return;
            }
        };

        let _ = ready.send(Ok(hwnd.0 as isize));

        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnregisterClassW(PCWSTR(w_class.as_ptr()), Some(hinst));
        }
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_NCCREATE => {
                let cs = &*(lparam.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_APP_REDRAW => {
                if let Some(ctx) = get_ctx(hwnd) {
                    redraw_and_schedule(hwnd, ctx);
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TTL_TIMER_ID
                    && let Some(ctx) = get_ctx(hwnd)
                {
                    redraw_and_schedule(hwnd, ctx);
                }
                LRESULT(0)
            }
            WM_APP_QUIT => {
                let _ = KillTimer(Some(hwnd), TTL_TIMER_ID);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), TTL_TIMER_ID);
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowCtx;
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn get_ctx<'a>(hwnd: HWND) -> Option<&'a mut OverlayWindowCtx> {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWindowCtx;
        ptr.as_mut()
    }

    unsafe fn redraw_and_schedule(hwnd: HWND, ctx: &mut OverlayWindowCtx) {
        let now = Instant::now();
        let (commands, next_expiry) = {
            let mut st = ctx.state.lock().unwrap_or_else(|p| p.into_inner());
            st.prune_expired(now);
            let mut cmds: Vec<AnnotationDrawCommand> =
                st.marks.values().map(|m| m.cmd.clone()).collect();
            cmds.sort_by(|a, b| a.annotation_id.cmp(&b.annotation_id));
            (cmds, st.next_expiry())
        };

        if let Some(deadline) = next_expiry {
            let ms = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(15, u32::MAX as u128) as u32;
            let _ = SetTimer(Some(hwnd), TTL_TIMER_ID, ms, None);
        } else {
            let _ = KillTimer(Some(hwnd), TTL_TIMER_ID);
        }

        if commands.is_empty() {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let mut st = ctx.state.lock().unwrap_or_else(|p| p.into_inner());
            st.render_count += 1;
            st.last_non_transparent_pixels = 0;
            return;
        }

        // Resolve target monitor bounds from the first display-anchored command if present,
        // otherwise stay on the primary display.
        let mut target_rect = RECT {
            left: 0,
            top: 0,
            right: ctx.width as i32,
            bottom: ctx.height as i32,
        };
        if let Some(AnnotationAnchor::Display { display_id }) =
            commands.iter().find_map(|c| c.anchor.as_ref())
            && let Some(r) = display_rect_by_id(display_id)
            && r.right > r.left
            && r.bottom > r.top
        {
            target_rect = r;
        }
        ctx.origin_x = target_rect.left;
        ctx.origin_y = target_rect.top;
        ctx.width = (target_rect.right - target_rect.left).max(1) as u32;
        ctx.height = (target_rect.bottom - target_rect.top).max(1) as u32;

        let non_transparent = commit_layered_surface(hwnd, ctx, &commands);
        let mut st = ctx.state.lock().unwrap_or_else(|p| p.into_inner());
        st.render_count += 1;
        st.last_non_transparent_pixels = non_transparent;
    }

    unsafe fn commit_layered_surface(
        hwnd: HWND,
        ctx: &OverlayWindowCtx,
        commands: &[AnnotationDrawCommand],
    ) -> usize {
        let w = ctx.width;
        let h = ctx.height;
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return 0;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return 0;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down premultiplied BGRA8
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
                return 0;
            }
        };

        let pixel_bytes = (w as usize) * (h as usize) * 4;
        let pixels = std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), pixel_bytes);
        pixels.fill(0);

        let mut canvas = Canvas {
            w,
            h,
            pixels,
            non_transparent: 0,
        };
        for cmd in commands {
            canvas.draw_command(cmd);
        }
        let drawn = canvas.non_transparent;

        let old_obj = SelectObject(mem_dc, hbmp.into());
        let pt_dst = POINT {
            x: ctx.origin_x,
            y: ctx.origin_y,
        };
        let size = SIZE {
            cx: w as i32,
            cy: h as i32,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            Some(screen_dc),
            Some(&pt_dst),
            Some(&size),
            Some(mem_dc),
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            ctx.origin_x,
            ctx.origin_y,
            w as i32,
            h as i32,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );

        let _ = SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(hbmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        drawn
    }

    // ---- 32-bit premultiplied BGRA8 software rasterizer ----

    #[derive(Clone, Copy)]
    struct Rgba {
        r: f64,
        g: f64,
        b: f64,
        a: f64,
    }

    fn parse_style_color(style: &AnnotationStyle) -> Rgba {
        let hex = style.color.strip_prefix('#').unwrap_or("FF453A");
        let byte = |i: usize| -> f64 {
            u8::from_str_radix(hex.get(i..i + 2).unwrap_or("FF"), 16).unwrap_or(255) as f64 / 255.0
        };
        let r = byte(0);
        let g = byte(2);
        let b = byte(4);
        let hex_a = if hex.len() == 8 { byte(6) } else { 1.0 };
        let a = (hex_a * style.opacity).clamp(0.0, 1.0);
        Rgba { r, g, b, a }
    }

    struct Canvas<'a> {
        w: u32,
        h: u32,
        pixels: &'a mut [u8],
        non_transparent: usize,
    }

    impl Canvas<'_> {
        #[inline]
        fn blend_pixel(&mut self, x: i32, y: i32, color: Rgba, coverage: f64) {
            if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
                return;
            }
            let sa = (color.a * coverage).clamp(0.0, 1.0);
            if sa <= 1e-4 {
                return;
            }
            let idx = ((y as usize) * (self.w as usize) + (x as usize)) * 4;
            let dst_b = self.pixels[idx] as f64 / 255.0;
            let dst_g = self.pixels[idx + 1] as f64 / 255.0;
            let dst_r = self.pixels[idx + 2] as f64 / 255.0;
            let dst_a = self.pixels[idx + 3] as f64 / 255.0;
            let was_zero = self.pixels[idx + 3] == 0;

            let inv = 1.0 - sa;
            let out_b = color.b * sa + dst_b * inv;
            let out_g = color.g * sa + dst_g * inv;
            let out_r = color.r * sa + dst_r * inv;
            let out_a = sa + dst_a * inv;

            self.pixels[idx] = (out_b.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.pixels[idx + 1] = (out_g.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.pixels[idx + 2] = (out_r.clamp(0.0, 1.0) * 255.0).round() as u8;
            self.pixels[idx + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
            if was_zero && self.pixels[idx + 3] > 0 {
                self.non_transparent += 1;
            }
        }

        fn draw_command(&mut self, cmd: &AnnotationDrawCommand) {
            let color = parse_style_color(&cmd.style);
            let stroke = cmd.style.stroke_pt.max(1.0);
            let wf = self.w as f64;
            let hf = self.h as f64;

            match (&cmd.shape, &cmd.geometry) {
                (AnnotationShapeKind::Rectangle, AnnotationGeometry::Rect { x, y, w, h }) => {
                    self.stroke_rect(x * wf, y * hf, w * wf, h * hf, stroke, color);
                }
                (AnnotationShapeKind::Ellipse, AnnotationGeometry::Rect { x, y, w, h }) => {
                    self.stroke_ellipse(x * wf, y * hf, w * wf, h * hf, stroke, color);
                }
                (
                    AnnotationShapeKind::Line | AnnotationShapeKind::Underline,
                    AnnotationGeometry::Segment { x1, y1, x2, y2 },
                ) => {
                    self.stroke_segment(x1 * wf, y1 * hf, x2 * wf, y2 * hf, stroke, color);
                }
                (AnnotationShapeKind::Arrow, AnnotationGeometry::Segment { x1, y1, x2, y2 }) => {
                    let (px1, py1, px2, py2) = (x1 * wf, y1 * hf, x2 * wf, y2 * hf);
                    self.stroke_segment(px1, py1, px2, py2, stroke, color);
                    let shaft = (py2 - py1).atan2(px2 - px1);
                    let wing_len = (stroke * 4.0).max(12.0);
                    let spread = 0.45f64;
                    for angle in [
                        shaft + std::f64::consts::PI - spread,
                        shaft + std::f64::consts::PI + spread,
                    ] {
                        self.stroke_segment(
                            px2,
                            py2,
                            px2 + wing_len * angle.cos(),
                            py2 + wing_len * angle.sin(),
                            stroke,
                            color,
                        );
                    }
                }
                (AnnotationShapeKind::Freehand, AnnotationGeometry::Points { points }) => {
                    for win in points.windows(2) {
                        let [ax, ay] = win[0];
                        let [bx, by] = win[1];
                        self.stroke_segment(ax * wf, ay * hf, bx * wf, by * hf, stroke, color);
                    }
                }
                (AnnotationShapeKind::Laser, AnnotationGeometry::Point { x, y }) => {
                    self.draw_laser(x * wf, y * hf, stroke, color);
                }
                _ => {}
            }
        }

        fn stroke_rect(&mut self, x: f64, y: f64, w: f64, h: f64, stroke: f64, color: Rgba) {
            let half = stroke * 0.5;
            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            let hx = w * 0.5;
            let hy = h * 0.5;
            let min_x = ((x - half - 2.0).floor() as i32).max(0);
            let max_x = ((x + w + half + 2.0).ceil() as i32).min(self.w as i32 - 1);
            let min_y = ((y - half - 2.0).floor() as i32).max(0);
            let max_y = ((y + h + half + 2.0).ceil() as i32).min(self.h as i32 - 1);

            for py in min_y..=max_y {
                let dy = (py as f64 + 0.5 - cy).abs() - hy;
                for px in min_x..=max_x {
                    let dx = (px as f64 + 0.5 - cx).abs() - hx;
                    let outside = dx.max(0.0).hypot(dy.max(0.0));
                    let inside = dx.max(dy).min(0.0);
                    let sdf = (outside + inside).abs();
                    let cov = (half + 0.5 - sdf).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.blend_pixel(px, py, color, cov);
                    }
                }
            }
        }

        fn stroke_ellipse(&mut self, x: f64, y: f64, w: f64, h: f64, stroke: f64, color: Rgba) {
            let rx = (w * 0.5).max(0.5);
            let ry = (h * 0.5).max(0.5);
            let cx = x + rx;
            let cy = y + ry;
            let half = stroke * 0.5;
            let min_x = ((x - half - 2.0).floor() as i32).max(0);
            let max_x = ((x + w + half + 2.0).ceil() as i32).min(self.w as i32 - 1);
            let min_y = ((y - half - 2.0).floor() as i32).max(0);
            let max_y = ((y + h + half + 2.0).ceil() as i32).min(self.h as i32 - 1);

            for py in min_y..=max_y {
                let dy = py as f64 + 0.5 - cy;
                let ny = dy / ry;
                for px in min_x..=max_x {
                    let dx = px as f64 + 0.5 - cx;
                    let nx = dx / rx;
                    let k0 = nx.hypot(ny);
                    if k0 <= 1e-6 {
                        continue;
                    }
                    let k1 = (nx / rx).hypot(ny / ry);
                    let dist = (k0 * (k0 - 1.0) / k1.max(1e-6)).abs();
                    let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.blend_pixel(px, py, color, cov);
                    }
                }
            }
        }

        fn stroke_segment(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, stroke: f64, color: Rgba) {
            let half = stroke * 0.5;
            let min_x = ((x1.min(x2) - half - 2.0).floor() as i32).max(0);
            let max_x = ((x1.max(x2) + half + 2.0).ceil() as i32).min(self.w as i32 - 1);
            let min_y = ((y1.min(y2) - half - 2.0).floor() as i32).max(0);
            let max_y = ((y1.max(y2) + half + 2.0).ceil() as i32).min(self.h as i32 - 1);
            let vx = x2 - x1;
            let vy = y2 - y1;
            let len_sq = vx * vx + vy * vy;

            for py in min_y..=max_y {
                let fy = py as f64 + 0.5;
                for px in min_x..=max_x {
                    let fx = px as f64 + 0.5;
                    let t = if len_sq <= 1e-9 {
                        0.0
                    } else {
                        (((fx - x1) * vx + (fy - y1) * vy) / len_sq).clamp(0.0, 1.0)
                    };
                    let proj_x = x1 + t * vx;
                    let proj_y = y1 + t * vy;
                    let dist = (fx - proj_x).hypot(fy - proj_y);
                    let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.blend_pixel(px, py, color, cov);
                    }
                }
            }
        }

        fn draw_laser(&mut self, cx: f64, cy: f64, stroke: f64, color: Rgba) {
            let core_r = (stroke * 2.0).max(6.0);
            let halo_r = core_r * 2.2;
            let min_x = ((cx - halo_r - 2.0).floor() as i32).max(0);
            let max_x = ((cx + halo_r + 2.0).ceil() as i32).min(self.w as i32 - 1);
            let min_y = ((cy - halo_r - 2.0).floor() as i32).max(0);
            let max_y = ((cy + halo_r + 2.0).ceil() as i32).min(self.h as i32 - 1);

            for py in min_y..=max_y {
                let dy = py as f64 + 0.5 - cy;
                for px in min_x..=max_x {
                    let dx = px as f64 + 0.5 - cx;
                    let dist = dx.hypot(dy);
                    if dist > halo_r + 1.0 {
                        continue;
                    }
                    let cov = if dist <= core_r {
                        1.0
                    } else {
                        let t = 1.0 - ((dist - core_r) / (halo_r - core_r)).clamp(0.0, 1.0);
                        t * t * 0.65
                    };
                    if cov > 0.0 {
                        self.blend_pixel(px, py, color, cov);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, IsWindow, IsWindowVisible,
            WindowFromPoint,
        };

        fn sample_cmd(
            id: &str,
            session: &str,
            layer: &str,
            rev: u64,
            shape: AnnotationShapeKind,
            geometry: AnnotationGeometry,
            ttl_ms: Option<u64>,
        ) -> AnnotationDrawCommand {
            AnnotationDrawCommand {
                annotation_id: id.into(),
                session_id: session.into(),
                layer_id: layer.into(),
                revision: rev,
                shape,
                geometry,
                style: AnnotationStyle::default(),
                ttl_ms,
                anchor: None,
            }
        }

        #[test]
        fn win32_annotation_renders_all_shapes_click_through_no_focus_steal_and_ttl() {
            let p = Win32AnnotationProvider::new();
            assert_eq!(p.name(), "win32-layered-overlay");
            assert!(!p.is_simulated());
            p.check_ready()
                .expect("interactive desktop should be ready");

            let fg_before = unsafe { GetForegroundWindow() };

            // Draw all supported shapes across two sessions and two layers.
            let shapes = [
                (
                    "rect1",
                    "s1",
                    "plan",
                    AnnotationShapeKind::Rectangle,
                    AnnotationGeometry::Rect {
                        x: 0.1,
                        y: 0.1,
                        w: 0.2,
                        h: 0.2,
                    },
                ),
                (
                    "ell1",
                    "s1",
                    "plan",
                    AnnotationShapeKind::Ellipse,
                    AnnotationGeometry::Rect {
                        x: 0.35,
                        y: 0.15,
                        w: 0.15,
                        h: 0.15,
                    },
                ),
                (
                    "line1",
                    "s1",
                    "keep",
                    AnnotationShapeKind::Line,
                    AnnotationGeometry::Segment {
                        x1: 0.1,
                        y1: 0.5,
                        x2: 0.4,
                        y2: 0.5,
                    },
                ),
                (
                    "arr1",
                    "s2",
                    "plan",
                    AnnotationShapeKind::Arrow,
                    AnnotationGeometry::Segment {
                        x1: 0.5,
                        y1: 0.5,
                        x2: 0.7,
                        y2: 0.65,
                    },
                ),
                (
                    "free1",
                    "s2",
                    "plan",
                    AnnotationShapeKind::Freehand,
                    AnnotationGeometry::Points {
                        points: vec![[0.2, 0.7], [0.25, 0.75], [0.3, 0.72]],
                    },
                ),
                (
                    "laser1",
                    "s2",
                    "laser",
                    AnnotationShapeKind::Laser,
                    AnnotationGeometry::Point { x: 0.6, y: 0.3 },
                ),
            ];

            for (id, sess, layer, shape, geom) in shapes {
                let r = p
                    .draw(&sample_cmd(id, sess, layer, 1, shape, geom, Some(5_000)))
                    .expect("draw should succeed");
                assert_eq!(r.provider, "win32-layered-overlay");
                assert!(!r.simulated);
                assert_eq!(r.delivery_state, "rendered");
            }
            assert_eq!(p.active_count(), 6);
            assert!(
                p.last_non_transparent_pixels() > 100,
                "rendered DIB must contain visible premultiplied pixels"
            );

            // Zero focus steal check.
            let fg_after = unsafe { GetForegroundWindow() };
            assert_eq!(
                fg_before, fg_after,
                "annotation overlay must never steal foreground focus"
            );

            // Verify layered, transparent, non-activating, topmost, toolwindow HWND styles + click-through.
            let hwnd_raw = p.hwnd_raw().expect("overlay HWND must be created");
            let hwnd = HWND(hwnd_raw as *mut c_void);
            unsafe {
                assert!(IsWindow(Some(hwnd)).as_bool());
                assert!(IsWindowVisible(hwnd).as_bool());
                let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                let required = (WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW)
                    .0;
                assert_eq!(
                    ex & required,
                    required,
                    "overlay ex-style 0x{ex:x} missing required flags 0x{required:x}"
                );
                let hit = SendMessageW(hwnd, WM_NCHITTEST, Some(WPARAM(0)), Some(LPARAM(0)));
                assert_eq!(
                    hit.0, HTTRANSPARENT as isize,
                    "WM_NCHITTEST must return HTTRANSPARENT"
                );
                let (sw, sh) = primary_screen_size();
                let under = WindowFromPoint(POINT {
                    x: (sw / 2) as i32,
                    y: (sh / 2) as i32,
                });
                assert_ne!(
                    under, hwnd,
                    "WindowFromPoint must pass right through the transparent overlay"
                );
            }

            // Revision update + stale revision rejection.
            let upd = p
                .update(&sample_cmd(
                    "rect1",
                    "s1",
                    "plan",
                    2,
                    AnnotationShapeKind::Rectangle,
                    AnnotationGeometry::Rect {
                        x: 0.12,
                        y: 0.12,
                        w: 0.22,
                        h: 0.22,
                    },
                    Some(5_000),
                ))
                .expect("revision 2 update should succeed");
            assert_eq!(upd.revision, 2);
            let stale = p
                .update(&sample_cmd(
                    "rect1",
                    "s1",
                    "plan",
                    1,
                    AnnotationShapeKind::Rectangle,
                    AnnotationGeometry::Rect {
                        x: 0.1,
                        y: 0.1,
                        w: 0.2,
                        h: 0.2,
                    },
                    Some(5_000),
                ))
                .unwrap_err();
            assert_eq!(stale.code, ErrorCode::Conflict);
            assert_eq!(stale.reason.as_deref(), Some("staleRevision"));

            // Per-session & per-layer isolation.
            assert!(!p.remove("s2", "plan", "rect1").unwrap());
            assert_eq!(p.clear("s1", Some("plan")).unwrap(), 2);
            assert_eq!(p.active_count(), 4);
            p.session_ended("s1");
            assert_eq!(p.active_count(), 3);
            assert_eq!(p.clear("s2", None).unwrap(), 3);
            assert_eq!(p.active_count(), 0);
            assert!(
                !unsafe { IsWindowVisible(hwnd).as_bool() },
                "empty scene must hide the overlay window"
            );

            // TTL timer auto-expiry hides the window without manual polling.
            p.draw(&sample_cmd(
                "ttl1",
                "s1",
                "ephemeral",
                1,
                AnnotationShapeKind::Laser,
                AnnotationGeometry::Point { x: 0.5, y: 0.5 },
                Some(80),
            ))
            .unwrap();
            assert!(unsafe { IsWindowVisible(hwnd).as_bool() });
            std::thread::sleep(Duration::from_millis(260));
            assert_eq!(p.active_count(), 0, "TTL mark must expire");
            assert!(
                !unsafe { IsWindowVisible(hwnd).as_bool() },
                "WM_TIMER expiry must hide overlay window automatically"
            );

            // Shutdown destroys HWND and joins background thread cleanly.
            p.shutdown();
            assert!(p.hwnd_raw().is_none());
            assert!(
                !unsafe { IsWindow(Some(hwnd)).as_bool() },
                "shutdown must destroy overlay HWND"
            );
        }
    }
}

#[cfg(windows)]
pub use win_impl::Win32AnnotationProvider;

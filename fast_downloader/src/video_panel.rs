//! Native floating panel — IDM idmbrbtn style, ClearType fonts + quality popup.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetStockObject, GetTextExtentPoint32W, InvalidateRect, LineTo, MoveToEx, Polygon,
    RoundRect, SelectObject, SetBkMode, SetTextColor, SetWindowRgn, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE,
    DT_VCENTER, FW_SEMIBOLD, HDC, HGDIOBJ, NULL_BRUSH, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    SRCCOPY, TRANSPARENT,
};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetClientRect, GetMessageW, GetWindowLongPtrW, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TrackPopupMenu,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HMENU, HWND_TOPMOST,
    IDC_HAND, MF_STRING, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, SetCursor, SetForegroundWindow, WM_NULL,
};

const CLASS: &str = "FastDownloaderVideoPanel";
const TIMER_ID: usize = 2;
const WM_APP_APPLY: u32 = 0x8000 + 40;
/// Not re-exported by the windows crate's WindowsAndMessaging module.
const WM_MOUSELEAVE: u32 = 0x02A3;
const PANEL_H: i32 = 36;
const CLOSE_W: i32 = 32;
/// Left accent block holding the download arrow.
const ICON_W: i32 = 36;

// App theme (Master Spec §3.1) as GDI COLORREF (0x00BBGGRR).
#[cfg(windows)]
mod colors {
    use windows::Win32::Foundation::COLORREF;
    pub const SURFACE: COLORREF = COLORREF(0x00261F1C); // #1C1F26
    pub const SURFACE_HOVER: COLORREF = COLORREF(0x00302723); // #232730
    pub const BORDER: COLORREF = COLORREF(0x00352C28); // #282C35
    pub const ACCENT: COLORREF = COLORREF(0x00F6823B); // #3B82F6
    pub const ACCENT_HOVER: COLORREF = COLORREF(0x00EB6325); // #2563EB
    pub const TEXT: COLORREF = COLORREF(0x00F6F4F3); // #F3F4F6
    pub const MUTED: COLORREF = COLORREF(0x00AFA39C); // #9CA3AF
    pub const DANGER: COLORREF = COLORREF(0x004444EF); // #EF4444
    pub const WHITE: COLORREF = COLORREF(0x00FFFFFF);
}

/// 0 = none, 1 = download area, 2 = close button.
static HOVER: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static TRACKING: AtomicBool = AtomicBool::new(false);

static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
pub struct QualityItem {
    pub id: String,
    pub label: String,
}

pub fn default_qualities() -> Vec<QualityItem> {
    vec![
        QualityItem {
            id: "bv*+ba/b".into(),
            label: "Best / ดีที่สุด".into(),
        },
        QualityItem {
            id: "bv*[height<=1080]+ba/b".into(),
            label: "1080p".into(),
        },
        QualityItem {
            id: "bv*[height<=720]+ba/b".into(),
            label: "720p".into(),
        },
        QualityItem {
            id: "bv*[height<=480]+ba/b".into(),
            label: "480p".into(),
        },
        QualityItem {
            id: "ba/b".into(),
            label: "Audio only / เสียงอย่างเดียว".into(),
        },
    ]
}

#[derive(Clone)]
struct PanelState {
    show: bool,
    x: i32,
    y: i32,
    label: String,
    /// Idle Download label to restore after "Loading…" (keeps th/en from extension).
    label_idle: String,
    title: String,
    page_url: String,
    cookies: String,
    width: i32,
    menu_items: Vec<QualityItem>,
    menu_pending: bool,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            show: false,
            x: 100,
            y: 100,
            label: "Download this video".into(),
            label_idle: "Download this video".into(),
            title: String::new(),
            page_url: String::new(),
            cookies: String::new(),
            width: 280,
            menu_items: default_qualities(),
            menu_pending: false,
        }
    }
}

/// page_url, format_id, quality_label, title
pub type PanelPickCallback = Box<dyn Fn(String, String, String, String) + Send>;
/// Request live format list for page_url
pub type PanelMenuRequestCallback = Box<dyn Fn(String, String) + Send>;

pub struct VideoPanelHandle {
    state: Arc<Mutex<PanelState>>,
    on_pick: Arc<Mutex<Option<PanelPickCallback>>>,
    on_menu_request: Arc<Mutex<Option<PanelMenuRequestCallback>>>,
}

impl VideoPanelHandle {
    pub fn start() -> Arc<Self> {
        let state = Arc::new(Mutex::new(PanelState::default()));
        let on_pick: Arc<Mutex<Option<PanelPickCallback>>> = Arc::new(Mutex::new(None));
        let on_menu_request: Arc<Mutex<Option<PanelMenuRequestCallback>>> =
            Arc::new(Mutex::new(None));

        let handle = Arc::new(Self {
            state: Arc::clone(&state),
            on_pick: Arc::clone(&on_pick),
            on_menu_request: Arc::clone(&on_menu_request),
        });

        #[cfg(windows)]
        {
            if !RUNNING.swap(true, Ordering::SeqCst) {
                let state_t = Arc::clone(&state);
                let pick_t = Arc::clone(&on_pick);
                let menu_t = Arc::clone(&on_menu_request);
                thread::spawn(move || {
                    if let Err(e) = unsafe { panel_thread(state_t, pick_t, menu_t) } {
                        eprintln!("video panel thread error: {e:?}");
                    }
                    RUNNING.store(false, Ordering::SeqCst);
                });
            }
        }

        handle
    }

    pub fn set_on_pick<F>(&self, f: F)
    where
        F: Fn(String, String, String, String) + Send + 'static,
    {
        *self.on_pick.lock().unwrap() = Some(Box::new(f));
    }

    pub fn set_on_menu_request<F>(&self, f: F)
    where
        F: Fn(String, String) + Send + 'static,
    {
        *self.on_menu_request.lock().unwrap() = Some(Box::new(f));
    }

    /// Cache formats from background prefetch (does not open the menu).
    pub fn set_cached_formats(&self, page_url: &str, items: Vec<QualityItem>) {
        let mut st = self.state.lock().unwrap();
        if st.page_url != page_url {
            return;
        }
        st.menu_items = if items.is_empty() {
            default_qualities()
        } else {
            items
        };
        st.menu_pending = false;
        st.label = st.label_idle.clone();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        show: bool,
        x: i32,
        y: i32,
        label: &str,
        page_url: &str,
        cookies: &str,
        title: &str,
    ) {
        let mut url_changed = false;
        {
            let mut st = self.state.lock().unwrap();
            st.show = show;
            st.x = x;
            st.y = y;
            if !title.is_empty() {
                st.title = title.to_string();
            }
            if !label.is_empty() && !st.menu_pending {
                st.label = label.to_string();
                st.label_idle = label.to_string();
            }
            if st.page_url != page_url {
                url_changed = true;
                st.page_url = page_url.to_string();
                st.menu_items = default_qualities();
                st.menu_pending = false;
            }
            if !cookies.is_empty() {
                st.cookies = cookies.to_string();
            }
        }
        // Prefetch formats as soon as the active tab URL changes (no Loading UI).
        if show && url_changed && !page_url.is_empty() {
            let (url, cookies) = {
                let st = self.state.lock().unwrap();
                (st.page_url.clone(), st.cookies.clone())
            };
            if let Some(cb) = self.on_menu_request.lock().unwrap().as_ref() {
                cb(url, cookies);
            }
        }
        #[cfg(windows)]
        {
            let hwnd = PANEL_HWND.load(Ordering::SeqCst);
            if hwnd != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd as *mut _)),
                        WM_APP_APPLY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    pub fn hide(&self) {
        self.update(false, 0, 0, "", "", "", "");
    }

    pub fn current_cookies(&self) -> String {
        self.state.lock().unwrap().cookies.clone()
    }
}

/// Place the bar so its right edge (the close button) is the video's right edge
/// and its top is the video's top edge.
pub fn panel_origin(video_right: i32, video_top: i32, panel_w: i32) -> (i32, i32) {
    let left = video_right.saturating_sub(panel_w.max(0));
    (left.max(0), video_top.max(0))
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
struct PanelCtx {
    state: Arc<Mutex<PanelState>>,
    on_pick: Arc<Mutex<Option<PanelPickCallback>>>,
    /// Last applied (x, y, width, label) — skip redundant moves / repaints.
    applied: Mutex<Option<(i32, i32, i32, String)>>,
}

#[cfg(windows)]
unsafe fn panel_thread(
    state: Arc<Mutex<PanelState>>,
    on_pick: Arc<Mutex<Option<PanelPickCallback>>>,
    _on_menu_request: Arc<Mutex<Option<PanelMenuRequestCallback>>>,
) -> windows::core::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let hinst = GetModuleHandleW(None)?;
        let class_w = to_wide(CLASS);
        let cursor = LoadCursorW(None, IDC_HAND)?;

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hCursor: cursor,
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = to_wide("FastDownloader video button");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            100,
            100,
            300,
            PANEL_H,
            None,
            None::<HMENU>,
            Some(hinst.into()),
            None,
        )?;

        PANEL_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        let ctx = Box::new(PanelCtx {
            state,
            on_pick,
            applied: Mutex::new(None),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);

        let _ = SetTimer(Some(hwnd), TIMER_ID, 500, None);
        apply_state(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

#[cfg(windows)]
unsafe fn make_ui_font(px: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    unsafe {
        // Keep wide strings alive for the CreateFontW call (temp Vec UAF was crashing).
        for name in ["Leelawadee UI", "Segoe UI", "Tahoma"] {
            let wide = to_wide(name);
            let font = CreateFontW(
                -px,
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0 as u32,
                PCWSTR(wide.as_ptr()),
            );
            if !font.is_invalid() {
                return font;
            }
        }
        let fallback = to_wide("Segoe UI");
        CreateFontW(
            -px,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32,
            PCWSTR(fallback.as_ptr()),
        )
    }
}

#[cfg(windows)]
unsafe fn measure_label_width(hwnd: HWND, label: &str) -> i32 {
    unsafe {
        let hdc = windows::Win32::Graphics::Gdi::GetDC(Some(hwnd));
        let font = make_ui_font(14);
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        let wide = to_wide(label);
        let mut sz = windows::Win32::Foundation::SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &wide[..wide.len().saturating_sub(1)], &mut sz);
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = windows::Win32::Graphics::Gdi::ReleaseDC(Some(hwnd), hdc);
        // icon block + text padding + chevron + close button
        (ICON_W + 12 + sz.cx + 22 + CLOSE_W).clamp(200, 440)
    }
}

#[cfg(windows)]
unsafe fn apply_state(hwnd: HWND) {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if ptr == 0 {
            return;
        }
        let ctx = &*(ptr as *const PanelCtx);
        let st = ctx.state.lock().unwrap().clone();
        if !st.show {
            if ctx.applied.lock().unwrap().take().is_some() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return;
        }
        let width = measure_label_width(hwnd, &st.label);
        ctx.state.lock().unwrap().width = width;
        let key = (st.x, st.y, width, st.label.clone());
        let mut applied = ctx.applied.lock().unwrap();
        if applied.as_ref() == Some(&key) {
            return; // nothing changed → no reposition / repaint (was flickering every 500 ms)
        }
        let size_changed = applied.as_ref().map(|a| a.2) != Some(width);
        *applied = Some(key);
        drop(applied);
        if size_changed {
            let rgn = CreateRoundRectRgn(0, 0, width + 1, PANEL_H + 1, 10, 10);
            let _ = SetWindowRgn(hwnd, Some(rgn), false);
        }
        // `st.x` / `st.y` are the video's top-right corner, so the close button
        // (the right edge of this bar) lands on that corner.
        let (left, top) = panel_origin(st.x, st.y, width);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            left,
            top,
            width,
            PANEL_H,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

#[cfg(windows)]
unsafe fn fill(hdc: HDC, rc: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let _ = FillRect(hdc, &rc, brush);
        let _ = DeleteObject(brush.into());
    }
}

#[cfg(windows)]
unsafe fn stroke_lines(hdc: HDC, color: COLORREF, width: i32, segments: &[((i32, i32), (i32, i32))]) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width, color);
        let old = SelectObject(hdc, HGDIOBJ(pen.0));
        for &((x1, y1), (x2, y2)) in segments {
            let _ = MoveToEx(hdc, x1, y1, None);
            let _ = LineTo(hdc, x2, y2);
        }
        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

/// Paint into an off-screen bitmap, then blit (no flicker).
#[cfg(windows)]
unsafe fn paint_panel(hwnd: HWND, target: HDC) {
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let hdc = CreateCompatibleDC(Some(target));
        let bmp = CreateCompatibleBitmap(target, w, h);
        let old_bmp = SelectObject(hdc, HGDIOBJ(bmp.0));

        let hover = HOVER.load(Ordering::Relaxed);
        fill(hdc, rc, if hover == 1 { colors::SURFACE_HOVER } else { colors::SURFACE });

        // Accent block + download arrow
        let icon_rc = RECT { left: 0, top: 0, right: ICON_W, bottom: h };
        fill(hdc, icon_rc, if hover == 1 { colors::ACCENT_HOVER } else { colors::ACCENT });
        let cx = ICON_W / 2;
        let cy = h / 2;
        stroke_lines(hdc, colors::WHITE, 2, &[((cx, cy - 8), (cx, cy + 4)), ((cx - 5, cy - 1), (cx, cy + 4)), ((cx + 5, cy - 1), (cx, cy + 4)), ((cx - 7, cy + 8), (cx + 8, cy + 8))]);

        // Label
        let label = {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ptr != 0 {
                let ctx = &*(ptr as *const PanelCtx);
                ctx.state.lock().unwrap().label.clone()
            } else {
                "Download this video".into()
            }
        };
        let font = make_ui_font(14);
        let old_font = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, colors::TEXT);
        let mut text_rc = RECT { left: ICON_W + 12, top: 0, right: w - CLOSE_W - 22, bottom: h };
        let mut wide = to_wide(&label);
        let n = wide.len().saturating_sub(1);
        let _ = DrawTextW(hdc, &mut wide[..n], &mut text_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        let _ = SelectObject(hdc, old_font);
        let _ = DeleteObject(HGDIOBJ(font.0));

        // Chevron (opens the quality menu)
        let chx = w - CLOSE_W - 13;
        let pts = [POINT { x: chx - 4, y: cy - 2 }, POINT { x: chx + 4, y: cy - 2 }, POINT { x: chx, y: cy + 3 }];
        let brush = CreateSolidBrush(colors::MUTED);
        let pen = CreatePen(PS_SOLID, 1, colors::MUTED);
        let ob = SelectObject(hdc, HGDIOBJ(brush.0));
        let op = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = Polygon(hdc, &pts);
        let _ = SelectObject(hdc, ob);
        let _ = SelectObject(hdc, op);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        let _ = DeleteObject(HGDIOBJ(pen.0));

        // Divider + close (×)
        stroke_lines(hdc, colors::BORDER, 1, &[((w - CLOSE_W, 7), (w - CLOSE_W, h - 7))]);
        let close_rc = RECT { left: w - CLOSE_W + 1, top: 0, right: w, bottom: h };
        if hover == 2 {
            fill(hdc, close_rc, colors::DANGER);
        }
        let ccx = w - CLOSE_W / 2;
        let xc = if hover == 2 { colors::WHITE } else { colors::MUTED };
        stroke_lines(hdc, xc, 2, &[((ccx - 4, cy - 4), (ccx + 5, cy + 5)), ((ccx + 4, cy - 4), (ccx - 5, cy + 5))]);

        // 1px hairline border (window region rounds the corners)
        let bpen = CreatePen(PS_SOLID, 1, colors::BORDER);
        let op = SelectObject(hdc, HGDIOBJ(bpen.0));
        let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        let _ = RoundRect(hdc, 0, 0, w, h, 10, 10);
        let _ = SelectObject(hdc, op);
        let _ = SelectObject(hdc, ob);
        let _ = DeleteObject(HGDIOBJ(bpen.0));

        let _ = BitBlt(target, 0, 0, w, h, Some(hdc), 0, 0, SRCCOPY);
        let _ = SelectObject(hdc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(hdc);
    }
}

#[cfg(windows)]
unsafe fn popup_quality_menu(hwnd: HWND, ctx: &PanelCtx) {
    unsafe {
        let (url, items) = {
            let st = ctx.state.lock().unwrap();
            (st.page_url.clone(), st.menu_items.clone())
        };
        if url.is_empty() {
            return;
        }
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        for (i, it) in items.iter().enumerate() {
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                1000 + i,
                PCWSTR(to_wide(&it.label).as_ptr()),
            );
        }
        let mut origin = POINT { x: 0, y: PANEL_H };
        let _ = ClientToScreen(hwnd, &mut origin);
        // Bring foreground to this button window so Windows routes mouse clicks to this popup menu,
        // even when running on top of full-screen / multi-process browsers like Firefox (KB131845).
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            origin.x,
            origin.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let cmd = cmd.0 as usize;
        if cmd >= 1000 {
            let idx = cmd - 1000;
            if let Some(it) = items.get(idx)
                && let Some(cb) = ctx.on_pick.lock().unwrap().as_ref()
            {
                let title = ctx.state.lock().unwrap().title.clone();
                let id = it.id.clone();
                let label = it.label.clone();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    cb(url, id, label, title);
                }));
                if let Err(e) = r {
                    eprintln!("video_panel on_pick panic: {e:?}");
                }
            }
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                paint_panel(hwnd, hdc);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            // Everything is painted in WM_PAINT (double-buffered).
            WM_ERASEBKGND => LRESULT(1),
            WM_SETCURSOR => {
                // Returning 1 without SetCursor left the previous cursor in place —
                // often Windows' "app starting" spinner — while hovering the button.
                if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(Some(c));
                }
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                if !TRACKING.swap(true, Ordering::Relaxed) {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                let x = (lparam.0 as i32) & 0xFFFF;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let zone = if x >= rc.right - CLOSE_W { 2 } else { 1 };
                if HOVER.swap(zone, Ordering::Relaxed) != zone {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                TRACKING.store(false, Ordering::Relaxed);
                if HOVER.swap(0, Ordering::Relaxed) != 0 {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 as i32) & 0xFFFF;
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                if ptr != 0 {
                    let ctx = &*(ptr as *const PanelCtx);
                    let (w, url) = {
                        let st = ctx.state.lock().unwrap();
                        (st.width, st.page_url.clone())
                    };
                    if x >= w - CLOSE_W {
                        ctx.state.lock().unwrap().show = false;
                        apply_state(hwnd);
                    } else if !url.is_empty() {
                        // Formats are prefetched on tab focus; open menu immediately (no Loading UI).
                        popup_quality_menu(hwnd, ctx);
                    }
                }
                LRESULT(0)
            }
            m if m == WM_TIMER || m == WM_APP_APPLY => {
                apply_state(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                if ptr != 0 {
                    drop(Box::from_raw(ptr as *mut PanelCtx));
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                PANEL_HWND.store(0, Ordering::SeqCst);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::panel_origin;

    #[test]
    fn close_button_sits_on_the_video_corner() {
        // Video right edge 900, top 200, bar 320 wide → bar occupies 580..900 at y 200.
        assert_eq!(panel_origin(900, 200, 320), (580, 200));
        assert_eq!(panel_origin(100, 40, 320), (0, 40), "never place the bar off the left edge");
        assert_eq!(panel_origin(500, -8, 200), (300, 0));
    }
}

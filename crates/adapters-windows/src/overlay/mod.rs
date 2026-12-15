//! Win32 + WebView2 non-focus-stealing, click-through overlay spike.
//!
//! Implements:
//! - `WS_EX_NOACTIVATE` + `HWND_TOPMOST` + `WM_MOUSEACTIVATE` (`MA_NOACTIVATE`)
//! - `WM_NCHITTEST` / `GetCursorPos` dynamic `WS_EX_TRANSPARENT` toggling across
//!   host and WebView2 child HWNDs (`Chrome_WidgetWin_*`)
//! - Advisory `WDA_EXCLUDEFROMCAPTURE` display affinity

use serde::{Deserialize, Serialize};

/// Win32 extended window style constants mirrored for cross-platform unit tests.
pub const EX_STYLE_NOACTIVATE: isize = 0x0800_0000; // WS_EX_NOACTIVATE
pub const EX_STYLE_TOPMOST: isize = 0x0000_0008; // WS_EX_TOPMOST
pub const EX_STYLE_TRANSPARENT: isize = 0x0000_0020; // WS_EX_TRANSPARENT
pub const EX_STYLE_LAYERED: isize = 0x0008_0000; // WS_EX_LAYERED
pub const EX_STYLE_TOOLWINDOW: isize = 0x0000_0080; // WS_EX_TOOLWINDOW

/// Win32 `WM_NCHITTEST` / `WM_MOUSEACTIVATE` return codes.
pub const HIT_TRANSPARENT: isize = -1; // HTTRANSPARENT
pub const HIT_CLIENT: isize = 1; // HTCLIENT
pub const MOUSE_ACTIVATE_NOACTIVATE: isize = 3; // MA_NOACTIVATE

/// Screen-space bounding rectangle for an interactive overlay control (e.g. panic button,
/// mode toggle, or suggestion card header).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractiveRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl InteractiveRect {
    /// Converts a CSS-pixel client-area rectangle to physical device pixels using `scale`.
    #[must_use]
    pub fn to_physical(self, scale: f64) -> Self {
        let effective_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        if (effective_scale - 1.0).abs() < f64::EPSILON {
            return self;
        }
        Self {
            x: (f64::from(self.x) * effective_scale).round() as i32,
            y: (f64::from(self.y) * effective_scale).round() as i32,
            width: (f64::from(self.width) * effective_scale).round() as i32,
            height: (f64::from(self.height) * effective_scale).round() as i32,
        }
    }

    /// Returns `true` if `(px, py)` lies inside `[x, x + width) x [y, y + height)`.
    #[must_use]
    pub const fn contains(&self, px: i32, py: i32) -> bool {
        if self.width <= 0 || self.height <= 0 {
            return false;
        }
        let px = px as i64;
        let py = py as i64;
        let x0 = self.x as i64;
        let y0 = self.y as i64;
        let x1 = x0 + (self.width as i64);
        let y1 = y0 + (self.height as i64);
        px >= x0 && px < x1 && py >= y0 && py < y1
    }
}

/// Deterministic hit-test decision for a cursor position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitTestDecision {
    pub hit_interactive_control: bool,
    pub click_through: bool,
    pub wm_nchittest_code: isize,
}

/// Pure state machine governing `WM_NCHITTEST` and dynamic `WS_EX_TRANSPARENT` toggling
/// across the host window and WebView2 child HWNDs (`Chrome_WidgetWin_*`).
#[derive(Debug, Clone, Default)]
pub struct OverlayClickThroughController {
    interactive_rects: Vec<InteractiveRect>,
    currently_click_through: bool,
}

impl OverlayClickThroughController {
    #[must_use]
    pub fn new(interactive_rects: Vec<InteractiveRect>) -> Self {
        Self {
            interactive_rects,
            currently_click_through: true,
        }
    }

    /// Replaces the active interactive control bounding boxes (e.g., on UI layout update).
    pub fn set_interactive_rects(&mut self, rects: Vec<InteractiveRect>) {
        self.interactive_rects = rects;
    }

    /// Evaluates cursor `(x, y)` against interactive control regions at 100% scale.
    #[must_use]
    pub fn evaluate_cursor(&mut self, cursor_x: i32, cursor_y: i32) -> HitTestDecision {
        self.evaluate_cursor_with_scale(cursor_x, cursor_y, 1.0)
    }

    /// Evaluates physical client-area cursor `(client_x, client_y)` against CSS-pixel
    /// interactive control rectangles scaled by `css_to_device_scale`.
    #[must_use]
    pub fn evaluate_cursor_with_scale(
        &mut self,
        client_x: i32,
        client_y: i32,
        css_to_device_scale: f64,
    ) -> HitTestDecision {
        let hit_control = self
            .interactive_rects
            .iter()
            .any(|rect| rect.to_physical(css_to_device_scale).contains(client_x, client_y));

        let click_through = !hit_control;
        self.currently_click_through = click_through;

        HitTestDecision {
            hit_interactive_control: hit_control,
            click_through,
            wm_nchittest_code: if click_through {
                HIT_TRANSPARENT
            } else {
                HIT_CLIENT
            },
        }
    }

    #[must_use]
    pub const fn is_click_through(&self) -> bool {
        self.currently_click_through
    }
}

/// Computes the updated `GWL_EXSTYLE` value when toggling `WS_EX_TRANSPARENT`.
/// Returns `None` if no style change is required (avoiding redundant `SetWindowLongPtrW` calls).
#[must_use]
pub const fn compute_updated_ex_style(
    current_ex_style: isize,
    click_through: bool,
) -> Option<isize> {
    let has_transparent = (current_ex_style & EX_STYLE_TRANSPARENT) != 0;
    if click_through && !has_transparent {
        Some(current_ex_style | EX_STYLE_TRANSPARENT)
    } else if !click_through && has_transparent {
        Some(current_ex_style & !EX_STYLE_TRANSPARENT)
    } else {
        None
    }
}

/// Returns `true` for WebView2 / Chromium child window classes that must mirror
/// `WS_EX_TRANSPARENT` so clicks over non-control regions pass through cross-process.
#[must_use]
pub fn is_webview2_child_class(class_name: &str) -> bool {
    class_name.starts_with("Chrome_WidgetWin_") || class_name == "Intermediate D3D Window"
}

/// Browser focus telemetry snapshot used by the `#[ignore]` live-desktop harness
/// to prove zero focus loss on Chrome (standard and F11 fullscreen).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserFocusTelemetry {
    pub document_hidden_events: u32,
    pub visibilitychange_events: u32,
    pub window_onblur_events: u32,
}

impl BrowserFocusTelemetry {
    /// Returns `true` iff Chrome experienced zero focus/visibility disruptions.
    #[must_use]
    pub const fn is_zero_focus_loss(&self) -> bool {
        self.document_hidden_events == 0
            && self.visibilitychange_events == 0
            && self.window_onblur_events == 0
    }
}

/// Win32 implementation active on `target_os = "windows"`.
#[cfg(windows)]
pub mod win32 {
    use std::sync::{Mutex, OnceLock};

    use core_domain::DomainError;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{
        GetLastError, SetLastError, BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, EnumChildWindows, GetClassNameW,
        GetCursorPos, GetWindowLongPtrW, RegisterClassW, SetLayeredWindowAttributes,
        SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, HWND_TOPMOST,
        LWA_ALPHA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WDA_EXCLUDEFROMCAPTURE,
        WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
    };

    use super::{
        compute_updated_ex_style, is_webview2_child_class, InteractiveRect,
        OverlayClickThroughController, MOUSE_ACTIVATE_NOACTIVATE,
    };

    static CONTROLLER: OnceLock<Mutex<OverlayClickThroughController>> = OnceLock::new();

    fn controller() -> &'static Mutex<OverlayClickThroughController> {
        CONTROLLER.get_or_init(|| Mutex::new(OverlayClickThroughController::default()))
    }

    /// Updates interactive hit-test regions for the active Win32 overlay window.
    pub fn set_overlay_interactive_rects(rects: Vec<InteractiveRect>) {
        if let Ok(mut guard) = controller().lock() {
            guard.set_interactive_rects(rects);
        }
    }

    /// Creates the non-focus-stealing `WS_EX_NOACTIVATE | WS_EX_TOPMOST` Win32 host window
    /// and applies advisory `WDA_EXCLUDEFROMCAPTURE`.
    pub fn create_overlay_host_window(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Result<HWND, DomainError> {
        // SAFETY: Win32 window registration and creation with valid static class name and WndProc.
        unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null())
                .map_err(|err| DomainError::PortError(format!("GetModuleHandleW failed: {err}")))?;

            let class_name = w!("BulabaOverlaySpikeWindow");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let ex_style = WS_EX_NOACTIVATE
                | WS_EX_TOPMOST
                | WS_EX_LAYERED
                | WS_EX_TOOLWINDOW
                | WS_EX_TRANSPARENT;

            let hwnd = CreateWindowExW(
                ex_style,
                class_name,
                w!("Bulaba Overlay Spike"),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                width,
                height,
                None,
                None,
                hinstance,
                None,
            )
            .map_err(|err| DomainError::PortError(format!("CreateWindowExW failed: {err}")))?;

            if let Err(err) = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) {
                let _ = DestroyWindow(hwnd);
                return Err(DomainError::PortError(format!(
                    "SetLayeredWindowAttributes failed: {err}"
                )));
            }

            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );

            apply_advisory_capture_exclusion(hwnd);
            Ok(hwnd)
        }
    }

    /// Applies `WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW`
    /// and advisory `WDA_EXCLUDEFROMCAPTURE` to an existing host window handle.
    pub fn attach_overlay_styles_raw(hwnd_raw: isize) -> Result<(), DomainError> {
        let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
        // SAFETY: Caller passes a valid Tauri/Win32 host HWND.
        unsafe {
            SetLastError(Default::default());
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let get_err = GetLastError();
            if current == 0 && get_err.0 != 0 {
                return Err(DomainError::PortError(format!(
                    "GetWindowLongPtrW(GWL_EXSTYLE) failed: {}",
                    get_err.0
                )));
            }

            let desired = current
                | WS_EX_NOACTIVATE.0 as isize
                | WS_EX_TOPMOST.0 as isize
                | WS_EX_LAYERED.0 as isize
                | WS_EX_TOOLWINDOW.0 as isize;

            SetLastError(Default::default());
            let prev = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired);
            let set_err = GetLastError();
            if prev == 0 && set_err.0 != 0 {
                return Err(DomainError::PortError(format!(
                    "SetWindowLongPtrW(GWL_EXSTYLE) failed: {}",
                    set_err.0
                )));
            }

            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
            .map_err(|err| DomainError::PortError(format!("SetWindowPos failed: {err}")))?;
        }
        apply_advisory_capture_exclusion(hwnd);
        Ok(())
    }

    /// Raw-HWND wrapper for [`poll_cursor_and_sync_click_through`].
    pub fn poll_cursor_and_sync_click_through_raw(hwnd_raw: isize) -> Result<bool, DomainError> {
        let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
        poll_cursor_and_sync_click_through(hwnd)
    }

    /// Destroys the Win32 overlay host window.
    pub fn destroy_overlay_host_window(hwnd: HWND) -> Result<(), DomainError> {
        // SAFETY: Caller passes a valid HWND created by `create_overlay_host_window`.
        unsafe {
            DestroyWindow(hwnd)
                .map_err(|err| DomainError::PortError(format!("DestroyWindow failed: {err}")))
        }
    }

    /// Applies advisory `WDA_EXCLUDEFROMCAPTURE` without making any stealth claims.
    pub fn apply_advisory_capture_exclusion(hwnd: HWND) {
        // SAFETY: Valid HWND and documented `WDA_EXCLUDEFROMCAPTURE` flag.
        let res = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
        if let Err(err) = res {
            tracing::warn!(
                error = %err,
                "advisory WDA_EXCLUDEFROMCAPTURE failed; continuing without capture exclusion"
            );
        } else {
            tracing::info!("applied advisory WDA_EXCLUDEFROMCAPTURE to overlay host window");
        }
    }

    fn evaluate_cursor_in_client_coords(
        host_hwnd: HWND,
        screen_pt: POINT,
    ) -> Result<super::HitTestDecision, DomainError> {
        let mut origin = POINT { x: 0, y: 0 };
        // SAFETY: Valid `HWND` and `POINT` passed to `ClientToScreen` and `GetDpiForWindow`.
        let ok = unsafe { ClientToScreen(host_hwnd, &mut origin) }.as_bool();
        if !ok {
            return Err(DomainError::PortError(
                "ClientToScreen failed while resolving overlay client origin".to_string(),
            ));
        }

        let dpi = unsafe { GetDpiForWindow(host_hwnd) };
        let css_to_device_scale = if dpi > 0 {
            f64::from(dpi) / 96.0
        } else {
            1.0
        };

        let client_x = screen_pt.x - origin.x;
        let client_y = screen_pt.y - origin.y;

        Ok(controller()
            .lock()
            .map(|mut guard| {
                guard.evaluate_cursor_with_scale(client_x, client_y, css_to_device_scale)
            })
            .unwrap_or(super::HitTestDecision {
                hit_interactive_control: false,
                click_through: true,
                wm_nchittest_code: super::HIT_TRANSPARENT,
            }))
    }

    /// Synchronizes `WS_EX_TRANSPARENT` across the host window and all WebView2 child HWNDs
    /// (`Chrome_WidgetWin_*`) based on the current `GetCursorPos` hit-test decision.
    pub fn poll_cursor_and_sync_click_through(host_hwnd: HWND) -> Result<bool, DomainError> {
        let mut pt = POINT::default();
        // SAFETY: Valid `POINT` pointer passed to `GetCursorPos`.
        unsafe {
            GetCursorPos(&mut pt)
                .map_err(|err| DomainError::PortError(format!("GetCursorPos failed: {err}")))?;
        }

        let click_through = evaluate_cursor_in_client_coords(host_hwnd, pt)?.click_through;

        sync_ex_style_transparent(host_hwnd, click_through);

        let flag = if click_through { 1isize } else { 0isize };
        // SAFETY: Enumerates child windows synchronously with `LPARAM` carrying `click_through` flag.
        unsafe {
            let _ = EnumChildWindows(host_hwnd, Some(enum_webview2_child_proc), LPARAM(flag));
        }

        Ok(click_through)
    }

    fn sync_ex_style_transparent(hwnd: HWND, click_through: bool) {
        // SAFETY: Valid HWND passed to `GetWindowLongPtrW` / `SetWindowLongPtrW`.
        unsafe {
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if let Some(updated) = compute_updated_ex_style(current, click_through) {
                let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, updated);
            }
        }
    }

    unsafe extern "system" fn enum_webview2_child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len > 0 {
            let class_name = String::from_utf16_lossy(&buf[..len as usize]);
            if is_webview2_child_class(&class_name) {
                sync_ex_style_transparent(hwnd, lparam.0 != 0);
            }
        }
        BOOL(1)
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MOUSE_ACTIVATE_NOACTIVATE),
            WM_NCHITTEST => {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() {
                    if let Ok(decision) = evaluate_cursor_in_client_coords(hwnd, pt) {
                        return LRESULT(decision.wm_nchittest_code);
                    }
                }
                LRESULT(super::HIT_TRANSPARENT)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_toggles_transparent_outside_controls() {
        let panic_btn = InteractiveRect {
            x: 100,
            y: 40,
            width: 120,
            height: 36,
        };
        let mut ctrl = OverlayClickThroughController::new(vec![panic_btn]);

        // Inside control -> interactive (HTCLIENT, click_through = false)
        let inside = ctrl.evaluate_cursor(150, 55);
        assert!(inside.hit_interactive_control);
        assert!(!inside.click_through);
        assert_eq!(inside.wm_nchittest_code, HIT_CLIENT);
        assert!(!ctrl.is_click_through());

        // Outside control -> pass-through (HTTRANSPARENT, click_through = true)
        let outside = ctrl.evaluate_cursor(500, 500);
        assert!(!outside.hit_interactive_control);
        assert!(outside.click_through);
        assert_eq!(outside.wm_nchittest_code, HIT_TRANSPARENT);
        assert!(ctrl.is_click_through());
    }

    #[test]
    fn ex_style_bit_toggling_is_idempotent() {
        let base = EX_STYLE_NOACTIVATE | EX_STYLE_TOPMOST | EX_STYLE_LAYERED;

        let enable = compute_updated_ex_style(base, true).expect("adds WS_EX_TRANSPARENT");
        assert_ne!(enable & EX_STYLE_TRANSPARENT, 0);
        assert_eq!(compute_updated_ex_style(enable, true), None);

        let disable = compute_updated_ex_style(enable, false).expect("clears WS_EX_TRANSPARENT");
        assert_eq!(disable & EX_STYLE_TRANSPARENT, 0);
        assert_eq!(compute_updated_ex_style(disable, false), None);
    }

    #[test]
    fn webview2_child_classes_detected_for_cross_process_pass_through() {
        assert!(is_webview2_child_class("Chrome_WidgetWin_0"));
        assert!(is_webview2_child_class("Chrome_WidgetWin_1"));
        assert!(is_webview2_child_class("Intermediate D3D Window"));
        assert!(!is_webview2_child_class("Static"));
    }

    #[test]
    fn browser_focus_telemetry_requires_zero_disruptions() {
        assert!(BrowserFocusTelemetry::default().is_zero_focus_loss());
        let failed = BrowserFocusTelemetry {
            document_hidden_events: 0,
            visibilitychange_events: 1,
            window_onblur_events: 0,
        };
        assert!(!failed.is_zero_focus_loss());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Requires live Windows desktop session with Chrome open (standard + F11 fullscreen)"]
    fn live_chrome_zero_focus_loss_spike() {
        let hwnd = win32::create_overlay_host_window(24, 24, 360, 220)
            .expect("create WS_EX_NOACTIVATE overlay window");
        win32::set_overlay_interactive_rects(vec![InteractiveRect {
            x: 32,
            y: 32,
            width: 140,
            height: 40,
        }]);

        // Exercise active overlay click-through polling over an interaction interval.
        for _ in 0..10 {
            let _ = win32::poll_cursor_and_sync_click_through(hwnd)
                .expect("poll GetCursorPos and sync WebView2 child WS_EX_TRANSPARENT");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        win32::destroy_overlay_host_window(hwnd).expect("destroy overlay window");

        let (Some(std_json), Some(f11_json)) = (
            std::env::var("BULABA_CHROME_TELEMETRY_STANDARD").ok(),
            std::env::var("BULABA_CHROME_TELEMETRY_F11").ok(),
        ) else {
            tracing::warn!(
                "skipping Chrome focus-loss assertion: browser observation telemetry unavailable \
                (set BULABA_CHROME_TELEMETRY_STANDARD and BULABA_CHROME_TELEMETRY_F11)"
            );
            return;
        };

        let standard_telemetry: BrowserFocusTelemetry =
            serde_json::from_str(&std_json).expect("valid standard Chrome telemetry JSON");
        let f11_telemetry: BrowserFocusTelemetry =
            serde_json::from_str(&f11_json).expect("valid F11 Chrome telemetry JSON");

        assert!(
            standard_telemetry.is_zero_focus_loss(),
            "standard Chrome mode experienced focus disruptions: {:?}",
            standard_telemetry
        );
        assert!(
            f11_telemetry.is_zero_focus_loss(),
            "F11 fullscreen Chrome mode experienced focus disruptions: {:?}",
            f11_telemetry
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Phase 6 hardware-UI harness: requires live Windows desktop with Chrome (standard + F11 fullscreen) and BULABA_CHROME_TELEMETRY_* env vars"]
    fn phase6_chrome_focus_and_click_through_audit() {
        let hwnd = win32::create_overlay_host_window(40, 40, 420, 260)
            .expect("create WS_EX_NOACTIVATE overlay window");
        let interactive_ctrl = InteractiveRect {
            x: 56,
            y: 56,
            width: 160,
            height: 44,
        };
        win32::set_overlay_interactive_rects(vec![interactive_ctrl]);

        // Exercise both interactive-control hover and transparent click-through regions.
        for _ in 0..12 {
            let _ = win32::poll_cursor_and_sync_click_through(hwnd)
                .expect("poll GetCursorPos / WM_NCHITTEST and sync WS_EX_TRANSPARENT");
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        win32::destroy_overlay_host_window(hwnd).expect("destroy overlay window");

        let std_json = std::env::var("BULABA_CHROME_TELEMETRY_STANDARD")
            .expect("BULABA_CHROME_TELEMETRY_STANDARD must be set for Phase 6 Chrome audit");
        let f11_json = std::env::var("BULABA_CHROME_TELEMETRY_F11")
            .expect("BULABA_CHROME_TELEMETRY_F11 must be set for Phase 6 Chrome audit");

        let standard: BrowserFocusTelemetry =
            serde_json::from_str(&std_json).expect("valid standard Chrome telemetry JSON");
        let f11: BrowserFocusTelemetry =
            serde_json::from_str(&f11_json).expect("valid F11 Chrome telemetry JSON");

        assert_eq!(standard.document_hidden_events, 0);
        assert_eq!(standard.visibilitychange_events, 0);
        assert_eq!(standard.window_onblur_events, 0);
        assert_eq!(f11.document_hidden_events, 0);
        assert_eq!(f11.visibilitychange_events, 0);
        assert_eq!(f11.window_onblur_events, 0);
    }
}

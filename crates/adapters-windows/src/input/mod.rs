//! Target A Preflight Input Adapter, DPI/UIA Coordinate Mapper & Global Panic Hook.
//!
//! Compile-time isolation invariant:
//! This module is part of `adapters-windows` and MUST NEVER be linked by
//! `core-domain` or `build-target-b`.

#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_domain::ports::{InputPort, NormalizedCoords, ProposedAction};
use core_domain::{AbortReason, DomainError};
use serde::{Deserialize, Serialize};

/// Standard 100% Windows DPI baseline.
pub const DEFAULT_DPI: u32 = 96;

/// Maximum allowable DPI/zoom targeting error in physical pixels (`< 3 px`).
pub const MAX_TARGETING_ERROR_PX: i32 = 3;

/// Minimum inter-keystroke jitter delay in milliseconds.
pub const JITTER_MIN_MS: u64 = 25;

/// Maximum inter-keystroke jitter delay in milliseconds.
pub const JITTER_MAX_MS: u64 = 65;

/// Physical screen-space rectangle (`left..right`, `top..bottom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    /// Width in physical pixels (`0` if inverted/empty).
    #[must_use]
    pub const fn width(&self) -> i32 {
        let w = self.right.saturating_sub(self.left);
        if w > 0 {
            w
        } else {
            0
        }
    }

    /// Height in physical pixels (`0` if inverted/empty).
    #[must_use]
    pub const fn height(&self) -> i32 {
        let h = self.bottom.saturating_sub(self.top);
        if h > 0 {
            h
        } else {
            0
        }
    }

    /// Returns `true` if the rectangle has positive area.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.width() > 0 && self.height() > 0
    }

    /// Returns `true` if `(x, y)` lies inside `[left, right) x [top, bottom)`.
    #[must_use]
    pub const fn contains(&self, x: i32, y: i32) -> bool {
        self.is_valid() && x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// Physical screen-space coordinate point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelPoint {
    pub x: i32,
    pub y: i32,
}

/// Geometry and DPI context used to map [`NormalizedCoords`] to physical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoordinateMappingContext {
    pub monitor_dpi: u32,
    pub window_rect: PixelRect,
    pub uia_rect: Option<PixelRect>,
}

/// Metadata for an inspectable top-level target window (`list_target_windows`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetWindowInfo {
    pub hwnd: u64,
    pub title: String,
    pub class_name: String,
    pub rect: PixelRect,
    pub is_visible: bool,
    pub is_minimized: bool,
}

/// Maps normalized `[0.0, 1.0]` coordinates into physical screen coordinates using
/// UIA bounding rects (when valid) or the target window rect.
pub fn map_normalized_to_physical(
    coords: NormalizedCoords,
    ctx: &CoordinateMappingContext,
) -> Result<PixelPoint, DomainError> {
    coords.validate()?;
    if ctx.monitor_dpi == 0 {
        return Err(DomainError::PortError(
            "monitor_dpi must be greater than zero".to_string(),
        ));
    }

    let target_rect = match ctx.uia_rect {
        Some(uia) if uia.is_valid() => uia,
        _ if ctx.window_rect.is_valid() => ctx.window_rect,
        _ => {
            return Err(DomainError::PortError(
                "target window/UIA rect has non-positive dimensions".to_string(),
            ));
        }
    };

    let w = f64::from(target_rect.width());
    let h = f64::from(target_rect.height());

    let raw_x = target_rect.left + (coords.x * w).round() as i32;
    let raw_y = target_rect.top + (coords.y * h).round() as i32;

    let max_x = target_rect.right.saturating_sub(1);
    let max_y = target_rect.bottom.saturating_sub(1);

    Ok(PixelPoint {
        x: raw_x.clamp(target_rect.left, max_x),
        y: raw_y.clamp(target_rect.top, max_y),
    })
}

/// Maps CSS/logical coordinates into physical screen coordinates across Windows DPI
/// (`100%–200%`) and Chrome zoom (`80%–125%`).
pub fn map_logical_to_physical(
    logical_x: f64,
    logical_y: f64,
    monitor_dpi: u32,
    chrome_zoom: f64,
) -> Result<PixelPoint, DomainError> {
    if !logical_x.is_finite() || !logical_y.is_finite() {
        return Err(DomainError::PortError(
            "logical coordinates must be finite".to_string(),
        ));
    }
    if monitor_dpi == 0 {
        return Err(DomainError::PortError(
            "monitor_dpi must be greater than zero".to_string(),
        ));
    }
    if !chrome_zoom.is_finite() || chrome_zoom <= 0.0 {
        return Err(DomainError::PortError(
            "chrome_zoom must be finite and positive".to_string(),
        ));
    }

    let dpi_scale = f64::from(monitor_dpi) / f64::from(DEFAULT_DPI);
    let total_scale = dpi_scale * chrome_zoom;

    Ok(PixelPoint {
        x: (logical_x * total_scale).round() as i32,
        y: (logical_y * total_scale).round() as i32,
    })
}

/// Converts a physical screen coordinate into Win32 `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`
/// `[0, 65535]` space.
pub fn physical_to_virtual_screen_absolute(
    point: PixelPoint,
    virtual_rect: PixelRect,
) -> Result<(i32, i32), DomainError> {
    if !virtual_rect.is_valid() {
        return Err(DomainError::PortError(
            "virtual screen rect has non-positive dimensions".to_string(),
        ));
    }

    let span_x = i64::from(virtual_rect.width().saturating_sub(1)).max(1);
    let span_y = i64::from(virtual_rect.height().saturating_sub(1)).max(1);

    let norm_x = ((i64::from(point.x) - i64::from(virtual_rect.left)) * 65_535) / span_x;
    let norm_y = ((i64::from(point.y) - i64::from(virtual_rect.top)) * 65_535) / span_y;

    Ok((
        norm_x.clamp(0, 65_535) as i32,
        norm_y.clamp(0, 65_535) as i32,
    ))
}

/// Fail-closed preflight `HWND` verification: rejects non-allowlisted, invisible,
/// minimized, or occluded (`hit_hwnd != foreground_hwnd`) targets.
pub fn validate_preflight_target(
    foreground_hwnd: u64,
    hit_hwnd: u64,
    is_visible: bool,
    is_minimized: bool,
    allowlist: &[u64],
) -> Result<u64, DomainError> {
    if foreground_hwnd == 0 || !allowlist.contains(&foreground_hwnd) {
        return Err(DomainError::HwndMismatch {
            actual: foreground_hwnd,
        });
    }
    if !is_visible || is_minimized {
        return Err(DomainError::HwndMismatch {
            actual: foreground_hwnd,
        });
    }
    if hit_hwnd != foreground_hwnd {
        return Err(DomainError::HwndMismatch { actual: hit_hwnd });
    }
    Ok(foreground_hwnd)
}

/// Lock-free + `Condvar`-backed abort signal so `abort_and_flush()` wakes any
/// in-progress `25–65 ms` inter-keystroke jitter wait in `< 1 ms`.
#[derive(Debug, Clone)]
pub struct InterruptibleAbortSignal {
    /// Bit 0: aborted flag; bits 1..64: monotonic panic epoch.
    state: Arc<AtomicU64>,
    notify: Arc<(Mutex<bool>, Condvar)>,
}

impl Default for InterruptibleAbortSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl InterruptibleAbortSignal {
    /// Creates a new non-aborted signal.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(AtomicU64::new(0)),
            notify: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    /// Returns the current monotonic panic epoch.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.state.load(Ordering::SeqCst) >> 1
    }

    /// Triggers abort immediately and wakes all waiting threads.
    pub fn trigger_abort(&self) {
        let _ = self
            .state
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |s| {
                Some((((s >> 1).wrapping_add(1)) << 1) | 1)
            });
        if let Ok(mut guard) = self.notify.0.lock() {
            *guard = true;
            self.notify.1.notify_all();
        }
    }

    /// Clears the abort flag for a fresh `Presenting.Auto` batch.
    pub fn reset(&self) {
        if let Ok(mut guard) = self.notify.0.lock() {
            let _ = self
                .state
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |s| Some(s & !1));
            *guard = false;
        }
    }

    /// Clears the abort flag only if no new panic arrived since `expected_epoch`.
    #[must_use]
    pub fn reset_if_epoch(&self, expected_epoch: u64) -> bool {
        if let Ok(mut guard) = self.notify.0.lock() {
            let res = self
                .state
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |s| {
                    if (s >> 1) == expected_epoch {
                        Some(s & !1)
                    } else {
                        None
                    }
                });
            if res.is_ok() {
                *guard = false;
                return true;
            }
        }
        false
    }

    /// Returns `true` if abort has been triggered.
    #[must_use]
    pub fn is_aborted(&self) -> bool {
        (self.state.load(Ordering::SeqCst) & 1) != 0
    }

    /// Sleeps up to `duration`, returning `true` immediately if aborted.
    #[must_use]
    pub fn wait_interruptible(&self, duration: Duration) -> bool {
        if self.is_aborted() {
            return true;
        }
        if duration.is_zero() {
            return self.is_aborted();
        }
        let Ok(guard) = self.notify.0.lock() else {
            return self.is_aborted();
        };
        let (guard, _) = match self
            .notify
            .1
            .wait_timeout_while(guard, duration, |aborted| !*aborted)
        {
            Ok(res) => res,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard || self.is_aborted()
    }
}

/// Deterministic/fast splitmix64 PRNG for `25–65 ms` inter-keystroke jitter.
#[derive(Debug)]
struct JitterRng {
    state: AtomicU64,
}

impl JitterRng {
    fn new_seeded() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x9E37_79B9_7F4A_7C15, |d| d.as_nanos() as u64);
        Self {
            state: AtomicU64::new(nanos | 1),
        }
    }

    fn next_in_range(&self, min_ms: u64, max_ms: u64) -> u64 {
        let lo = min_ms.min(max_ms);
        let hi = max_ms.max(min_ms);
        if lo == hi {
            return lo;
        }
        let mut z = self
            .state
            .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        lo + (z % (hi - lo + 1))
    }
}

/// Snapshot of a window's geometry, visibility, and DPI for preflight hit-testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendWindowSnapshot {
    pub hwnd: u64,
    pub is_visible: bool,
    pub is_minimized: bool,
    pub mapping: CoordinateMappingContext,
}

/// OS input backend trait enabling headless unit tests, fault injection, and benchmarks
/// without physical monitors or live `SendInput` side effects.
pub trait InputBackend: Send + Sync {
    fn foreground_hwnd(&self) -> Result<u64, DomainError>;
    fn window_snapshot(&self, hwnd: u64) -> Result<BackendWindowSnapshot, DomainError>;
    fn hit_test_root_hwnd(&self, point: PixelPoint) -> Result<u64, DomainError>;
    fn send_unicode_char(&self, ch: char) -> Result<(), DomainError>;
    fn send_mouse_click(&self, point: PixelPoint) -> Result<(), DomainError>;
    fn release_modifiers(&self) -> Result<(), DomainError>;
}

/// Target A Windows input adapter implementing [`InputPort`].
pub struct WindowsInputAdapter {
    backend: Arc<dyn InputBackend>,
    abort_signal: InterruptibleAbortSignal,
    jitter_min_ms: u64,
    jitter_max_ms: u64,
    rng: JitterRng,
}

impl WindowsInputAdapter {
    /// Creates a production `WindowsInputAdapter` using Win32 `SendInput` / `GetDpiForMonitor` / UIA
    /// on Windows, or a fail-closed headless stub on non-Windows.
    #[must_use]
    pub fn new(abort_signal: InterruptibleAbortSignal) -> Self {
        #[cfg(windows)]
        let backend: Arc<dyn InputBackend> = Arc::new(win32::Win32InputBackend);
        #[cfg(not(windows))]
        let backend: Arc<dyn InputBackend> = Arc::new(UnsupportedInputBackend);

        Self::with_backend(backend, abort_signal, (JITTER_MIN_MS, JITTER_MAX_MS))
    }

    /// Creates an adapter with an explicit backend and jitter bounds (for tests/benchmarks).
    #[must_use]
    pub fn with_backend(
        backend: Arc<dyn InputBackend>,
        abort_signal: InterruptibleAbortSignal,
        jitter_range_ms: (u64, u64),
    ) -> Self {
        Self {
            backend,
            abort_signal,
            jitter_min_ms: jitter_range_ms.0,
            jitter_max_ms: jitter_range_ms.1,
            rng: JitterRng::new_seeded(),
        }
    }

    /// Returns a clone of the shared interruptible abort signal.
    #[must_use]
    pub fn abort_signal(&self) -> InterruptibleAbortSignal {
        self.abort_signal.clone()
    }

    fn verify_foreground_matches(&self, expected_hwnd: u64) -> Result<(), DomainError> {
        if self.abort_signal.is_aborted() {
            return Err(DomainError::ContainmentAbort(AbortReason::PanicHotkey));
        }
        let actual = self.backend.foreground_hwnd()?;
        if actual == 0 || actual != expected_hwnd {
            return Err(DomainError::HwndMismatch { actual });
        }
        Ok(())
    }
}

impl InputPort for WindowsInputAdapter {
    fn foreground_hwnd(&self) -> Result<u64, DomainError> {
        self.backend.foreground_hwnd()
    }

    fn preflight_hit_test(
        &self,
        action: &ProposedAction,
        allowlist: &[u64],
    ) -> Result<u64, DomainError> {
        action.validate()?;
        if self.abort_signal.is_aborted() {
            return Err(DomainError::ContainmentAbort(AbortReason::PanicHotkey));
        }
        if allowlist.is_empty() {
            return Err(DomainError::HwndMismatch { actual: 0 });
        }

        let fg = self.backend.foreground_hwnd()?;
        if fg == 0 || !allowlist.contains(&fg) {
            return Err(DomainError::HwndMismatch { actual: fg });
        }

        let snap = self.backend.window_snapshot(fg)?;
        let coords = action
            .normalized_coords
            .unwrap_or(NormalizedCoords { x: 0.5, y: 0.5 });
        let target_point = map_normalized_to_physical(coords, &snap.mapping)?;
        let hit_hwnd = self.backend.hit_test_root_hwnd(target_point)?;

        validate_preflight_target(fg, hit_hwnd, snap.is_visible, snap.is_minimized, allowlist)
    }

    fn send_text_chunk(&mut self, hwnd: u64, chunk: &str) -> Result<(), DomainError> {
        if chunk.is_empty() {
            return Err(DomainError::EmptyBatchPayload);
        }
        self.verify_foreground_matches(hwnd)?;

        for ch in chunk.chars() {
            self.verify_foreground_matches(hwnd)?;
            self.backend.send_unicode_char(ch)?;

            let jitter_ms = self
                .rng
                .next_in_range(self.jitter_min_ms, self.jitter_max_ms);
            if self
                .abort_signal
                .wait_interruptible(Duration::from_millis(jitter_ms))
            {
                return Err(DomainError::ContainmentAbort(AbortReason::PanicHotkey));
            }
        }

        Ok(())
    }

    fn send_click(&mut self, hwnd: u64, coords: NormalizedCoords) -> Result<(), DomainError> {
        coords.validate()?;
        self.verify_foreground_matches(hwnd)?;

        let snap = self.backend.window_snapshot(hwnd)?;
        let point = map_normalized_to_physical(coords, &snap.mapping)?;
        let hit_hwnd = self.backend.hit_test_root_hwnd(point)?;
        validate_preflight_target(hwnd, hit_hwnd, snap.is_visible, snap.is_minimized, &[hwnd])?;

        self.verify_foreground_matches(hwnd)?;
        self.backend.send_mouse_click(point)
    }

    fn abort_and_flush(&mut self) -> Result<(), DomainError> {
        self.abort_signal.trigger_abort();
        self.backend.release_modifiers()
    }
}

#[cfg(not(windows))]
struct UnsupportedInputBackend;

#[cfg(not(windows))]
impl InputBackend for UnsupportedInputBackend {
    fn foreground_hwnd(&self) -> Result<u64, DomainError> {
        Err(DomainError::PortError(
            "Windows input backend is unavailable on non-Windows targets".to_string(),
        ))
    }

    fn window_snapshot(&self, _hwnd: u64) -> Result<BackendWindowSnapshot, DomainError> {
        Err(DomainError::PortError(
            "Windows input backend is unavailable on non-Windows targets".to_string(),
        ))
    }

    fn hit_test_root_hwnd(&self, _point: PixelPoint) -> Result<u64, DomainError> {
        Err(DomainError::PortError(
            "Windows input backend is unavailable on non-Windows targets".to_string(),
        ))
    }

    fn send_unicode_char(&self, _ch: char) -> Result<(), DomainError> {
        Err(DomainError::PortError(
            "Windows input backend is unavailable on non-Windows targets".to_string(),
        ))
    }

    fn send_mouse_click(&self, _point: PixelPoint) -> Result<(), DomainError> {
        Err(DomainError::PortError(
            "Windows input backend is unavailable on non-Windows targets".to_string(),
        ))
    }

    fn release_modifiers(&self) -> Result<(), DomainError> {
        Ok(())
    }
}

/// Checks whether OS input permissions, active input desktop, and COM/UIA readiness
/// are available (fail-closed `false` on non-Windows or any initialization failure).
#[must_use]
pub fn preflight_os_input_ready() -> bool {
    #[cfg(windows)]
    {
        win32::preflight_os_input_ready_win32()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns visible, non-minimized top-level target windows for the Target A allowlist picker.
#[must_use]
pub fn list_target_windows() -> Vec<TargetWindowInfo> {
    #[cfg(windows)]
    {
        win32::list_target_windows_win32()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Returns the current foreground `HWND` as `u64` (`0` if unavailable).
#[must_use]
pub fn get_foreground_hwnd_raw() -> u64 {
    #[cfg(windows)]
    {
        win32::foreground_hwnd_raw()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Handle to the global `Ctrl+Shift+Escape` panic abort hotkey listener thread.
pub struct PanicHotkeyListener {
    #[cfg(windows)]
    thread_id: u32,
    #[cfg(windows)]
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl PanicHotkeyListener {
    /// Starts the global `Ctrl+Shift+Escape` panic listener.
    ///
    /// On hotkey press, `abort_signal.trigger_abort()` runs immediately (`< 1 ms`),
    /// followed by `on_panic()` to purge buffers and transition `SessionFsm`.
    pub fn start<F>(
        abort_signal: InterruptibleAbortSignal,
        on_panic: F,
    ) -> Result<Self, DomainError>
    where
        F: Fn() + Send + Sync + 'static,
    {
        #[cfg(windows)]
        {
            win32::start_panic_hotkey_listener(abort_signal, Arc::new(on_panic))
        }
        #[cfg(not(windows))]
        {
            let _ = (abort_signal, on_panic);
            Ok(Self {})
        }
    }
}

#[cfg(windows)]
impl Drop for PanicHotkeyListener {
    fn drop(&mut self) {
        win32::stop_panic_hotkey_listener(self.thread_id, self.join_handle.take());
    }
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::thread;

    use core_domain::DomainError;
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, RPC_E_CHANGED_MODE};
    use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, SendInput, UnregisterHotKey, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
        KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_MENU, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetAncestor, GetClassNameW, GetForegroundWindow, GetMessageW,
        GetSystemMetrics, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsIconic,
        IsWindowVisible, PostThreadMessageW, WindowFromPoint, GA_ROOT, MSG, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_HOTKEY, WM_QUIT,
    };

    use super::{
        physical_to_virtual_screen_absolute, BackendWindowSnapshot, CoordinateMappingContext,
        InputBackend, InterruptibleAbortSignal, PanicHotkeyListener, PixelPoint, PixelRect,
        TargetWindowInfo, DEFAULT_DPI,
    };

    const PANIC_HOTKEY_ID: i32 = 0x4255_4C41; // 'BULA'

    struct ComInitGuard {
        should_uninit: bool,
    }

    impl ComInitGuard {
        fn init_mta() -> Result<Self, DomainError> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr.is_ok() {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(DomainError::PortError(format!(
                    "CoInitializeEx failed: 0x{:08x}",
                    hr.0
                )))
            }
        }
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) struct Win32InputBackend;

    pub(super) fn foreground_hwnd_raw() -> u64 {
        let hwnd = unsafe { GetForegroundWindow() };
        hwnd.0 as usize as u64
    }

    fn hwnd_from_u64(raw: u64) -> Result<HWND, DomainError> {
        if raw == 0 {
            return Err(DomainError::HwndMismatch { actual: 0 });
        }
        Ok(HWND(raw as usize as *mut c_void))
    }

    fn rect_to_pixel_rect(r: RECT) -> PixelRect {
        PixelRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }

    fn dpi_for_hwnd(hwnd: HWND) -> u32 {
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if monitor.is_invalid() {
            return DEFAULT_DPI;
        }
        let mut dpi_x: u32 = DEFAULT_DPI;
        let mut dpi_y: u32 = DEFAULT_DPI;
        let res = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        if res.is_ok() && dpi_x > 0 {
            dpi_x
        } else {
            DEFAULT_DPI
        }
    }

    fn focused_uia_rect() -> Option<PixelRect> {
        let _com = ComInitGuard::init_mta().ok()?;
        let automation: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()?;
        let focused = unsafe { automation.GetFocusedElement() }.ok()?;
        let rect = unsafe { focused.CurrentBoundingRectangle() }.ok()?;
        let px_rect = rect_to_pixel_rect(rect);
        if px_rect.is_valid() {
            Some(px_rect)
        } else {
            None
        }
    }

    impl InputBackend for Win32InputBackend {
        fn foreground_hwnd(&self) -> Result<u64, DomainError> {
            Ok(foreground_hwnd_raw())
        }

        fn window_snapshot(&self, hwnd_raw: u64) -> Result<BackendWindowSnapshot, DomainError> {
            let hwnd = hwnd_from_u64(hwnd_raw)?;
            let is_visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
            let is_minimized = unsafe { IsIconic(hwnd) }.as_bool();
            let mut win_rect = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut win_rect) }.map_err(|e| {
                DomainError::PortError(format!("GetWindowRect failed for HWND {hwnd_raw}: {e}"))
            })?;

            let monitor_dpi = dpi_for_hwnd(hwnd);
            let uia_rect = focused_uia_rect();

            Ok(BackendWindowSnapshot {
                hwnd: hwnd_raw,
                is_visible,
                is_minimized,
                mapping: CoordinateMappingContext {
                    monitor_dpi,
                    window_rect: rect_to_pixel_rect(win_rect),
                    uia_rect,
                },
            })
        }

        fn hit_test_root_hwnd(&self, point: PixelPoint) -> Result<u64, DomainError> {
            let pt = POINT {
                x: point.x,
                y: point.y,
            };
            let hit = unsafe { WindowFromPoint(pt) };
            if hit.0.is_null() {
                return Ok(0);
            }
            let root = unsafe { GetAncestor(hit, GA_ROOT) };
            let target = if root.0.is_null() { hit } else { root };
            Ok(target.0 as usize as u64)
        }

        fn send_unicode_char(&self, ch: char) -> Result<(), DomainError> {
            let mut utf16 = [0u16; 2];
            let units = ch.encode_utf16(&mut utf16);
            let mut inputs = Vec::with_capacity(units.len() * 2);

            for &unit in units.iter() {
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

            let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
            if sent as usize != inputs.len() {
                return Err(DomainError::PortError(format!(
                    "SendInput dispatched {sent} of {} keyboard events",
                    inputs.len()
                )));
            }
            Ok(())
        }

        fn send_mouse_click(&self, point: PixelPoint) -> Result<(), DomainError> {
            let v_rect = PixelRect {
                left: unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) },
                top: unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) },
                right: unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) }
                    + unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) },
                bottom: unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) }
                    + unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) },
            };
            let (abs_x, abs_y) = physical_to_virtual_screen_absolute(point, v_rect)?;

            let inputs = [
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: abs_x,
                            dy: abs_y,
                            mouseData: 0,
                            dwFlags: MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: abs_x,
                            dy: abs_y,
                            mouseData: 0,
                            dwFlags: MOUSEEVENTF_LEFTDOWN,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: abs_x,
                            dy: abs_y,
                            mouseData: 0,
                            dwFlags: MOUSEEVENTF_LEFTUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
            ];

            let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
            if sent as usize != inputs.len() {
                return Err(DomainError::PortError(format!(
                    "SendInput dispatched {sent} of {} mouse events",
                    inputs.len()
                )));
            }
            Ok(())
        }

        fn release_modifiers(&self) -> Result<(), DomainError> {
            let modifiers = [VK_SHIFT, VK_CONTROL, VK_MENU];
            let inputs: Vec<INPUT> = modifiers
                .into_iter()
                .map(|vk| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: vk,
                            wScan: 0,
                            dwFlags: KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                })
                .collect();
            let _ = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
            Ok(())
        }
    }

    pub(super) fn preflight_os_input_ready_win32() -> bool {
        let Ok(_com) = ComInitGuard::init_mta() else {
            return false;
        };
        let uia_ok = unsafe {
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        }
        .is_ok();
        let desktop_ok = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) } > 0
            && unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) } > 0;
        uia_ok && desktop_ok
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let windows_out = &mut *(lparam.0 as *mut Vec<TargetWindowInfo>);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let is_minimized = IsIconic(hwnd).as_bool();
        if is_minimized {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        if title_len <= 0 {
            return BOOL(1);
        }
        let mut title_buf = vec![0u16; (title_len as usize) + 1];
        let copied = GetWindowTextW(hwnd, &mut title_buf);
        if copied <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&title_buf[..copied as usize]);

        let mut class_buf = [0u16; 128];
        let class_len = GetClassNameW(hwnd, &mut class_buf);
        let class_name = if class_len > 0 {
            String::from_utf16_lossy(&class_buf[..class_len as usize])
        } else {
            String::new()
        };

        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        let px_rect = rect_to_pixel_rect(rect);
        if !px_rect.is_valid() {
            return BOOL(1);
        }

        windows_out.push(TargetWindowInfo {
            hwnd: hwnd.0 as usize as u64,
            title,
            class_name,
            rect: px_rect,
            is_visible: true,
            is_minimized: false,
        });
        BOOL(1)
    }

    pub(super) fn list_target_windows_win32() -> Vec<TargetWindowInfo> {
        let mut out: Vec<TargetWindowInfo> = Vec::new();
        let ptr = (&mut out as *mut Vec<TargetWindowInfo>) as isize;
        let _ = unsafe { EnumWindows(Some(enum_windows_proc), LPARAM(ptr)) };
        out
    }

    pub(super) fn start_panic_hotkey_listener(
        abort_signal: InterruptibleAbortSignal,
        on_panic: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<PanicHotkeyListener, DomainError> {
        let (tx, rx) = mpsc::channel::<Result<u32, String>>();

        let join_handle = thread::Builder::new()
            .name("bulaba-panic-hotkey".to_string())
            .spawn(move || {
                let tid = unsafe { GetCurrentThreadId() };
                if let Err(err) = unsafe {
                    RegisterHotKey(
                        None,
                        PANIC_HOTKEY_ID,
                        MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                        VK_ESCAPE.0 as u32,
                    )
                } {
                    let _ = tx.send(Err(format!("RegisterHotKey(Ctrl+Shift+Esc) failed: {err}")));
                    return;
                }

                let _ = tx.send(Ok(tid));
                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == PANIC_HOTKEY_ID {
                        abort_signal.trigger_abort();
                        on_panic();
                    }
                }
                let _ = unsafe { UnregisterHotKey(None, PANIC_HOTKEY_ID) };
            })
            .map_err(|e| {
                DomainError::PortError(format!("failed to spawn panic hotkey thread: {e}"))
            })?;

        let thread_id = rx
            .recv()
            .map_err(|e| DomainError::PortError(format!("panic hotkey startup failed: {e}")))?
            .map_err(DomainError::PortError)?;

        Ok(PanicHotkeyListener {
            thread_id,
            join_handle: Some(join_handle),
        })
    }

    pub(super) fn stop_panic_hotkey_listener(
        thread_id: u32,
        join_handle: Option<thread::JoinHandle<()>>,
    ) {
        if thread_id != 0 {
            let _ =
                unsafe { PostThreadMessageW(thread_id, WM_QUIT, Default::default(), LPARAM(0)) };
        }
        if let Some(handle) = join_handle {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::Mutex;
    use std::time::Instant;

    use core_domain::clock::MonotonicClock;
    use core_domain::policy::CapabilityTokenClaims;
    use core_domain::policy::{
        BatchDispatchError, BatchStepOutcome, ExecutionPolicyGate, StatefulBatchDispatcher,
    };
    use core_domain::ports::{ActionType, TokenVerifier};

    use super::*;

    struct FixedVerifier {
        allowlist: Vec<u64>,
    }

    impl TokenVerifier for FixedVerifier {
        fn verify(
            &self,
            _raw_token: &str,
            now_ms: u64,
        ) -> Result<CapabilityTokenClaims, DomainError> {
            Ok(CapabilityTokenClaims {
                session_id: "sess-1".to_string(),
                issued_at_ms: now_ms.saturating_sub(100),
                expires_at_ms: now_ms + 60_000,
                hwnd_allowlist: self.allowlist.clone(),
                nonce: "nonce-1".to_string(),
            })
        }
    }

    struct FixedClock(u64);
    impl MonotonicClock for FixedClock {
        fn now_ms(&self) -> u64 {
            self.0
        }
    }

    struct MockInputBackend {
        fg_hwnd: AtomicU64,
        hit_hwnd: AtomicU64,
        visible: AtomicBool,
        minimized: AtomicBool,
        mapping: CoordinateMappingContext,
        typed_chars: Mutex<Vec<(u64, char)>>,
        clicks: Mutex<Vec<PixelPoint>>,
        modifiers_released: AtomicUsize,
        switch_fg_after_chars: Option<(usize, u64)>,
    }

    impl MockInputBackend {
        fn new(hwnd: u64, mapping: CoordinateMappingContext) -> Self {
            Self {
                fg_hwnd: AtomicU64::new(hwnd),
                hit_hwnd: AtomicU64::new(hwnd),
                visible: AtomicBool::new(true),
                minimized: AtomicBool::new(false),
                mapping,
                typed_chars: Mutex::new(Vec::new()),
                clicks: Mutex::new(Vec::new()),
                modifiers_released: AtomicUsize::new(0),
                switch_fg_after_chars: None,
            }
        }
    }

    impl InputBackend for MockInputBackend {
        fn foreground_hwnd(&self) -> Result<u64, DomainError> {
            Ok(self.fg_hwnd.load(AtomicOrdering::SeqCst))
        }

        fn window_snapshot(&self, hwnd: u64) -> Result<BackendWindowSnapshot, DomainError> {
            Ok(BackendWindowSnapshot {
                hwnd,
                is_visible: self.visible.load(AtomicOrdering::SeqCst),
                is_minimized: self.minimized.load(AtomicOrdering::SeqCst),
                mapping: self.mapping,
            })
        }

        fn hit_test_root_hwnd(&self, _point: PixelPoint) -> Result<u64, DomainError> {
            Ok(self.hit_hwnd.load(AtomicOrdering::SeqCst))
        }

        fn send_unicode_char(&self, ch: char) -> Result<(), DomainError> {
            let fg = self.fg_hwnd.load(AtomicOrdering::SeqCst);
            let mut guard = self.typed_chars.lock().expect("typed_chars lock");
            guard.push((fg, ch));
            if let Some((threshold, new_hwnd)) = self.switch_fg_after_chars {
                if guard.len() == threshold {
                    self.fg_hwnd.store(new_hwnd, AtomicOrdering::SeqCst);
                }
            }
            Ok(())
        }

        fn send_mouse_click(&self, point: PixelPoint) -> Result<(), DomainError> {
            self.clicks.lock().expect("clicks lock").push(point);
            Ok(())
        }

        fn release_modifiers(&self) -> Result<(), DomainError> {
            self.modifiers_released.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn dpi_and_chrome_zoom_matrix_stays_under_3px_error() {
        let dpis = [96u32, 120, 144, 192]; // 100%, 125%, 150%, 200%
        let zooms = [0.80_f64, 1.00, 1.25]; // 80%, 100%, 125%

        for &dpi in &dpis {
            for &zoom in &zooms {
                let scale = (f64::from(dpi) / 96.0) * zoom;
                let logical_x = 320.0;
                let logical_y = 180.0;
                let mapped = map_logical_to_physical(logical_x, logical_y, dpi, zoom)
                    .expect("logical to physical");
                let expected_x = (logical_x * scale).round() as i32;
                let expected_y = (logical_y * scale).round() as i32;

                assert!((mapped.x - expected_x).abs() < MAX_TARGETING_ERROR_PX);
                assert!((mapped.y - expected_y).abs() < MAX_TARGETING_ERROR_PX);

                // Verify normalized UIA rect mapping at scaled dimensions
                let uia_rect = PixelRect {
                    left: (100.0 * scale).round() as i32,
                    top: (50.0 * scale).round() as i32,
                    right: (900.0 * scale).round() as i32,
                    bottom: (650.0 * scale).round() as i32,
                };
                let ctx = CoordinateMappingContext {
                    monitor_dpi: dpi,
                    window_rect: PixelRect {
                        left: 0,
                        top: 0,
                        right: (1280.0 * scale).round() as i32,
                        bottom: (800.0 * scale).round() as i32,
                    },
                    uia_rect: Some(uia_rect),
                };
                let pt = map_normalized_to_physical(NormalizedCoords { x: 0.5, y: 0.25 }, &ctx)
                    .expect("normalized to physical");
                let exp_px = uia_rect.left + (0.5 * f64::from(uia_rect.width())).round() as i32;
                let exp_py = uia_rect.top + (0.25 * f64::from(uia_rect.height())).round() as i32;
                assert!((pt.x - exp_px).abs() < MAX_TARGETING_ERROR_PX);
                assert!((pt.y - exp_py).abs() < MAX_TARGETING_ERROR_PX);
            }
        }
    }

    #[test]
    fn preflight_hit_test_rejects_occluded_minimized_and_unlisted_hwnds() {
        let ctx = CoordinateMappingContext {
            monitor_dpi: 144,
            window_rect: PixelRect {
                left: 0,
                top: 0,
                right: 1200,
                bottom: 800,
            },
            uia_rect: None,
        };
        let backend = Arc::new(MockInputBackend::new(1001, ctx));
        let mut adapter = WindowsInputAdapter::with_backend(
            backend.clone(),
            InterruptibleAbortSignal::new(),
            (0, 0),
        );

        let action = ProposedAction {
            action_type: ActionType::Click,
            target_hint: "Submit".to_string(),
            normalized_coords: Some(NormalizedCoords { x: 0.5, y: 0.5 }),
            text_payload: None,
        };

        // 1. Valid allowlisted foreground & hit HWND succeeds
        assert_eq!(
            adapter.preflight_hit_test(&action, &[1001]).expect("valid"),
            1001
        );
        adapter
            .send_click(1001, NormalizedCoords { x: 0.5, y: 0.5 })
            .expect("click");
        assert_eq!(backend.clicks.lock().expect("clicks").len(), 1);

        // 2. Occluded by another window (hit_hwnd != fg_hwnd)
        backend.hit_hwnd.store(9999, AtomicOrdering::SeqCst);
        assert!(matches!(
            adapter.preflight_hit_test(&action, &[1001]),
            Err(DomainError::HwndMismatch { actual: 9999 })
        ));
        backend.hit_hwnd.store(1001, AtomicOrdering::SeqCst);

        // 3. Minimized window rejected
        backend.minimized.store(true, AtomicOrdering::SeqCst);
        assert!(matches!(
            adapter.preflight_hit_test(&action, &[1001]),
            Err(DomainError::HwndMismatch { actual: 1001 })
        ));
        backend.minimized.store(false, AtomicOrdering::SeqCst);

        // 4. Unlisted foreground HWND rejected
        assert!(matches!(
            adapter.preflight_hit_test(&action, &[2002]),
            Err(DomainError::HwndMismatch { actual: 1001 })
        ));
    }

    #[test]
    fn per_chunk_hwnd_fault_injection_aborts_with_zero_chars_leaked_to_new_window() {
        let ctx = CoordinateMappingContext {
            monitor_dpi: 96,
            window_rect: PixelRect {
                left: 0,
                top: 0,
                right: 1000,
                bottom: 700,
            },
            uia_rect: None,
        };
        let mut backend_raw = MockInputBackend::new(42, ctx);
        // Switch foreground HWND to 999 right after chunk 1 (20 chars) finishes.
        backend_raw.switch_fg_after_chars = Some((20, 999));
        let backend = Arc::new(backend_raw);

        let mut adapter = WindowsInputAdapter::with_backend(
            backend.clone(),
            InterruptibleAbortSignal::new(),
            (0, 0),
        );

        let mut gate = ExecutionPolicyGate::new();
        let verifier = FixedVerifier {
            allowlist: vec![42],
        };
        let clock = FixedClock(1_000);
        gate.validate_and_activate_token(&verifier, "tok", 1_000)
            .expect("activate");

        let payload = "12345678901234567890ABCDEFGHIJKLMNOPQRST"; // 40 chars -> 20 + 20 (chunk_max=25 -> 25 + 15)
        let mut dispatcher =
            StatefulBatchDispatcher::new_for_gate(payload, &gate).expect("dispatcher");

        // First chunk (25 chars) dispatches; backend switches fg_hwnd after 20th char,
        // so the 21st char immediately catches the HWND switch with 0 chars leaked to 999!
        let step1 = dispatcher.dispatch_next(&mut gate, &mut adapter, &clock);
        assert!(matches!(
            step1,
            Err(BatchDispatchError::ContainmentAbort {
                reason: AbortReason::HwndMismatch,
                ..
            })
        ));
        assert_eq!(dispatcher.remaining_chunks(), 0);

        let typed = backend.typed_chars.lock().expect("typed");
        assert!(typed.iter().all(|(hwnd, _)| *hwnd == 42));
        assert_eq!(typed.len(), 20);
    }

    #[test]
    fn panic_abort_interrupts_jitter_in_under_50ms_across_1000_iterations() {
        let signal = InterruptibleAbortSignal::new();
        let mut max_ms = 0u128;

        for _ in 0..1_000 {
            signal.reset();
            let worker_signal = signal.clone();
            let start = Instant::now();
            let handle = std::thread::spawn(move || {
                let aborted = worker_signal.wait_interruptible(Duration::from_millis(65));
                assert!(aborted);
            });
            // Trigger abort immediately from main thread.
            signal.trigger_abort();
            handle.join().expect("join");
            let elapsed = start.elapsed().as_millis();
            if elapsed > max_ms {
                max_ms = elapsed;
            }
            assert!(
                elapsed < 50,
                "panic abort exceeded 50ms budget: {elapsed}ms"
            );
        }
        assert!(max_ms < 50);
    }

    #[test]
    fn batch_dispatcher_completes_multi_chunk_payload_on_consistent_hwnd() {
        let ctx = CoordinateMappingContext {
            monitor_dpi: 120,
            window_rect: PixelRect {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 720,
            },
            uia_rect: None,
        };
        let backend = Arc::new(MockInputBackend::new(77, ctx));
        let mut adapter = WindowsInputAdapter::with_backend(
            backend.clone(),
            InterruptibleAbortSignal::new(),
            (0, 0),
        );

        let mut gate = ExecutionPolicyGate::new();
        let verifier = FixedVerifier {
            allowlist: vec![77],
        };
        let clock = FixedClock(2_000);
        gate.validate_and_activate_token(&verifier, "tok", 2_000)
            .expect("activate");

        let payload = "Hello Bulaba! This is a 40+ char payload.";
        let mut dispatcher =
            StatefulBatchDispatcher::new_for_gate(payload, &gate).expect("dispatcher");

        let step1 = dispatcher
            .dispatch_next(&mut gate, &mut adapter, &clock)
            .expect("step1");
        assert!(matches!(step1, BatchStepOutcome::Dispatched { .. }));

        let step2 = dispatcher
            .dispatch_next(&mut gate, &mut adapter, &clock)
            .expect("step2");
        assert_eq!(step2, BatchStepOutcome::Completed);

        let typed: String = backend
            .typed_chars
            .lock()
            .expect("typed")
            .iter()
            .map(|(_, c)| *c)
            .collect();
        assert_eq!(typed, payload);
    }
}

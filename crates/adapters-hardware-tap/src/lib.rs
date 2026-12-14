//! Read-only hardware tap adapters for Build Target B.
//!
//! This crate is linked **only** by `build-target-b`. It contains zero OS input
//! injection APIs (`SendInput`, `SetWindowsHookEx`, `CGEventPost`, `uinput`)
//! and never depends on `Win32_UI_WindowsAndMessaging`.

pub mod credentials;
pub mod uvc_uac;

pub use credentials::HardwareCredentialProvider;
pub use uvc_uac::{
    compute_tap_status, is_black_frame, resample_i16_to_16khz_mono_i16, HardwareTapAudioAdapter,
    HardwareTapReport, HardwareTapScreenAdapter, HardwareTapStatus, RawUvcFrame,
    SyntheticUacBackend, SyntheticUvcBackend, UacAudioBackend, UvcFrameBackend,
};

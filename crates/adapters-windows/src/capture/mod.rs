//! DXGI Desktop Duplication (`ScreenPort`) and WASAPI Loopback (`AudioPort`) adapters.
//!
//! Hardware-free deterministic unit tests use synthetic sources; live desktop
//! capture tests are gated behind `#[ignore]`.

use core_domain::buffers::{VideoFrame, AUDIO_SAMPLE_RATE_HZ};
use core_domain::ports::{AudioPort, ScreenPort};
use core_domain::DomainError;

/// Stateful linear resampler that preserves fractional source phase and boundary samples
/// across consecutive WASAPI packets while keeping the `16 kHz` exact-rate path unchanged.
#[derive(Debug, Clone)]
pub struct StreamingResampler {
    src_rate: u32,
    pos: f64,
    prev_sample: Option<f32>,
}

impl StreamingResampler {
    /// Creates a new [`StreamingResampler`] for `src_rate` Hz input.
    #[must_use]
    pub const fn new(src_rate: u32) -> Self {
        Self {
            src_rate,
            pos: 0.0,
            prev_sample: None,
        }
    }

    /// Resets fractional phase and boundary state (e.g., on silent/gap packets).
    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.prev_sample = None;
    }

    /// Downmixes and resamples interleaved `f32` PCM (`channels >= 1`) to `16 kHz` mono `i16`.
    pub fn push_f32(&mut self, interleaved: &[f32], channels: usize) -> Vec<i16> {
        let Some(mono) = downmix_f32_to_mono(interleaved, channels) else {
            return Vec::new();
        };
        self.process_mono(&mono)
    }

    /// Downmixes and resamples interleaved `i16` PCM (`channels >= 1`) to `16 kHz` mono `i16`.
    pub fn push_i16(&mut self, interleaved: &[i16], channels: usize) -> Vec<i16> {
        let Some(mono) = downmix_i16_to_mono(interleaved, channels) else {
            return Vec::new();
        };
        self.process_mono(&mono)
    }

    fn process_mono(&mut self, mono: &[f32]) -> Vec<i16> {
        if mono.is_empty() || self.src_rate == 0 {
            return Vec::new();
        }

        if self.src_rate == AUDIO_SAMPLE_RATE_HZ {
            self.prev_sample = mono.last().copied();
            self.pos = 0.0;
            return mono
                .iter()
                .map(|&s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
                .collect();
        }

        let ratio = f64::from(self.src_rate) / f64::from(AUDIO_SAMPLE_RATE_HZ);
        let has_prev = self.prev_sample.is_some();
        let total_len = mono.len() + usize::from(has_prev);
        if total_len < 2 {
            self.prev_sample = mono.last().copied();
            return Vec::new();
        }

        let sample_at = |idx: usize| -> f32 {
            if has_prev {
                if idx == 0 {
                    self.prev_sample.unwrap_or(0.0)
                } else {
                    mono[idx - 1]
                }
            } else {
                mono[idx]
            }
        };

        let mut out = Vec::with_capacity(
            ((mono.len() as u64 * u64::from(AUDIO_SAMPLE_RATE_HZ)) / u64::from(self.src_rate))
                as usize
                + 1,
        );

        let max_idx0 = total_len - 2;
        while self.pos >= 0.0 {
            let idx0 = self.pos.floor() as usize;
            if idx0 > max_idx0 {
                break;
            }
            let frac = (self.pos - (idx0 as f64)) as f32;
            let s0 = sample_at(idx0);
            let s1 = sample_at(idx0 + 1);
            let sample = s0 + (s1 - s0) * frac;
            out.push((sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16);
            self.pos += ratio;
        }

        self.pos -= (total_len - 1) as f64;
        self.prev_sample = mono.last().copied();
        out
    }
}

fn downmix_f32_to_mono(interleaved: &[f32], channels: usize) -> Option<Vec<f32>> {
    if interleaved.is_empty() || channels == 0 {
        return None;
    }
    let frame_count = interleaved.len() / channels;
    if frame_count == 0 {
        return None;
    }
    let mut mono = Vec::with_capacity(frame_count);
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        mono.push((sum / (channels as f32)).clamp(-1.0, 1.0));
    }
    Some(mono)
}

fn downmix_i16_to_mono(interleaved: &[i16], channels: usize) -> Option<Vec<f32>> {
    if interleaved.is_empty() || channels == 0 {
        return None;
    }
    let frame_count = interleaved.len() / channels;
    if frame_count == 0 {
        return None;
    }
    let mut mono = Vec::with_capacity(frame_count);
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().map(|&s| f32::from(s) / 32_768.0).sum();
        mono.push((sum / (channels as f32)).clamp(-1.0, 1.0));
    }
    Some(mono)
}

/// Downmixes interleaved `f32` PCM (`channels >= 1`, `src_rate > 0`) to `16 kHz` mono `i16`.
#[must_use]
pub fn resample_f32_to_16khz_mono_i16(
    interleaved: &[f32],
    channels: usize,
    src_rate: u32,
) -> Vec<i16> {
    if src_rate == 0 {
        return Vec::new();
    }
    let Some(mono) = downmix_f32_to_mono(interleaved, channels) else {
        return Vec::new();
    };
    resample_mono_f32_to_16khz_i16(&mono, src_rate)
}

/// Downmixes interleaved `i16` PCM (`channels >= 1`, `src_rate > 0`) to `16 kHz` mono `i16`.
#[must_use]
pub fn resample_i16_to_16khz_mono_i16(
    interleaved: &[i16],
    channels: usize,
    src_rate: u32,
) -> Vec<i16> {
    if src_rate == 0 {
        return Vec::new();
    }
    let Some(mono) = downmix_i16_to_mono(interleaved, channels) else {
        return Vec::new();
    };
    resample_mono_f32_to_16khz_i16(&mono, src_rate)
}

fn resample_mono_f32_to_16khz_i16(mono: &[f32], src_rate: u32) -> Vec<i16> {
    StreamingResampler::new(src_rate).process_mono(mono)
}

/// Deterministic synthetic [`ScreenPort`] for CI and unit tests.
#[derive(Debug, Clone)]
pub struct SyntheticScreenSource {
    width: u32,
    height: u32,
    sequence_id: u64,
    fill_byte: u8,
}

impl SyntheticScreenSource {
    #[must_use]
    pub const fn new(width: u32, height: u32, fill_byte: u8) -> Self {
        Self {
            width,
            height,
            sequence_id: 0,
            fill_byte,
        }
    }
}

impl ScreenPort for SyntheticScreenSource {
    fn capture_frame(&mut self, now_ms: u64) -> Result<VideoFrame, DomainError> {
        self.sequence_id += 1;
        let byte_len = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4)
            .min(1024);
        Ok(VideoFrame {
            sequence_id: self.sequence_id,
            timestamp_ms: now_ms,
            width: self.width,
            height: self.height,
            data: vec![self.fill_byte; byte_len],
        })
    }
}

/// Deterministic synthetic [`AudioPort`] for CI and unit tests.
#[derive(Debug, Clone)]
pub struct SyntheticAudioSource {
    chunk_samples: Vec<i16>,
}

impl SyntheticAudioSource {
    #[must_use]
    pub fn new(chunk_samples: Vec<i16>) -> Self {
        Self { chunk_samples }
    }
}

impl AudioPort for SyntheticAudioSource {
    fn read_pcm_samples(&mut self, _now_ms: u64) -> Result<Vec<i16>, DomainError> {
        Ok(self.chunk_samples.clone())
    }
}

/// Windows DXGI Desktop Duplication & WASAPI Loopback implementations.
#[cfg(windows)]
pub mod win32 {
    use std::ffi::c_void;

    use core_domain::buffers::VideoFrame;
    use core_domain::ports::{AudioPort, ScreenPort};
    use core_domain::DomainError;
    use windows::core::{Interface, HRESULT};
    use windows::Win32::Foundation::{HMODULE, RPC_E_CHANGED_MODE};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
        D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::{
        IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST,
        DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    };
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };

    use super::{resample_f32_to_16khz_mono_i16, resample_i16_to_16khz_mono_i16};

    struct FrameReleaseGuard<'a>(&'a IDXGIOutputDuplication);

    impl Drop for FrameReleaseGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Matches a successful `AcquireNextFrame` call on `self.0`.
            unsafe {
                let _ = self.0.ReleaseFrame();
            }
        }
    }

    /// Non-blocking DXGI Desktop Duplication adapter implementing [`ScreenPort`].
    pub struct DxgiScreenAdapter {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        duplication: Option<IDXGIOutputDuplication>,
        staging: Option<ID3D11Texture2D>,
        staging_dims: (u32, u32),
        output_index: u32,
        sequence_id: u64,
        last_frame: Option<VideoFrame>,
    }

    impl DxgiScreenAdapter {
        /// Initializes D3D11 device + DXGI Output Duplication for `output_index` (0 = primary).
        pub fn new(output_index: u32) -> Result<Self, DomainError> {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;

            // SAFETY: Valid pointers passed to `D3D11CreateDevice`.
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .map_err(|err| {
                    DomainError::PortError(format!("D3D11CreateDevice failed: {err}"))
                })?;
            }

            let device = device.ok_or_else(|| {
                DomainError::PortError("D3D11CreateDevice returned null device".to_string())
            })?;
            let context = context.ok_or_else(|| {
                DomainError::PortError("D3D11CreateDevice returned null context".to_string())
            })?;

            let duplication = Self::create_duplication(&device, output_index)?;

            Ok(Self {
                device,
                context,
                duplication: Some(duplication),
                staging: None,
                staging_dims: (0, 0),
                output_index,
                sequence_id: 0,
                last_frame: None,
            })
        }

        fn create_duplication(
            device: &ID3D11Device,
            output_index: u32,
        ) -> Result<IDXGIOutputDuplication, DomainError> {
            // SAFETY: Valid COM interface queries on `device`.
            unsafe {
                let dxgi_device: IDXGIDevice = device
                    .cast()
                    .map_err(|err| DomainError::PortError(format!("IDXGIDevice cast: {err}")))?;
                let adapter = dxgi_device
                    .GetAdapter()
                    .map_err(|err| DomainError::PortError(format!("GetAdapter failed: {err}")))?;
                let output = adapter.EnumOutputs(output_index).map_err(|err| {
                    DomainError::PortError(format!("EnumOutputs({output_index}) failed: {err}"))
                })?;
                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|err| DomainError::PortError(format!("IDXGIOutput1 cast: {err}")))?;
                output1
                    .DuplicateOutput(device)
                    .map_err(|err| DomainError::PortError(format!("DuplicateOutput failed: {err}")))
            }
        }

        fn ensure_staging(
            &mut self,
            src_desc: &D3D11_TEXTURE2D_DESC,
        ) -> Result<&ID3D11Texture2D, DomainError> {
            if self.staging.is_none() || self.staging_dims != (src_desc.Width, src_desc.Height) {
                let mut desc = *src_desc;
                desc.Width = src_desc.Width;
                desc.Height = src_desc.Height;
                desc.MipLevels = 1;
                desc.ArraySize = 1;
                desc.SampleDesc.Count = 1;
                desc.SampleDesc.Quality = 0;
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.MiscFlags = 0;

                let mut tex: Option<ID3D11Texture2D> = None;
                // SAFETY: Valid `D3D11_TEXTURE2D_DESC` passed to `CreateTexture2D`.
                unsafe {
                    self.device
                        .CreateTexture2D(&desc, None, Some(&mut tex))
                        .map_err(|err| {
                            DomainError::PortError(format!("CreateTexture2D staging failed: {err}"))
                        })?;
                }
                self.staging = tex;
                self.staging_dims = (src_desc.Width, src_desc.Height);
            }

            self.staging.as_ref().ok_or_else(|| {
                DomainError::PortError("staging texture missing after creation".to_string())
            })
        }

        /// Non-blocking `AcquireNextFrame(0, ...)` capture.
        ///
        /// Returns `Ok(None)` on `DXGI_ERROR_WAIT_TIMEOUT` and re-initializes
        /// `IDXGIOutputDuplication` on `DXGI_ERROR_ACCESS_LOST`.
        pub fn try_capture_frame(
            &mut self,
            now_ms: u64,
        ) -> Result<Option<VideoFrame>, DomainError> {
            if self.duplication.is_none() {
                self.duplication = Some(Self::create_duplication(&self.device, self.output_index)?);
            }

            let duplication = self
                .duplication
                .as_ref()
                .ok_or_else(|| DomainError::PortError("DXGI duplication missing".to_string()))?
                .clone();

            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut desktop_resource = None;

            // SAFETY: Valid output pointers passed to `AcquireNextFrame(0, ...)`.
            let acquire_res =
                unsafe { duplication.AcquireNextFrame(0, &mut frame_info, &mut desktop_resource) };

            if let Err(err) = acquire_res {
                if err.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(None);
                }
                if err.code() == DXGI_ERROR_ACCESS_LOST {
                    tracing::warn!("DXGI_ERROR_ACCESS_LOST observed; reinitializing duplication");
                    drop(duplication);
                    self.duplication = None;
                    self.duplication =
                        Some(Self::create_duplication(&self.device, self.output_index)?);
                    return Ok(None);
                }
                return Err(DomainError::PortError(format!(
                    "AcquireNextFrame failed: {err}"
                )));
            }

            let _release_guard = FrameReleaseGuard(&duplication);

            let resource = desktop_resource.ok_or_else(|| {
                DomainError::PortError("AcquireNextFrame succeeded with null resource".to_string())
            })?;

            // SAFETY: Valid DXGI desktop texture resource mapped via staging texture.
            let (width, height, data) = unsafe {
                let src_tex: ID3D11Texture2D = resource.cast().map_err(|err| {
                    DomainError::PortError(format!("ID3D11Texture2D cast failed: {err}"))
                })?;
                let mut src_desc = D3D11_TEXTURE2D_DESC::default();
                src_tex.GetDesc(&mut src_desc);

                let staging = self.ensure_staging(&src_desc)?.clone();
                self.context.CopyResource(&staging, &src_tex);

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|err| DomainError::PortError(format!("staging Map failed: {err}")))?;

                let row_bytes = (src_desc.Width as usize).saturating_mul(4);
                let total_bytes = row_bytes.saturating_mul(src_desc.Height as usize);
                let mut pixels = Vec::with_capacity(total_bytes);
                let pitch = mapped.RowPitch as usize;
                let base_ptr = mapped.pData.cast::<u8>();

                if !base_ptr.is_null() && pitch >= row_bytes {
                    for row in 0..(src_desc.Height as usize) {
                        let row_ptr = base_ptr.add(row * pitch);
                        let slice = std::slice::from_raw_parts(row_ptr, row_bytes);
                        pixels.extend_from_slice(slice);
                    }
                }

                self.context.Unmap(&staging, 0);
                (src_desc.Width, src_desc.Height, pixels)
            };

            self.sequence_id += 1;
            let frame = VideoFrame {
                sequence_id: self.sequence_id,
                timestamp_ms: now_ms,
                width,
                height,
                data,
            };
            self.last_frame = Some(frame.clone());
            Ok(Some(frame))
        }
    }

    // SAFETY: `DxgiScreenAdapter` owns its D3D11/DXGI COM pointers exclusively and
    // `ScreenPort::capture_frame(&mut self, ...)` requires `&mut self`, so it is safe to move across threads.
    unsafe impl Send for DxgiScreenAdapter {}

    impl ScreenPort for DxgiScreenAdapter {
        fn capture_frame(&mut self, now_ms: u64) -> Result<VideoFrame, DomainError> {
            if let Some(frame) = self.try_capture_frame(now_ms)? {
                return Ok(frame);
            }
            if let Some(prev) = &self.last_frame {
                return Ok(prev.clone());
            }
            self.sequence_id += 1;
            Ok(VideoFrame {
                sequence_id: self.sequence_id,
                timestamp_ms: now_ms,
                width: 0,
                height: 0,
                data: Vec::new(),
            })
        }
    }

    /// WASAPI Loopback capture adapter implementing [`AudioPort`].
    pub struct WasapiLoopbackAdapter {
        _audio_client: IAudioClient,
        capture_client: IAudioCaptureClient,
        channels: usize,
        sample_rate: u32,
        bits_per_sample: u16,
        is_float: bool,
        resampler: super::StreamingResampler,
        com_initialized_here: bool,
        init_thread: std::thread::ThreadId,
    }

    // SAFETY: `WasapiLoopbackAdapter` initializes COM in MTA (`COINIT_MULTITHREADED`) and
    // `AudioPort::read_pcm_samples(&mut self, ...)` requires `&mut self`; `Drop` only calls
    // `CoUninitialize` when dropped on `init_thread`.
    unsafe impl Send for WasapiLoopbackAdapter {}

    impl Drop for WasapiLoopbackAdapter {
        fn drop(&mut self) {
            if self.com_initialized_here && std::thread::current().id() == self.init_thread {
                // SAFETY: Matches `CoInitializeEx` success on this same thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    impl WasapiLoopbackAdapter {
        /// Initializes per-thread COM (`COINIT_MULTITHREADED`) and starts WASAPI loopback capture.
        pub fn new() -> Result<Self, DomainError> {
            // SAFETY: Initializes COM MTA on the calling thread and activates default render loopback.
            unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                let com_initialized_here = if hr.is_ok() {
                    true
                } else if hr == HRESULT::from(RPC_E_CHANGED_MODE) {
                    false
                } else {
                    return Err(DomainError::PortError(format!(
                        "CoInitializeEx failed: {hr}"
                    )));
                };

                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|err| {
                        if com_initialized_here {
                            CoUninitialize();
                        }
                        DomainError::PortError(format!(
                            "CoCreateInstance MMDeviceEnumerator: {err}"
                        ))
                    })?;

                let device = enumerator
                    .GetDefaultAudioEndpoint(eRender, eConsole)
                    .map_err(|err| {
                        if com_initialized_here {
                            CoUninitialize();
                        }
                        DomainError::PortError(format!("GetDefaultAudioEndpoint failed: {err}"))
                    })?;

                let audio_client: IAudioClient =
                    device.Activate(CLSCTX_ALL, None).map_err(|err| {
                        if com_initialized_here {
                            CoUninitialize();
                        }
                        DomainError::PortError(format!("Activate IAudioClient failed: {err}"))
                    })?;

                let mix_fmt_ptr: *mut WAVEFORMATEX =
                    audio_client.GetMixFormat().map_err(|err| {
                        if com_initialized_here {
                            CoUninitialize();
                        }
                        DomainError::PortError(format!("GetMixFormat failed: {err}"))
                    })?;

                // Copy packed fields by value before reading.
                let channels = (*mix_fmt_ptr).nChannels as usize;
                let sample_rate = (*mix_fmt_ptr).nSamplesPerSec;
                let bits_per_sample = (*mix_fmt_ptr).wBitsPerSample;
                let format_tag = (*mix_fmt_ptr).wFormatTag;
                let is_float = format_tag == 3 || (format_tag == 0xFFFE && bits_per_sample == 32);

                let init_res = audio_client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    10_000_000,
                    0,
                    mix_fmt_ptr,
                    None,
                );
                CoTaskMemFree(Some(mix_fmt_ptr.cast::<c_void>()));

                if let Err(err) = init_res {
                    if com_initialized_here {
                        CoUninitialize();
                    }
                    return Err(DomainError::PortError(format!(
                        "IAudioClient::Initialize loopback failed: {err}"
                    )));
                }

                let capture_client: IAudioCaptureClient =
                    audio_client.GetService().map_err(|err| {
                        if com_initialized_here {
                            CoUninitialize();
                        }
                        DomainError::PortError(format!("GetService IAudioCaptureClient: {err}"))
                    })?;

                audio_client.Start().map_err(|err| {
                    if com_initialized_here {
                        CoUninitialize();
                    }
                    DomainError::PortError(format!("IAudioClient::Start failed: {err}"))
                })?;

                Ok(Self {
                    _audio_client: audio_client,
                    capture_client,
                    channels,
                    sample_rate,
                    bits_per_sample,
                    is_float,
                    resampler: super::StreamingResampler::new(sample_rate),
                    com_initialized_here,
                    init_thread: std::thread::current().id(),
                })
            }
        }
    }

    impl AudioPort for WasapiLoopbackAdapter {
        fn read_pcm_samples(&mut self, _now_ms: u64) -> Result<Vec<i16>, DomainError> {
            let mut out = Vec::new();

            // SAFETY: Valid COM `IAudioCaptureClient` packet polling and buffer release.
            unsafe {
                loop {
                    let packet_frames = self.capture_client.GetNextPacketSize().map_err(|err| {
                        DomainError::PortError(format!("GetNextPacketSize failed: {err}"))
                    })?;
                    if packet_frames == 0 {
                        break;
                    }

                    let mut data_ptr: *mut u8 = std::ptr::null_mut();
                    let mut num_frames = 0u32;
                    let mut flags = 0u32;

                    self.capture_client
                        .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                        .map_err(|err| {
                            DomainError::PortError(format!("GetBuffer failed: {err}"))
                        })?;

                    let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
                    if !is_silent && !data_ptr.is_null() && num_frames > 0 && self.channels > 0 {
                        let total_samples = (num_frames as usize).saturating_mul(self.channels);
                        if self.is_float && self.bits_per_sample == 32 {
                            let f32_slice =
                                std::slice::from_raw_parts(data_ptr.cast::<f32>(), total_samples);
                            out.extend(self.resampler.push_f32(f32_slice, self.channels));
                        } else if self.bits_per_sample == 16 {
                            let i16_slice =
                                std::slice::from_raw_parts(data_ptr.cast::<i16>(), total_samples);
                            out.extend(self.resampler.push_i16(i16_slice, self.channels));
                        }
                    } else if is_silent {
                        self.resampler.reset();
                    }

                    self.capture_client
                        .ReleaseBuffer(num_frames)
                        .map_err(|err| {
                            DomainError::PortError(format!("ReleaseBuffer failed: {err}"))
                        })?;

                    if is_silent && out.is_empty() {
                        return Ok(Vec::new());
                    }
                }
            }

            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use core_domain::buffers::{AudioFifoBuffer, VideoRingBuffer, AUDIO_SAMPLE_RATE_HZ};

    use super::*;

    #[test]
    fn resample_48khz_stereo_f32_to_16khz_mono_i16() {
        // 480 stereo frames (10 ms @ 48 kHz) -> 160 mono samples (10 ms @ 16 kHz)
        let stereo = vec![0.5f32; 480 * 2];
        let mono = resample_f32_to_16khz_mono_i16(&stereo, 2, 48_000);
        assert_eq!(mono.len(), 160);
        assert!(mono.iter().all(|&s| (s - 16_383).abs() <= 2));
    }

    #[test]
    fn streaming_resampler_preserves_phase_across_44100hz_packets() {
        let mut resampler = StreamingResampler::new(44_100);
        let packet = vec![0.25f32; 128];
        let mut total = 0usize;
        for _ in 0..441 {
            total += resampler.push_f32(&packet, 1).len();
        }
        assert_eq!(total, 20_480);
    }

    #[test]
    fn synthetic_screen_and_audio_feed_domain_buffers() {
        let mut screen = SyntheticScreenSource::new(16, 16, 0xAB);
        let mut audio = SyntheticAudioSource::new(vec![1_000i16; 320]);
        let mut ring = VideoRingBuffer::default();
        let mut fifo = AudioFifoBuffer::default();

        for i in 0..6u64 {
            let frame = screen.capture_frame(i * 33).expect("synthetic frame");
            let _ = ring.push(frame);
            let pcm = audio.read_pcm_samples(i * 20).expect("synthetic audio");
            let _ = fifo.push_samples(i * 20, &pcm);
        }

        assert_eq!(ring.len(), 4);
        assert_eq!(ring.overflow_count(), 2);
        assert_eq!(fifo.len(), 6 * 320);
        assert_eq!(AUDIO_SAMPLE_RATE_HZ, 16_000);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Requires live Windows desktop session with active display output"]
    fn live_dxgi_capture_smoke() {
        let mut adapter = win32::DxgiScreenAdapter::new(0).expect("init DXGI duplication");
        let frame = adapter.capture_frame(1).expect("capture frame");
        assert!(frame.sequence_id >= 1);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Requires live Windows desktop session with active audio render endpoint"]
    fn live_wasapi_loopback_smoke() {
        let mut adapter = win32::WasapiLoopbackAdapter::new().expect("init WASAPI loopback");
        let samples = adapter.read_pcm_samples(1).expect("read loopback packet");
        let _ = samples;
    }
}

use std::ffi::c_void;
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WAIT_OBJECT_0,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_E_UNSUPPORTED_FORMAT, AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    DEVICE_STATE_ACTIVE, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eConsole,
    eRender,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, SetEvent,
    WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

struct MmcssGuard(Option<HANDLE>);

impl MmcssGuard {
    fn enter(task_name: windows::core::PCWSTR) -> Self {
        let mut task_index = 0u32;
        let handle = unsafe { AvSetMmThreadCharacteristicsW(task_name, &mut task_index) }.ok();
        Self(handle)
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(h);
            }
        }
    }
}

use crate::backend::{AudioOutputBackend, AudioOutputStream};
use crate::error::OutputError;
use crate::ring::{
    OutputSharedState, PcmRingConsumer, fill_f32_output, fill_i16_output, fill_i32_output,
};
use crate::types::{
    AudioOutputDevice, DeviceFormatRange, NegotiatedOutputFormat, OutputBackendKind, OutputMode,
    OutputSampleFormat, OutputStatus,
};

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_mta() -> Result<Self, OutputError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(OutputError::ComError(format!(
                "CoInitializeEx failed: 0x{:08X}",
                hr.0 as u32
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct EventHandle(HANDLE);

unsafe impl Send for EventHandle {}
unsafe impl Sync for EventHandle {}

impl EventHandle {
    fn create() -> Result<Self, OutputError> {
        let handle = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| OutputError::ComError(format!("CreateEventW failed: {e}")))?;
        Ok(Self(handle))
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Native Windows WASAPI Exclusive audio output backend.
///
/// Uses `IAudioClient` with `AUDCLNT_SHAREMODE_EXCLUSIVE` and event-driven rendering
/// (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK`) on a dedicated render thread.
pub struct WasapiExclusiveBackend;

impl AudioOutputBackend for WasapiExclusiveBackend {
    fn kind(&self) -> OutputBackendKind {
        OutputBackendKind::WasapiExclusive
    }

    fn enumerate_devices(&self) -> Result<Vec<AudioOutputDevice>, OutputError> {
        let _com = ComGuard::init_mta()?;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?;

        let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .ok()
            .and_then(|dev| read_device_id(&dev).ok());

        let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
            .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?;

        let count = unsafe { collection.GetCount() }
            .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?;

        let mut devices = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(dev) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            let Ok(raw_id) = read_device_id(&dev) else {
                continue;
            };
            let name = read_device_friendly_name(&dev).unwrap_or_else(|_| raw_id.clone());
            let is_default = default_id.as_deref() == Some(raw_id.as_str());
            let supported_formats = probe_exclusive_formats(&dev);

            devices.push(AudioOutputDevice {
                id: format!("wasapi-excl:{raw_id}"),
                name,
                backend: OutputBackendKind::WasapiExclusive,
                is_default,
                supported_modes: vec![OutputMode::Exclusive],
                supported_formats,
            });
        }

        Ok(devices)
    }

    fn open_stream(
        &self,
        device: &AudioOutputDevice,
        negotiated: &NegotiatedOutputFormat,
        consumer: PcmRingConsumer,
        shared: Arc<OutputSharedState>,
    ) -> Result<Box<dyn AudioOutputStream>, OutputError> {
        let raw_id = device
            .id
            .strip_prefix("wasapi-excl:")
            .unwrap_or(&device.id)
            .to_string();
        let is_default = device.is_default;
        let dev_name = device.name.clone();
        let neg = negotiated.clone();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let shared_clone = Arc::clone(&shared);
        let event = Arc::new(EventHandle::create()?);
        let event_clone = Arc::clone(&event);

        let (init_tx, init_rx) = mpsc::sync_channel::<Result<u32, OutputError>>(1);

        let join = thread::Builder::new()
            .name("bitchord-wasapi-exclusive".to_string())
            .spawn(move || {
                run_exclusive_render_thread(
                    raw_id,
                    is_default,
                    neg,
                    consumer,
                    shared_clone,
                    stop_clone,
                    event_clone,
                    init_tx,
                );
            })
            .map_err(|e| OutputError::StreamBuildFailed(e.to_string()))?;

        match init_rx.recv() {
            Ok(Ok(buffer_frames)) => Ok(Box::new(WasapiExclusiveStream {
                device_name: dev_name,
                negotiated: negotiated.clone(),
                buffer_frames,
                shared,
                stop_flag,
                event,
                join: Some(join),
            })),
            Ok(Err(err)) => {
                stop_flag.store(true, Ordering::Release);
                event.signal();
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Release);
                event.signal();
                let _ = join.join();
                Err(OutputError::ExclusiveInitFailed(
                    "WASAPI exclusive render thread exited during initialization".to_string(),
                ))
            }
        }
    }
}

struct WasapiExclusiveStream {
    device_name: String,
    negotiated: NegotiatedOutputFormat,
    buffer_frames: u32,
    shared: Arc<OutputSharedState>,
    stop_flag: Arc<AtomicBool>,
    event: Arc<EventHandle>,
    join: Option<JoinHandle<()>>,
}

impl AudioOutputStream for WasapiExclusiveStream {
    fn negotiated_format(&self) -> &NegotiatedOutputFormat {
        &self.negotiated
    }

    fn status(&self) -> OutputStatus {
        let dur_ms =
            (self.buffer_frames as f32 * 1000.0) / self.negotiated.sample_rate_hz.max(1) as f32;
        OutputStatus {
            connected: !self.shared.is_disconnected(),
            device_name: self.device_name.clone(),
            backend: OutputBackendKind::WasapiExclusive,
            mode: OutputMode::Exclusive,
            negotiated: Some(self.negotiated.clone()),
            buffer_frames: Some(self.buffer_frames),
            buffer_duration_ms: Some(dur_ms),
            underrun_count: self.shared.underrun_count(),
            played_frames: self.shared.played_frames(),
            last_error: self.shared.last_error(),
        }
    }

    fn pause(&self) {
        self.shared.set_paused(true);
    }

    fn resume(&self) {
        self.shared.set_paused(false);
    }

    fn set_volume(&self, volume: f32) {
        self.shared.set_volume(volume);
    }

    fn set_muted(&self, muted: bool) {
        self.shared.set_muted(muted);
    }

    fn request_flush(&self) {
        self.shared.request_flush();
    }

    fn stop(mut self: Box<Self>) {
        self.shutdown();
    }
}

impl Drop for WasapiExclusiveStream {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl WasapiExclusiveStream {
    fn shutdown(&mut self) {
        self.shared.set_paused(true);
        self.stop_flag.store(true, Ordering::Release);
        self.event.signal();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_exclusive_render_thread(
    raw_id: String,
    is_default: bool,
    negotiated: NegotiatedOutputFormat,
    mut consumer: PcmRingConsumer,
    shared: Arc<OutputSharedState>,
    stop_flag: Arc<AtomicBool>,
    event: Arc<EventHandle>,
    init_tx: mpsc::SyncSender<Result<u32, OutputError>>,
) {
    let _com = match ComGuard::init_mta() {
        Ok(g) => g,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };

    let device = match resolve_imm_device(&raw_id, is_default) {
        Ok(d) => d,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };

    let wfex = build_waveformat_extensible(
        negotiated.sample_rate_hz,
        negotiated.channels,
        negotiated.sample_format,
    );

    let (audio_client, buffer_frames) = match initialize_exclusive_client(&device, &wfex, event.0) {
        Ok(res) => res,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };

    let render_client: IAudioRenderClient = match unsafe { audio_client.GetService() } {
        Ok(rc) => rc,
        Err(e) => {
            let _ = init_tx.send(Err(OutputError::ExclusiveInitFailed(e.to_string())));
            return;
        }
    };

    // Prime buffer with silence before starting event-driven rendering.
    if let Err(e) = render_one_buffer(
        &render_client,
        buffer_frames,
        negotiated.channels,
        negotiated.sample_format,
        &mut consumer,
        &shared,
    ) {
        let _ = init_tx.send(Err(e));
        return;
    }

    if let Err(e) = unsafe { audio_client.Start() } {
        let _ = init_tx.send(Err(OutputError::ExclusiveInitFailed(e.to_string())));
        return;
    }

    let _ = init_tx.send(Ok(buffer_frames));
    // Exclusive mode uses "Audio" MMCSS task by default (lower preemption impact than "Pro Audio").
    let _mmcss = MmcssGuard::enter(w!("Audio"));

    while !stop_flag.load(Ordering::Acquire) {
        let wait = unsafe { WaitForSingleObject(event.0, 200) };
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        if wait != WAIT_OBJECT_0 {
            continue;
        }

        if let Err(err) = render_one_buffer(
            &render_client,
            buffer_frames,
            negotiated.channels,
            negotiated.sample_format,
            &mut consumer,
            &shared,
        ) {
            shared.mark_disconnected(err.to_string());
            break;
        }
    }

    unsafe {
        let _ = audio_client.Stop();
    }
}

fn render_one_buffer(
    render_client: &IAudioRenderClient,
    buffer_frames: u32,
    channels: u16,
    sample_format: OutputSampleFormat,
    consumer: &mut PcmRingConsumer,
    shared: &OutputSharedState,
) -> Result<(), OutputError> {
    let ptr = unsafe { render_client.GetBuffer(buffer_frames) }.map_err(|e| {
        if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
            OutputError::StreamDisconnected("WASAPI exclusive device invalidated".to_string())
        } else {
            OutputError::StreamDisconnected(e.to_string())
        }
    })?;

    let ch = usize::from(channels);
    let total_samples = buffer_frames as usize * ch;

    unsafe {
        match (sample_format, consumer) {
            (OutputSampleFormat::F32, PcmRingConsumer::F32(cons)) => {
                let out = slice::from_raw_parts_mut(ptr as *mut f32, total_samples);
                fill_f32_output(cons, out, ch, shared);
            }
            (OutputSampleFormat::I16, PcmRingConsumer::I32(cons)) => {
                let out = slice::from_raw_parts_mut(ptr as *mut i16, total_samples);
                fill_i16_output(cons, out, ch, shared);
            }
            (OutputSampleFormat::I24In32 | OutputSampleFormat::I32, PcmRingConsumer::I32(cons)) => {
                let out = slice::from_raw_parts_mut(ptr as *mut i32, total_samples);
                fill_i32_output(cons, out, ch, shared);
            }
            _ => {
                let byte_len = total_samples * usize::from(sample_format.container_bits() / 8);
                slice::from_raw_parts_mut(ptr, byte_len).fill(0);
            }
        }
    }

    unsafe { render_client.ReleaseBuffer(buffer_frames, 0) }
        .map_err(|e| OutputError::StreamDisconnected(e.to_string()))?;

    Ok(())
}

fn initialize_exclusive_client(
    device: &IMMDevice,
    wfex: &WAVEFORMATEXTENSIBLE,
    event_handle: HANDLE,
) -> Result<(IAudioClient, u32), OutputError> {
    let mut client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|e| OutputError::ExclusiveInitFailed(e.to_string()))?;

    let mut min_period: i64 = 0;
    unsafe { client.GetDevicePeriod(None, Some(&mut min_period)) }
        .map_err(|e| OutputError::ExclusiveInitFailed(e.to_string()))?;
    if min_period <= 0 {
        min_period = 100_000; // 10 ms fallback
    }

    let wf_ptr = (&wfex.Format) as *const WAVEFORMATEX;
    let init_res = unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            min_period,
            min_period,
            wf_ptr,
            None,
        )
    };

    if let Err(err) = init_res {
        let code = err.code();
        if code == AUDCLNT_E_DEVICE_IN_USE {
            return Err(OutputError::DeviceBusy);
        }
        if code == AUDCLNT_E_UNSUPPORTED_FORMAT {
            let rate = wfex.Format.nSamplesPerSec;
            let ch = wfex.Format.nChannels;
            return Err(OutputError::UnsupportedFormat(format!(
                "WASAPI exclusive rejected {rate} Hz {ch}ch"
            )));
        }
        if code == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
            let aligned_frames = unsafe { client.GetBufferSize() }
                .map_err(|e| OutputError::ExclusiveInitFailed(e.to_string()))?;
            let rate = wfex.Format.nSamplesPerSec.max(1) as i64;
            let aligned_period = ((10_000_000_i64 * i64::from(aligned_frames)) + rate - 1) / rate;

            client = unsafe { device.Activate(CLSCTX_ALL, None) }
                .map_err(|e| OutputError::ExclusiveInitFailed(e.to_string()))?;
            unsafe {
                client.Initialize(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    aligned_period,
                    aligned_period,
                    wf_ptr,
                    None,
                )
            }
            .map_err(map_wasapi_init_err)?;
        } else {
            return Err(map_wasapi_init_err(err));
        }
    }

    unsafe { client.SetEventHandle(event_handle) }
        .map_err(|e| OutputError::ExclusiveInitFailed(e.to_string()))?;
    let buffer_frames = unsafe { client.GetBufferSize() }
        .map_err(|e| OutputError::ExclusiveInitFailed(e.to_string()))?;

    Ok((client, buffer_frames))
}

fn map_wasapi_init_err(err: windows::core::Error) -> OutputError {
    if err.code() == AUDCLNT_E_DEVICE_IN_USE {
        OutputError::DeviceBusy
    } else if err.code() == AUDCLNT_E_UNSUPPORTED_FORMAT {
        OutputError::UnsupportedFormat("WASAPI exclusive format unsupported".to_string())
    } else {
        OutputError::ExclusiveInitFailed(err.to_string())
    }
}

fn resolve_imm_device(raw_id: &str, is_default: bool) -> Result<IMMDevice, OutputError> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| OutputError::ComError(e.to_string()))?;
    if is_default || raw_id.is_empty() {
        unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .map_err(|e| OutputError::DeviceNotFound(e.to_string()))
    } else {
        let wide = HSTRING::from(raw_id);
        unsafe { enumerator.GetDevice(PCWSTR::from_raw(wide.as_ptr())) }
            .map_err(|e| OutputError::DeviceNotFound(format!("{raw_id}: {e}")))
    }
}

fn read_device_id(device: &IMMDevice) -> Result<String, OutputError> {
    let pwstr: PWSTR = unsafe { device.GetId() }
        .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?;
    let s = unsafe { pwstr.to_string() }
        .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?;
    unsafe { CoTaskMemFree(Some(pwstr.0 as *const c_void)) };
    Ok(s)
}

fn read_device_friendly_name(device: &IMMDevice) -> Result<String, OutputError> {
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }
        .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?;
    let mut prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }
        .map_err(|e| OutputError::DeviceEnumerationFailed(e.to_string()))?;
    let name = prop.to_string();
    unsafe {
        let _ = PropVariantClear(&mut prop);
    }
    Ok(name)
}

fn probe_exclusive_formats(device: &IMMDevice) -> Vec<DeviceFormatRange> {
    let Ok(client) = (unsafe { device.Activate::<IAudioClient>(CLSCTX_ALL, None) }) else {
        return Vec::new();
    };

    const RATES: &[u32] = &[44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
    const FORMATS: &[OutputSampleFormat] = &[
        OutputSampleFormat::I24In32,
        OutputSampleFormat::I32,
        OutputSampleFormat::I16,
        OutputSampleFormat::F32,
    ];

    let mut supported = Vec::new();
    for &fmt in FORMATS {
        for &rate in RATES {
            let wfex = build_waveformat_extensible(rate, 2, fmt);
            let hr = unsafe {
                client.IsFormatSupported(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    (&wfex.Format) as *const WAVEFORMATEX,
                    None,
                )
            };
            if hr == S_OK {
                supported.push(DeviceFormatRange {
                    channels: 2,
                    min_sample_rate_hz: rate,
                    max_sample_rate_hz: rate,
                    sample_format: fmt,
                });
            }
        }
    }
    supported
}

fn build_waveformat_extensible(
    sample_rate_hz: u32,
    channels: u16,
    sample_format: OutputSampleFormat,
) -> WAVEFORMATEXTENSIBLE {
    let container_bits = u16::from(sample_format.container_bits());
    let valid_bits = u16::from(sample_format.valid_bits());
    let block_align = channels * (container_bits / 8);
    let avg_bytes_per_sec = sample_rate_hz * u32::from(block_align);
    let sub_format = match sample_format {
        OutputSampleFormat::F32 => KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
        OutputSampleFormat::I16 | OutputSampleFormat::I24In32 | OutputSampleFormat::I32 => {
            KSDATAFORMAT_SUBTYPE_PCM
        }
    };
    let channel_mask = match channels {
        1 => 0x4,  // KSAUDIO_SPEAKER_MONO
        2 => 0x3,  // KSAUDIO_SPEAKER_STEREO
        6 => 0x3F, // KSAUDIO_SPEAKER_5POINT1
        _ => 0,
    };

    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: sample_rate_hz,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: container_bits,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: valid_bits,
        },
        dwChannelMask: channel_mask,
        SubFormat: sub_format,
    }
}

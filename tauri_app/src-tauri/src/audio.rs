use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rodio::cpal::traits::{DeviceTrait, StreamTrait};
use rodio::cpal::{
    self, BufferSize, Sample as CpalSample, SampleFormat, SampleRate, StreamConfig,
    SupportedStreamConfig,
};
use rodio::dynamic_mixer::{self, DynamicMixerController};
use rodio::{Decoder, Source};

use crate::loudness::Loudness;
use crate::stretch::{self, TempoSource};

const OUTPUT_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Read a media file's duration without decoding it fully.
/// Fallback for when the streaming decoder cannot report total length
/// (e.g. headerless VBR MP3).
fn probe_duration_ms(path: &Path) -> u64 {
    use lofty::file::AudioFile;
    match lofty::read_from_path(path) {
        Ok(f) => f.properties().duration().as_millis() as u64,
        Err(_) => 0,
    }
}

/// Seek `inner` to `position`, falling back to fast sample-consuming skip
/// when a decoder (such as an unindexed VBR MP3) refuses `try_seek`.
/// Returns the actual media frame count corresponding to the resulting position.
fn seek_or_skip(
    inner: &mut Box<dyn Source<Item = f32> + Send>,
    position: Duration,
    sample_rate: u32,
    channels: u16,
) -> u64 {
    if position.is_zero() || sample_rate == 0 {
        return 0;
    }
    let ch = u64::from(channels.max(1));
    let target_frames = (position.as_secs_f64() * f64::from(sample_rate)).round() as u64;
    if inner.try_seek(position).is_ok() {
        return target_frames;
    }
    let target_samples = target_frames.saturating_mul(ch);
    let mut consumed_samples = 0u64;
    for _ in 0..target_samples {
        if inner.next().is_some() {
            consumed_samples += 1;
        } else {
            break;
        }
    }
    consumed_samples / ch
}

/// Open `path`, optionally seek/skip to `position`, and wrap in `TempoSource`.
fn build_source_at(
    path: &str,
    tempo_ctl: &Arc<AtomicU64>,
    media: &Arc<AtomicU64>,
    position: Duration,
) -> Option<(TempoSource, u64, u16, u32)> {
    let file = File::open(path).ok()?;
    let decoder = Decoder::new(BufReader::new(file)).ok()?;
    let sample_rate = decoder.sample_rate();
    let channels = decoder.channels().max(1);
    let len_ms = decoder
        .total_duration()
        .map(|d| d.as_millis() as u64)
        .filter(|&ms| ms > 0)
        .unwrap_or_else(|| probe_duration_ms(Path::new(path)));
    let mut inner: Box<dyn Source<Item = f32> + Send> = Box::new(decoder.convert_samples::<f32>());
    let start_frames = seek_or_skip(&mut inner, position, sample_rate, channels);
    media.store(start_frames, Ordering::Relaxed);
    let src = TempoSource::new(inner, channels, sample_rate, tempo_ctl.clone(), media.clone());
    Some((src, len_ms, channels, sample_rate))
}

struct ActiveTrack {
    source: Arc<Mutex<TempoSource>>,
    media: Arc<AtomicU64>,
    channels: u16,
    sample_rate: u32,
    ended: Arc<AtomicBool>,
    current_tap_stop: Arc<AtomicBool>,
}

impl ActiveTrack {
    fn detach_tap(&self) {
        self.current_tap_stop.store(true, Ordering::Release);
    }

    fn new_tap(
        &mut self,
        paused: &Arc<AtomicBool>,
        volume_bits: &Arc<AtomicU32>,
    ) -> StreamTap {
        self.current_tap_stop.store(true, Ordering::Release);
        let tap_stop = Arc::new(AtomicBool::new(false));
        self.current_tap_stop = Arc::clone(&tap_stop);
        StreamTap {
            source: Arc::clone(&self.source),
            channels: self.channels.max(1),
            sample_rate: self.sample_rate.max(1),
            paused: Arc::clone(paused),
            volume_bits: Arc::clone(volume_bits),
            ended: Arc::clone(&self.ended),
            detached: tap_stop,
            stopped_by_detach: false,
            frame_channel: 0,
            cur_paused: paused.load(Ordering::Acquire),
            cur_vol: f32::from_bits(volume_bits.load(Ordering::Acquire)),
        }
    }
}

/// Frame-aligned bridge between a persistent decoded track and the currently
/// active hardware `DynamicMixerController`. Detaches only on frame boundaries
/// (`frame_channel == 0`) so L/R stereo alignment is preserved across endpoint switches.
struct StreamTap {
    source: Arc<Mutex<TempoSource>>,
    channels: u16,
    sample_rate: u32,
    paused: Arc<AtomicBool>,
    volume_bits: Arc<AtomicU32>,
    ended: Arc<AtomicBool>,
    detached: Arc<AtomicBool>,
    stopped_by_detach: bool,
    frame_channel: u16,
    cur_paused: bool,
    cur_vol: f32,
}

impl Iterator for StreamTap {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.stopped_by_detach {
            return None;
        }
        if self.frame_channel == 0 {
            if self.detached.load(Ordering::Acquire) {
                self.stopped_by_detach = true;
                return None;
            }
            self.cur_paused = self.paused.load(Ordering::Acquire);
            self.cur_vol = f32::from_bits(self.volume_bits.load(Ordering::Acquire));
        }
        self.frame_channel += 1;
        if self.frame_channel >= self.channels {
            self.frame_channel = 0;
        }
        if self.cur_paused {
            return Some(0.0);
        }
        let next_sample = {
            let mut src = self.source.lock().unwrap_or_else(|e| e.into_inner());
            src.next()
        };
        match next_sample {
            Some(s) => Some(s * self.cur_vol),
            None => {
                self.ended.store(true, Ordering::Release);
                None
            }
        }
    }
}

impl Source for StreamTap {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SwitchDecision {
    KeepCurrent,
    ClearOutput,
    OpenDevice(String),
}

#[derive(Default)]
struct SwitchTracker {
    active_key: Option<String>,
}

impl SwitchTracker {
    fn plan(&self, preferred_key: Option<&str>, stream_failed: bool) -> SwitchDecision {
        match preferred_key {
            None => {
                if self.active_key.is_some() {
                    SwitchDecision::ClearOutput
                } else {
                    SwitchDecision::KeepCurrent
                }
            }
            Some(target) => {
                if stream_failed || self.active_key.as_deref() != Some(target) {
                    SwitchDecision::OpenDevice(target.to_string())
                } else {
                    SwitchDecision::KeepCurrent
                }
            }
        }
    }

    fn clear(&mut self) {
        self.active_key = None;
    }

    fn mark_opened(&mut self, key: String) {
        self.active_key = Some(key);
    }

    fn mark_open_failed(&mut self) {
        self.active_key = None;
    }
}

struct DeviceOutput {
    mixer: Arc<DynamicMixerController<f32>>,
    _stream: cpal::Stream,
    failed: Arc<AtomicBool>,
}

fn supported_output_formats(device: &cpal::Device) -> Vec<SupportedStreamConfig> {
    const HZ_44100: SampleRate = SampleRate(44_100);
    let Ok(iter) = device.supported_output_configs() else {
        return Vec::new();
    };
    let mut supported: Vec<_> = iter.collect();
    supported.sort_by(|a, b| b.cmp_default_heuristics(a));
    let mut out = Vec::new();
    for sf in supported {
        let max_rate = sf.max_sample_rate();
        let min_rate = sf.min_sample_rate();
        out.push(sf.with_max_sample_rate());
        if HZ_44100 < max_rate && HZ_44100 > min_rate {
            out.push(sf.with_sample_rate(HZ_44100));
        }
        out.push(sf.with_sample_rate(min_rate));
    }
    out
}

fn build_cpal_output_with_format(
    device: &cpal::Device,
    format: SupportedStreamConfig,
) -> Option<DeviceOutput> {
    let (mixer_tx, mut mixer_rx) =
        dynamic_mixer::mixer::<f32>(format.channels(), format.sample_rate().0);
    let failed = Arc::new(AtomicBool::new(false));
    let err_flag = Arc::clone(&failed);
    let error_callback = move |_err| {
        err_flag.store(true, Ordering::Release);
    };
    let cfg: StreamConfig = format.clone().into();
    let cfg = StreamConfig {
        buffer_size: BufferSize::Default,
        ..cfg
    };
    let stream = match format.sample_format() {
        SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
            &cfg,
            move |data, _| {
                data.iter_mut()
                    .for_each(|d| *d = mixer_rx.next().unwrap_or(0f32));
            },
            error_callback,
            None,
        ),
        SampleFormat::F64 => device.build_output_stream::<f64, _, _>(
            &cfg,
            move |data, _| {
                data.iter_mut().for_each(|d| {
                    *d = mixer_rx
                        .next()
                        .map(CpalSample::from_sample)
                        .unwrap_or(0f64);
                });
            },
            error_callback,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
            &cfg,
            move |data, _| {
                data.iter_mut().for_each(|d| {
                    *d = mixer_rx
                        .next()
                        .map(CpalSample::from_sample)
                        .unwrap_or(0i16);
                });
            },
            error_callback,
            None,
        ),
        SampleFormat::I32 => device.build_output_stream::<i32, _, _>(
            &cfg,
            move |data, _| {
                data.iter_mut().for_each(|d| {
                    *d = mixer_rx
                        .next()
                        .map(CpalSample::from_sample)
                        .unwrap_or(0i32);
                });
            },
            error_callback,
            None,
        ),
        SampleFormat::U8 => device.build_output_stream::<u8, _, _>(
            &cfg,
            move |data, _| {
                data.iter_mut().for_each(|d| {
                    *d = mixer_rx
                        .next()
                        .map(CpalSample::from_sample)
                        .unwrap_or(u8::MAX / 2);
                });
            },
            error_callback,
            None,
        ),
        SampleFormat::U16 => device.build_output_stream::<u16, _, _>(
            &cfg,
            move |data, _| {
                data.iter_mut().for_each(|d| {
                    *d = mixer_rx
                        .next()
                        .map(CpalSample::from_sample)
                        .unwrap_or(u16::MAX / 2);
                });
            },
            error_callback,
            None,
        ),
        _ => return None,
    }
    .ok()?;
    stream.play().ok()?;
    Some(DeviceOutput {
        mixer: mixer_tx,
        _stream: stream,
        failed,
    })
}

fn open_device_output(device: &cpal::Device) -> Option<DeviceOutput> {
    if let Ok(default_cfg) = device.default_output_config() {
        if let Some(out) = build_cpal_output_with_format(device, default_cfg) {
            return Some(out);
        }
    }
    supported_output_formats(device)
        .into_iter()
        .find_map(|fmt| build_cpal_output_with_format(device, fmt))
}

mod win_endpoint {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    use rodio::cpal::{self, Host};
    use windows::Win32::Devices::Properties::DEVPKEY_Device_FriendlyName;
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::Media::Audio::{
        eConsole, eMultimedia, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
        DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::System::Variant::VT_LPWSTR;

    pub(super) struct ComMtaGuard {
        should_uninit: bool,
    }

    impl ComMtaGuard {
        pub(super) fn init() -> Self {
            unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                let should_uninit = hr.is_ok() && hr != RPC_E_CHANGED_MODE;
                Self { should_uninit }
            }
        }
    }

    impl Drop for ComMtaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    pub(super) fn create_enumerator() -> Option<IMMDeviceEnumerator> {
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() }
    }

    fn imm_device_id(dev: &IMMDevice) -> Option<String> {
        unsafe {
            let pwstr = dev.GetId().ok()?;
            struct CoStr(windows::core::PWSTR);
            impl Drop for CoStr {
                fn drop(&mut self) {
                    unsafe {
                        CoTaskMemFree(Some(self.0 .0 as *const _));
                    }
                }
            }
            let _guard = CoStr(pwstr);
            if pwstr.0.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *pwstr.0.add(len) != 0 {
                len += 1;
            }
            Some(String::from_utf16_lossy(std::slice::from_raw_parts(pwstr.0, len)))
        }
    }

    fn imm_device_friendly_name(dev: &IMMDevice) -> Option<String> {
        unsafe {
            let store = dev.OpenPropertyStore(STGM_READ).ok()?;
            let mut value = store
                .GetValue(&DEVPKEY_Device_FriendlyName as *const _ as *const _)
                .ok()?;
            let prop_variant = &value.as_raw().Anonymous.Anonymous;
            let name = if prop_variant.vt == VT_LPWSTR.0 {
                let ptr_utf16 = *(&prop_variant.Anonymous as *const _ as *const *const u16);
                if ptr_utf16.is_null() {
                    None
                } else {
                    let mut len = 0usize;
                    while *ptr_utf16.add(len) != 0 {
                        len += 1;
                    }
                    Some(String::from_utf16_lossy(std::slice::from_raw_parts(
                        ptr_utf16, len,
                    )))
                }
            } else {
                None
            };
            let _ = PropVariantClear(&mut value);
            name
        }
    }

    pub(super) fn resolve_preferred_output(
        host: &Host,
        enumerator: Option<&IMMDeviceEnumerator>,
    ) -> Option<(String, cpal::Device)> {
        if let Some(enum_ref) = enumerator {
            unsafe {
                let mm_dev = enum_ref
                    .GetDefaultAudioEndpoint(eRender, eMultimedia)
                    .or_else(|_| enum_ref.GetDefaultAudioEndpoint(eRender, eConsole))
                    .ok();
                if let Some(target_dev) = mm_dev {
                    let mut state = DEVICE_STATE_ACTIVE.0;
                    if target_dev.GetState(&mut state).0 == 0 && state != DEVICE_STATE_ACTIVE.0 {
                        return None;
                    }
                    let target_id = imm_device_id(&target_dev)?;
                    let console_id = enum_ref
                        .GetDefaultAudioEndpoint(eRender, eConsole)
                        .ok()
                        .and_then(|d| imm_device_id(&d));
                    let cpal_dev = if console_id.as_deref() == Some(target_id.as_str()) {
                        host.default_output_device()
                    } else if let Some(target_name) = imm_device_friendly_name(&target_dev) {
                        host.output_devices()
                            .ok()
                            .and_then(|mut devs| {
                                devs.find(|d| d.name().ok().as_deref() == Some(target_name.as_str()))
                            })
                            .or_else(|| host.default_output_device())
                    } else {
                        host.default_output_device()
                    }?;
                    let fmt_suffix = match cpal_dev.default_output_config() {
                        Ok(cfg) => format!("{}ch@{}Hz", cfg.channels(), cfg.sample_rate().0),
                        Err(_) => "pending".to_string(),
                    };
                    return Some((format!("{target_id}|{fmt_suffix}"), cpal_dev));
                }
            }
            return None;
        }
        let dev = host.default_output_device()?;
        let base = dev.name().unwrap_or_else(|_| "default".to_string());
        let fmt_suffix = match dev.default_output_config() {
            Ok(cfg) => format!("{}ch@{}Hz", cfg.channels(), cfg.sample_rate().0),
            Err(_) => "pending".to_string(),
        };
        Some((format!("{base}|{fmt_suffix}"), dev))
    }
}

fn ensure_output(
    host: &cpal::Host,
    enumerator: Option<&windows::Win32::Media::Audio::IMMDeviceEnumerator>,
    tracker: &mut SwitchTracker,
    current_output: &mut Option<DeviceOutput>,
    active_track: Option<&mut ActiveTrack>,
    paused: &Arc<AtomicBool>,
    volume_bits: &Arc<AtomicU32>,
) {
    let preferred = win_endpoint::resolve_preferred_output(host, enumerator);
    let stream_failed = current_output
        .as_ref()
        .map(|o| o.failed.load(Ordering::Acquire))
        .unwrap_or(false);
    let preferred_key = preferred.as_ref().map(|(k, _)| k.as_str());
    match tracker.plan(preferred_key, stream_failed) {
        SwitchDecision::KeepCurrent => {}
        SwitchDecision::ClearOutput => {
            if let Some(track) = active_track {
                track.detach_tap();
            }
            *current_output = None;
            tracker.clear();
        }
        SwitchDecision::OpenDevice(target_key) => {
            if let Some(track) = active_track.as_deref() {
                track.detach_tap();
            }
            *current_output = None;
            tracker.clear();

            if let Some((_, device)) = preferred {
                if let Some(new_out) = open_device_output(&device) {
                    if let Some(track) = active_track {
                        if !track.ended.load(Ordering::Acquire) {
                            let tap = track.new_tap(paused, volume_bits);
                            new_out.mixer.add(tap);
                        }
                    }
                    tracker.mark_opened(target_key);
                    *current_output = Some(new_out);
                } else {
                    tracker.mark_open_failed();
                }
            }
        }
    }
}

enum AudioOp {
    Open {
        path: String,
        volume: f32,
        speed: f32,
        reply: Sender<(bool, u64)>,
    },
    Play {
        from_ms: Option<u64>,
        reply: Sender<bool>,
    },
    Pause,
    Resume {
        reply: Sender<bool>,
    },
    Seek {
        ms: u64,
        playing: bool,
        reply: Sender<bool>,
    },
    SetVolume(f32),
    SetSpeed(f32),
    PositionMs(Sender<u64>),
    IsStopped(Sender<bool>),
    Close,
}

/// Background audio thread. Owns the COM MTA apartment, WASAPI output stream,
/// and active decoded track; all audio control runs here so the non-Send cpal
/// `Stream` never crosses a thread boundary. Replaces the legacy MCI
/// (`mpegvideo`, DirectShow) backend, whose renderer glitched on high-latency
/// Bluetooth endpoints. Tempo is pitch-preserving via `TempoSource`.
fn spawn_audio_worker() -> Sender<AudioOp> {
    let (tx, rx) = mpsc::channel::<AudioOp>();
    std::thread::spawn(move || {
        let _com = win_endpoint::ComMtaGuard::init();
        let enumerator = win_endpoint::create_enumerator();
        let host = rodio::cpal::default_host();

        let mut tracker = SwitchTracker::default();
        let mut current_output: Option<DeviceOutput> = None;
        let mut active_track: Option<ActiveTrack> = None;
        let mut path: Option<String> = None;
        let paused = Arc::new(AtomicBool::new(true));
        let volume_bits = Arc::new(AtomicU32::new(0.8f32.to_bits()));
        let tempo_ctl = Arc::new(AtomicU64::new(stretch::tempo_to_bits(1.0)));
        let mut sample_rate: u32 = 44_100;
        let mut next_output_check = Instant::now();
        let mut pending: Option<AudioOp> = None;

        loop {
            if Instant::now() >= next_output_check {
                next_output_check = Instant::now() + OUTPUT_POLL_INTERVAL;
                ensure_output(
                    &host,
                    enumerator.as_ref(),
                    &mut tracker,
                    &mut current_output,
                    active_track.as_mut(),
                    &paused,
                    &volume_bits,
                );
            }

            let op = match pending.take() {
                Some(p) => p,
                None => match rx.recv_timeout(next_output_check.saturating_duration_since(Instant::now())) {
                    Ok(o) => o,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                },
            };

            match op {
                AudioOp::Open { path: p, volume, speed, reply } => {
                    volume_bits.store(volume.to_bits(), Ordering::Release);
                    tempo_ctl.store(stretch::tempo_to_bits(f64::from(speed).max(0.1)), Ordering::Relaxed);
                    paused.store(true, Ordering::Release);
                    if let Some(prev) = active_track.take() {
                        prev.detach_tap();
                    }
                    if current_output.is_none() {
                        ensure_output(
                            &host,
                            enumerator.as_ref(),
                            &mut tracker,
                            &mut current_output,
                            None,
                            &paused,
                            &volume_bits,
                        );
                    }
                    let media = Arc::new(AtomicU64::new(0));
                    match build_source_at(&p, &tempo_ctl, &media, Duration::ZERO) {
                        Some((src, len_ms, ch, sr)) => {
                            let mut track = ActiveTrack {
                                source: Arc::new(Mutex::new(src)),
                                media,
                                channels: ch,
                                sample_rate: sr,
                                ended: Arc::new(AtomicBool::new(false)),
                                current_tap_stop: Arc::new(AtomicBool::new(false)),
                            };
                            if let Some(out) = current_output.as_ref() {
                                let tap = track.new_tap(&paused, &volume_bits);
                                out.mixer.add(tap);
                            }
                            active_track = Some(track);
                            path = Some(p);
                            sample_rate = sr;
                            let _ = reply.send((true, len_ms));
                        }
                        None => {
                            let _ = reply.send((false, 0));
                        }
                    }
                }
                AudioOp::Play { from_ms, reply } => {
                    if current_output.is_none() {
                        ensure_output(
                            &host,
                            enumerator.as_ref(),
                            &mut tracker,
                            &mut current_output,
                            active_track.as_mut(),
                            &paused,
                            &volume_bits,
                        );
                    }
                    let need_rebuild = from_ms.is_some()
                        || active_track
                            .as_ref()
                            .map(|t| t.ended.load(Ordering::Acquire))
                            .unwrap_or(true);
                    if need_rebuild {
                        if let Some(track_path) = path.as_deref() {
                            if let Some(prev) = active_track.take() {
                                prev.detach_tap();
                            }
                            let media = Arc::new(AtomicU64::new(0));
                            let start = Duration::from_millis(from_ms.unwrap_or(0));
                            if let Some((src, _, ch, sr)) =
                                build_source_at(track_path, &tempo_ctl, &media, start)
                            {
                                let mut track = ActiveTrack {
                                    source: Arc::new(Mutex::new(src)),
                                    media,
                                    channels: ch,
                                    sample_rate: sr,
                                    ended: Arc::new(AtomicBool::new(false)),
                                    current_tap_stop: Arc::new(AtomicBool::new(false)),
                                };
                                if let Some(out) = current_output.as_ref() {
                                    let tap = track.new_tap(&paused, &volume_bits);
                                    out.mixer.add(tap);
                                }
                                active_track = Some(track);
                                sample_rate = sr;
                            }
                        }
                    }
                    if active_track.is_some() {
                        paused.store(false, Ordering::Release);
                        let _ = reply.send(true);
                    } else {
                        let _ = reply.send(false);
                    }
                }
                AudioOp::Pause => {
                    paused.store(true, Ordering::Release);
                }
                AudioOp::Resume { reply } => {
                    if current_output.is_none() {
                        ensure_output(
                            &host,
                            enumerator.as_ref(),
                            &mut tracker,
                            &mut current_output,
                            active_track.as_mut(),
                            &paused,
                            &volume_bits,
                        );
                    }
                    if active_track.is_some() {
                        paused.store(false, Ordering::Release);
                        let _ = reply.send(true);
                    } else {
                        let _ = reply.send(false);
                    }
                }
                AudioOp::Seek { mut ms, mut playing, mut reply } => {
                    while let Ok(next_op) = rx.try_recv() {
                        match next_op {
                            AudioOp::Seek { ms: nms, playing: npl, reply: nrep } => {
                                let _ = reply.send(true);
                                ms = nms;
                                playing = npl;
                                reply = nrep;
                            }
                            other => {
                                pending = Some(other);
                                break;
                            }
                        }
                    }
                    let Some(track_path) = path.as_deref() else {
                        let _ = reply.send(false);
                        continue;
                    };
                    if let Some(prev) = active_track.take() {
                        prev.detach_tap();
                    }
                    let media = Arc::new(AtomicU64::new(0));
                    match build_source_at(
                        track_path,
                        &tempo_ctl,
                        &media,
                        Duration::from_millis(ms),
                    ) {
                        Some((src, _, ch, sr)) => {
                            paused.store(!playing, Ordering::Release);
                            let mut track = ActiveTrack {
                                source: Arc::new(Mutex::new(src)),
                                media,
                                channels: ch,
                                sample_rate: sr,
                                ended: Arc::new(AtomicBool::new(false)),
                                current_tap_stop: Arc::new(AtomicBool::new(false)),
                            };
                            if let Some(out) = current_output.as_ref() {
                                let tap = track.new_tap(&paused, &volume_bits);
                                out.mixer.add(tap);
                            }
                            active_track = Some(track);
                            sample_rate = sr;
                            let _ = reply.send(true);
                        }
                        None => {
                            let _ = reply.send(false);
                        }
                    }
                }
                AudioOp::SetVolume(mut vol) => {
                    while let Ok(next_op) = rx.try_recv() {
                        match next_op {
                            AudioOp::SetVolume(v) => vol = v,
                            other => {
                                pending = Some(other);
                                break;
                            }
                        }
                    }
                    volume_bits.store(vol.to_bits(), Ordering::Release);
                }
                AudioOp::SetSpeed(speed) => {
                    tempo_ctl.store(stretch::tempo_to_bits(f64::from(speed).max(0.1)), Ordering::Relaxed);
                }
                AudioOp::PositionMs(reply) => {
                    let pos = match active_track.as_ref() {
                        Some(t) if t.sample_rate > 0 => {
                            let frames = t.media.load(Ordering::Relaxed);
                            frames.saturating_mul(1000) / u64::from(t.sample_rate)
                        }
                        _ => {
                            let _ = sample_rate;
                            0
                        }
                    };
                    let _ = reply.send(pos);
                }
                AudioOp::IsStopped(reply) => {
                    let stopped = active_track
                        .as_ref()
                        .map(|t| t.ended.load(Ordering::Acquire))
                        .unwrap_or(true);
                    let _ = reply.send(stopped);
                }
                AudioOp::Close => {
                    paused.store(true, Ordering::Release);
                    if let Some(prev) = active_track.take() {
                        prev.detach_tap();
                    }
                    path = None;
                }
            }
        }
    });
    tx
}

pub struct WinAudio {
    worker: Sender<AudioOp>,
    loaded: bool,
    loaded_path: Option<PathBuf>,
    pub loudness: Loudness,
    track_gain: f64,
    pub is_playing: bool,
    pub is_paused: bool,
    pub length_ms: u64,
    pub volume: u32,
    pub speed: f32,
    anchor_ms: u64,
    anchor_at: Option<std::time::Instant>,
    last_sync: Option<std::time::Instant>,
    last_seek_at: Option<std::time::Instant>,
    last_seek_ms: u64,
}

impl WinAudio {
    pub fn new(media_dir: &Path) -> Self {
        Self {
            worker: spawn_audio_worker(),
            loaded: false,
            loaded_path: None,
            loudness: Loudness::new(media_dir),
            track_gain: 1.0,
            is_playing: false,
            is_paused: false,
            length_ms: 0,
            volume: 80,
            speed: 1.0,
            anchor_ms: 0,
            anchor_at: None,
            last_sync: None,
            last_seek_at: None,
            last_seek_ms: 0,
        }
    }

    fn current_clock_ms(&self) -> u64 {
        if !self.loaded {
            return 0;
        }
        let pos = match self.anchor_at {
            Some(t) if self.is_playing => {
                let elapsed = (t.elapsed().as_secs_f64() * 1000.0 * f64::from(self.speed)).round() as u64;
                self.anchor_ms.saturating_add(elapsed)
            }
            _ => self.anchor_ms,
        };
        if self.length_ms > 0 { pos.min(self.length_ms) } else { pos }
    }

    /// Linear volume for rodio: `1.0` == original level. Matches the old MCI
    /// behaviour of attenuating by the measured loudness gain without ever
    /// amplifying past 100% (so no added clipping).
    fn volume_linear(&self) -> f32 {
        let scaled = (f64::from(self.volume) / 100.0) * self.track_gain;
        scaled.clamp(0.0, 1.0) as f32
    }

    pub fn load(&mut self, path: &Path) -> bool {
        self.close();
        if !path.exists() {
            return false;
        }
        let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let abs_str = abs.to_string_lossy();
        let clean = abs_str.strip_prefix(r"\\?\").unwrap_or(&abs_str).to_string();
        self.track_gain = self.loudness.gain(path);
        self.loudness.prepare(path, true);
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::Open {
            path: clean,
            volume: self.volume_linear(),
            speed: self.speed,
            reply: tx,
        });
        let (ok, len_ms) = rx.recv_timeout(std::time::Duration::from_millis(3000)).unwrap_or((false, 0));
        if !ok {
            return false;
        }
        self.loaded_path = Some(path.to_owned());
        self.length_ms = len_ms;
        self.loaded = true;
        true
    }

    pub fn play(&mut self, from_ms: Option<u64>) {
        if !self.loaded {
            return;
        }
        if !self.is_playing && !self.is_paused {
            if let Some(path) = &self.loaded_path {
                self.track_gain = self.loudness.gain(path);
                let _ = self.worker.send(AudioOp::SetVolume(self.volume_linear()));
            }
        }
        let start_ms = from_ms.map(|ms| if self.length_ms > 0 { ms.min(self.length_ms) } else { ms });
        if let Some(ms) = start_ms {
            self.last_seek_at = Some(std::time::Instant::now());
            self.last_seek_ms = ms;
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::Play { from_ms: start_ms, reply: tx });
        if rx.recv_timeout(std::time::Duration::from_millis(600)).unwrap_or(false) {
            self.anchor_ms = start_ms.unwrap_or_else(|| if self.is_paused { self.anchor_ms } else { 0 });
            self.anchor_at = Some(std::time::Instant::now());
            self.is_playing = true;
            self.is_paused = false;
        }
    }

    pub fn pause(&mut self) {
        if !self.loaded || !self.is_playing {
            return;
        }
        self.anchor_ms = self.current_clock_ms();
        self.anchor_at = None;
        let _ = self.worker.send(AudioOp::Pause);
        self.is_playing = false;
        self.is_paused = true;
    }

    pub fn resume(&mut self) {
        if !self.loaded {
            return;
        }
        if !self.is_paused {
            self.play(None);
            return;
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::Resume { reply: tx });
        if rx.recv_timeout(std::time::Duration::from_millis(600)).unwrap_or(false) {
            self.anchor_at = Some(std::time::Instant::now());
            self.is_playing = true;
            self.is_paused = false;
        }
    }

    pub fn seek_ms(&mut self, ms: u64) -> bool {
        if !self.loaded {
            return false;
        }
        let clamped = if self.length_ms > 0 { ms.min(self.length_ms) } else { ms };
        self.last_seek_at = Some(std::time::Instant::now());
        self.last_seek_ms = clamped;
        self.anchor_ms = clamped;
        self.anchor_at = if self.is_playing { Some(std::time::Instant::now()) } else { None };
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::Seek {
            ms: clamped,
            playing: self.is_playing,
            reply: tx,
        });
        rx.recv_timeout(std::time::Duration::from_millis(500)).unwrap_or(false)
    }

    /// Seek to `ms` and ensure playback is running immediately (used when releasing a drag/scrub).
    pub fn seek_and_play(&mut self, ms: u64) -> bool {
        if !self.loaded {
            return false;
        }
        if self.is_playing {
            self.seek_ms(ms)
        } else {
            self.play(Some(ms));
            self.is_playing
        }
    }

    pub fn in_seek_grace(&self, ms: u64) -> bool {
        self.last_seek_at
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(ms))
    }

    pub fn set_volume(&mut self, vol: u32) {
        self.volume = vol.min(100);
        if self.loaded {
            let _ = self.worker.send(AudioOp::SetVolume(self.volume_linear()));
        }
    }

    pub fn set_speed(&mut self, spd: f32) {
        self.anchor_ms = self.current_clock_ms();
        if self.is_playing {
            self.anchor_at = Some(std::time::Instant::now());
        }
        self.speed = spd;
        if self.loaded {
            let _ = self.worker.send(AudioOp::SetSpeed(spd));
        }
    }

    pub fn position_ms(&self) -> u64 {
        if !self.loaded {
            return 0;
        }
        if self.in_seek_grace(300) {
            return self.last_seek_ms;
        }
        self.current_clock_ms()
    }

    /// Re-anchor the in-memory clock against the real decoded position every
    /// ~2.5s so lyrics never drift. (Name kept for call-site compatibility.)
    pub fn sync_clock_from_mci(&mut self) {
        if !self.loaded || !self.is_playing || self.in_seek_grace(1200) {
            return;
        }
        if self.last_sync.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(2500)) {
            return;
        }
        self.last_sync = Some(std::time::Instant::now());
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::PositionMs(tx));
        if let Ok(real_pos) = rx.recv_timeout(std::time::Duration::from_millis(150)) {
            if real_pos == 0 {
                return;
            }
            let clock_pos = self.current_clock_ms();
            if real_pos.abs_diff(clock_pos) > 250 {
                self.anchor_ms = if self.length_ms > 0 { real_pos.min(self.length_ms) } else { real_pos };
                self.anchor_at = Some(std::time::Instant::now());
            }
        }
    }

    pub fn is_stopped(&self) -> bool {
        if !self.loaded || self.is_paused || !self.is_playing || self.in_seek_grace(1200) {
            return !self.is_paused && !self.is_playing;
        }
        if self.length_ms > 0 && self.current_clock_ms().saturating_add(800) < self.length_ms {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::IsStopped(tx));
        rx.recv_timeout(std::time::Duration::from_millis(150)).unwrap_or(false)
    }

    pub fn close(&mut self) {
        let _ = self.worker.send(AudioOp::Close);
        self.loaded = false;
        self.loaded_path = None;
        self.length_ms = 0;
        self.is_playing = false;
        self.is_paused = false;
        self.anchor_ms = 0;
        self.anchor_at = None;
    }
}

impl Drop for WinAudio {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::source::SeekError;

    struct StereoRampSource {
        frames: u64,
        pos: u64,
        emit_ch: u16,
        rate: u32,
        seekable: bool,
    }

    impl StereoRampSource {
        fn new(frames: u64, rate: u32, seekable: bool) -> Self {
            Self {
                frames,
                pos: 0,
                emit_ch: 0,
                rate,
                seekable,
            }
        }
    }

    impl Iterator for StereoRampSource {
        type Item = f32;

        fn next(&mut self) -> Option<f32> {
            if self.pos >= self.frames {
                return None;
            }
            // Left channel is positive frame index + 1; right channel is negative -(index + 1)
            // so any stereo L/R polarity swap across switches is immediately detected.
            let val = if self.emit_ch == 0 {
                (self.pos + 1) as f32
            } else {
                -((self.pos + 1) as f32)
            };
            self.emit_ch += 1;
            if self.emit_ch >= 2 {
                self.emit_ch = 0;
                self.pos += 1;
            }
            Some(val)
        }
    }

    impl Source for StereoRampSource {
        fn current_frame_len(&self) -> Option<usize> {
            None
        }

        fn channels(&self) -> u16 {
            2
        }

        fn sample_rate(&self) -> u32 {
            self.rate
        }

        fn total_duration(&self) -> Option<Duration> {
            Some(Duration::from_secs_f64(self.frames as f64 / f64::from(self.rate)))
        }

        fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
            if !self.seekable {
                return Err(SeekError::NotSupported {
                    underlying_source: "StereoRampSource",
                });
            }
            self.pos = (pos.as_secs_f64() * f64::from(self.rate)).round() as u64;
            self.emit_ch = 0;
            Ok(())
        }
    }

    #[test]
    fn stream_tap_switches_mixers_across_rates_preserving_stereo_alignment_and_position() {
        let tempo_ctl = Arc::new(AtomicU64::new(stretch::tempo_to_bits(1.0)));
        let media = Arc::new(AtomicU64::new(0));
        let paused = Arc::new(AtomicBool::new(false));
        let volume_bits = Arc::new(AtomicU32::new(0.5f32.to_bits()));

        let inner: Box<dyn Source<Item = f32> + Send> =
            Box::new(StereoRampSource::new(10_000, 44_100, true));
        let tempo_src = TempoSource::new(inner, 2, 44_100, tempo_ctl, media.clone());
        let mut track = ActiveTrack {
            source: Arc::new(Mutex::new(tempo_src)),
            media: media.clone(),
            channels: 2,
            sample_rate: 44_100,
            ended: Arc::new(AtomicBool::new(false)),
            current_tap_stop: Arc::new(AtomicBool::new(false)),
        };

        // Phase 1: Speakers mixer at 48_000 Hz.
        let (spk_tx, mut spk_rx) = dynamic_mixer::mixer::<f32>(2, 48_000);
        spk_tx.add(track.new_tap(&paused, &volume_bits));
        let mut spk_samples = Vec::with_capacity(600);
        for _ in 0..600 {
            spk_samples.push(spk_rx.next().unwrap());
        }
        assert_eq!(spk_samples.len(), 600);
        for pair in spk_samples.chunks_exact(2) {
            assert!(pair[0] > 0.0 && pair[1] < 0.0, "L/R polarity swapped on speakers: {pair:?}");
            assert!(pair[0].abs() <= 2000.0 && pair[1].abs() <= 2000.0);
        }

        // Pause -> after flushing resampler lookahead (<= 2 frames), yields silence without advancing media.
        paused.store(true, Ordering::Release);
        let frames_before_pause = media.load(Ordering::Relaxed);
        for _ in 0..8 {
            let _ = spk_rx.next();
        }
        let frames_while_paused_start = media.load(Ordering::Relaxed);
        assert!(frames_while_paused_start >= frames_before_pause);
        let silence_pair = (spk_rx.next().unwrap(), spk_rx.next().unwrap());
        assert_eq!(silence_pair, (0.0, 0.0));
        assert_eq!(media.load(Ordering::Relaxed), frames_while_paused_start);

        // Phase 2: Switch to Bluetooth mixer at 44_100 Hz while still active, then resume.
        let (bt_tx, mut bt_rx) = dynamic_mixer::mixer::<f32>(2, 44_100);
        bt_tx.add(track.new_tap(&paused, &volume_bits));
        // Old tap cleanly terminates (returns None) once any resampler lookahead drains.
        assert!((0..8).any(|_| spk_rx.next().is_none()));

        paused.store(false, Ordering::Release);
        let bt_samples: Vec<f32> = (0..4200).map(|_| bt_rx.next().unwrap()).collect();
        for pair in bt_samples.chunks_exact(2) {
            assert!(pair[0] > 0.0 && pair[1] < 0.0, "L/R polarity swapped on BT: {pair:?}");
        }
        let frames_after_bt = media.load(Ordering::Relaxed);
        assert!(frames_after_bt > frames_while_paused_start);

        // Phase 3: Switch back to Speakers mixer at 48_000 Hz at new volume 1.0.
        volume_bits.store(1.0f32.to_bits(), Ordering::Release);
        let (spk2_tx, mut spk2_rx) = dynamic_mixer::mixer::<f32>(2, 48_000);
        spk2_tx.add(track.new_tap(&paused, &volume_bits));
        assert!((0..8).any(|_| bt_rx.next().is_none()));
        let spk2_samples: Vec<f32> = (0..400).map(|_| spk2_rx.next().unwrap()).collect();
        for pair in spk2_samples.chunks_exact(2) {
            assert!(pair[0] > 0.0 && pair[1] < 0.0, "L/R polarity swapped returning to speakers: {pair:?}");
        }
        assert!(media.load(Ordering::Relaxed) >= frames_after_bt);
    }

    #[test]
    fn switch_controller_retries_bluetooth_handshake_until_ready_in_both_directions() {
        let mut tracker = SwitchTracker::default();
        let spk = "spk-guid|2ch@48000Hz";
        let bt = "bt-guid|2ch@44100Hz";

        // Initial open on Speakers.
        assert_eq!(
            tracker.plan(Some(spk), false),
            SwitchDecision::OpenDevice(spk.to_string())
        );
        tracker.mark_opened(spk.to_string());
        assert_eq!(tracker.plan(Some(spk), false), SwitchDecision::KeepCurrent);

        // User connects Bluetooth headphones; first two A2DP open attempts fail transiently.
        assert_eq!(
            tracker.plan(Some(bt), false),
            SwitchDecision::OpenDevice(bt.to_string())
        );
        tracker.mark_open_failed();
        assert_eq!(
            tracker.plan(Some(bt), false),
            SwitchDecision::OpenDevice(bt.to_string())
        );
        tracker.mark_open_failed();
        // Third attempt succeeds once A2DP profile stabilizes.
        assert_eq!(
            tracker.plan(Some(bt), false),
            SwitchDecision::OpenDevice(bt.to_string())
        );
        tracker.mark_opened(bt.to_string());
        assert_eq!(tracker.plan(Some(bt), false), SwitchDecision::KeepCurrent);

        // Bluetooth disconnects while Windows reports stream failure -> immediate reopen on Speakers.
        assert_eq!(
            tracker.plan(Some(spk), true),
            SwitchDecision::OpenDevice(spk.to_string())
        );
        tracker.mark_opened(spk.to_string());
        assert_eq!(tracker.plan(Some(spk), false), SwitchDecision::KeepCurrent);

        // Even if the same endpoint suffers AUDCLNT_E_DEVICE_INVALIDATED, reopen immediately.
        assert_eq!(
            tracker.plan(Some(spk), true),
            SwitchDecision::OpenDevice(spk.to_string())
        );

        // All audio devices removed -> ClearOutput.
        assert_eq!(tracker.plan(None, false), SwitchDecision::ClearOutput);
        tracker.clear();
        assert_eq!(tracker.plan(None, false), SwitchDecision::KeepCurrent);
    }

    #[test]
    fn seek_fallback_advances_unseekable_source_to_target_position() {
        let mut inner: Box<dyn Source<Item = f32> + Send> =
            Box::new(StereoRampSource::new(10_000, 1_000, false));
        let frames = seek_or_skip(&mut inner, Duration::from_millis(2500), 1_000, 2);
        assert_eq!(frames, 2500);
        // Next yielded sample must be frame 2500 (value 2501.0 left, -2501.0 right).
        assert_eq!(inner.next(), Some(2501.0));
        assert_eq!(inner.next(), Some(-2501.0));
    }
}

//! The sound card side: a ring buffer drained by the device callback, or by a timer when the
//! computer has no audio device.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use rtrb::{Consumer, Producer, RingBuffer};

use super::Shared;

/// Post-DSP ring size: small enough for instantaneous EQ/gain response (~160 ms) while
/// absorbing OS audio scheduler jitter. Network jitter is absorbed upstream by HttpRangeSource.
const RING_MS: u64 = 160;
const FALLBACK_DRIVER_LATENCY_MS: u64 = if cfg!(windows) { 50 } else { 20 };

#[inline]
fn smoothing_for_rate(rate: u32) -> f32 {
    // 5 ms exponential ramp regardless of DAC sample rate (44.1 kHz .. 192 kHz).
    let r = (rate.max(8_000)) as f32;
    1.0 - (-1.0 / (0.005 * r)).exp()
}

struct Pull {
    consumer: Consumer<f32>,
    shared: Arc<Shared>,
    epoch: u32,
    level: f32,
    smoothing: f32,
}

impl Pull {
    fn new(consumer: Consumer<f32>, shared: Arc<Shared>, rate: u32) -> Self {
        let epoch = shared.flush_epoch();
        shared.acknowledge_flush(epoch);
        Self {
            consumer,
            shared,
            epoch,
            level: 0.0,
            smoothing: smoothing_for_rate(rate),
        }
    }

    #[inline]
    fn check_flush(&mut self) {
        let epoch = self.shared.flush_epoch();
        if epoch != self.epoch {
            self.epoch = epoch;
            let n = self.consumer.slots();
            if let Ok(chunk) = self.consumer.read_chunk(n) {
                chunk.commit_all();
            }
            self.shared.acknowledge_flush(epoch);
        }
    }

    #[cfg(test)]
    #[inline]
    fn next_frame(&mut self) -> [f32; 2] {
        self.check_flush();
        let paused = self.shared.is_paused();
        let v = self.shared.volume();
        // Perceived loudness grows much faster than amplitude; the square feels even across the slider.
        let target = if paused { 0.0 } else { v * v };
        self.level += (target - self.level) * self.smoothing;
        if paused && self.level < 0.001 {
            return [0.0, 0.0];
        }
        match (self.consumer.pop(), self.consumer.pop()) {
            (Ok(l), Ok(r)) => [l * self.level, r * self.level],
            _ => [0.0, 0.0],
        }
    }

    /// Batched RT audio callback path: hoists atomic loads once per callback buffer and
    /// consumes interleaved stereo frames via a single `rtrb::read_chunk` commit.
    fn fill_interleaved<T>(&mut self, data: &mut [T], channels: usize) -> u64
    where
        T: SizedSample + FromSample<f32> + Sample,
    {
        self.check_flush();
        let ch = channels.max(1);
        let total_frames = data.len() / ch;
        if total_frames == 0 {
            return 0;
        }
        let paused = self.shared.is_paused();
        let v = self.shared.volume();
        let target = if paused { 0.0 } else { v * v };
        let smoothing = self.smoothing;

        if paused && self.level < 0.001 {
            self.level = 0.0;
            for sample in data.iter_mut() {
                *sample = T::EQUILIBRIUM;
            }
            return total_frames as u64;
        }

        let avail_frames = (self.consumer.slots() / 2).min(total_frames);
        let mut written_frames = 0usize;

        if avail_frames > 0 {
            if let Ok(chunk) = self.consumer.read_chunk(avail_frames * 2) {
                let (s1, s2) = chunk.as_slices();
                // Fast sequential read across the ring's two contiguous slices (handles odd split too).
                let mut iter = s1.iter().chain(s2.iter()).copied();
                for frame in data.chunks_exact_mut(ch).take(avail_frames) {
                    let l = iter.next().unwrap_or(0.0);
                    let r = iter.next().unwrap_or(0.0);
                    self.level += (target - self.level) * smoothing;
                    let lv = if paused && self.level < 0.001 {
                        self.level = 0.0;
                        0.0
                    } else {
                        self.level
                    };
                    write_frame(frame, l * lv, r * lv);
                    written_frames += 1;
                }
                chunk.commit_all();
            }
        }

        // Pad any remaining frames (underrun or paused fade completion) with silence.
        for frame in data.chunks_exact_mut(ch).skip(written_frames) {
            self.level += (target - self.level) * smoothing;
            if paused && self.level < 0.001 {
                self.level = 0.0;
            }
            for sample in frame.iter_mut() {
                *sample = T::EQUILIBRIUM;
            }
        }
        total_frames as u64
    }

    /// Drains up to `frames` stereo frames in timer/silent mode without per-frame atomic churn.
    fn drain_silent(&mut self, frames: usize) {
        if frames == 0 {
            return;
        }
        self.check_flush();
        let paused = self.shared.is_paused();
        let v = self.shared.volume();
        let target = if paused { 0.0 } else { v * v };
        if paused && self.level < 0.001 {
            self.level = 0.0;
            return;
        }
        let avail_frames = (self.consumer.slots() / 2).min(frames);
        if avail_frames > 0 {
            if let Ok(chunk) = self.consumer.read_chunk(avail_frames * 2) {
                chunk.commit_all();
            }
        }
        // Closed-form exponential smoothing step over `frames` samples.
        let decay = (1.0 - self.smoothing).powi(frames.min(65_536) as i32);
        self.level = target + (self.level - target) * decay;
        if paused && self.level < 0.001 {
            self.level = 0.0;
        }
    }
}

#[inline(always)]
fn write_frame<T>(frame: &mut [T], l: f32, r: f32)
where
    T: SizedSample + FromSample<f32> + Sample,
{
    match frame.len() {
        1 => frame[0] = T::from_sample((l + r) * 0.5),
        _ => {
            frame[0] = T::from_sample(l);
            frame[1] = T::from_sample(r);
            for extra in frame.iter_mut().skip(2) {
                *extra = T::EQUILIBRIUM;
            }
        }
    }
}

struct TimerGuard {
    state: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for TimerGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut stopped) = lock.lock() {
            *stopped = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_device_monitor {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    type OSStatus = i32;
    type AudioObjectID = u32;
    type AudioObjectPropertySelector = u32;
    type AudioObjectPropertyScope = u32;
    type AudioObjectPropertyElement = u32;

    #[repr(C)]
    struct AudioObjectPropertyAddress {
        selector: AudioObjectPropertySelector,
        scope: AudioObjectPropertyScope,
        element: AudioObjectPropertyElement,
    }

    type ListenerProc = unsafe extern "C" fn(
        AudioObjectID,
        u32,
        *const AudioObjectPropertyAddress,
        *mut c_void,
    ) -> OSStatus;

    const K_AUDIO_OBJECT_SYSTEM_OBJECT: AudioObjectID = 1;
    const K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE: u32 = u32::from_be_bytes(*b"dOut");
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
    const K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN: u32 = 0;

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectAddPropertyListener(
            object_id: AudioObjectID,
            address: *const AudioObjectPropertyAddress,
            listener: ListenerProc,
            client_data: *mut c_void,
        ) -> OSStatus;
        fn AudioObjectRemovePropertyListener(
            object_id: AudioObjectID,
            address: *const AudioObjectPropertyAddress,
            listener: ListenerProc,
            client_data: *mut c_void,
        ) -> OSStatus;
    }

    unsafe extern "C" fn on_default_device_changed(
        _object_id: AudioObjectID,
        _num_addresses: u32,
        _addresses: *const AudioObjectPropertyAddress,
        client_data: *mut c_void,
    ) -> OSStatus {
        if !client_data.is_null() {
            // SAFETY: client_data points to the live Arc<AtomicBool> owned by DefaultDeviceGuard
            // until AudioObjectRemovePropertyListener finishes in Drop.
            let flag = unsafe { &*(client_data as *const AtomicBool) };
            flag.store(true, Ordering::Relaxed);
        }
        0
    }

    pub(super) struct DefaultDeviceGuard {
        raw_flag: *const AtomicBool,
        _registered: bool,
    }

    // SAFETY: CoreAudio invokes the listener on its own HAL thread; raw_flag points into an Arc
    // kept alive for the exact lifetime of this guard and freed only after unregistering.
    unsafe impl Send for DefaultDeviceGuard {}

    impl DefaultDeviceGuard {
        pub(super) fn register(failed: Arc<AtomicBool>) -> Option<Self> {
            let addr = AudioObjectPropertyAddress {
                selector: K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
                scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
                element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
            };
            let raw_flag = Arc::into_raw(failed);
            let status = unsafe {
                AudioObjectAddPropertyListener(
                    K_AUDIO_OBJECT_SYSTEM_OBJECT,
                    &addr,
                    on_default_device_changed,
                    raw_flag as *mut c_void,
                )
            };
            if status == 0 {
                Some(Self { raw_flag, _registered: true })
            } else {
                // SAFETY: listener was not registered; reclaim Arc refcount immediately.
                unsafe { drop(Arc::from_raw(raw_flag)) };
                None
            }
        }
    }

    impl Drop for DefaultDeviceGuard {
        fn drop(&mut self) {
            let addr = AudioObjectPropertyAddress {
                selector: K_AUDIO_HARDWARE_PROPERTY_DEFAULT_OUTPUT_DEVICE,
                scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
                element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
            };
            unsafe {
                let _ = AudioObjectRemovePropertyListener(
                    K_AUDIO_OBJECT_SYSTEM_OBJECT,
                    &addr,
                    on_default_device_changed,
                    self.raw_flag as *mut c_void,
                );
                drop(Arc::from_raw(self.raw_flag));
            }
        }
    }
}

enum Keepalive {
    Device {
        #[allow(dead_code)]
        stream: cpal::Stream,
        #[cfg(target_os = "macos")]
        #[allow(dead_code)]
        device_guard: Option<macos_device_monitor::DefaultDeviceGuard>,
    },
    Timer(#[allow(dead_code)] TimerGuard),
}

pub struct Output {
    producer: Producer<f32>,
    capacity_frames: usize,
    pub rate: u32,
    failed: Arc<AtomicBool>,
    consumed_frames: Arc<AtomicU64>,
    driver_latency_ms: Arc<AtomicU64>,
    _keepalive: Keepalive,
}

impl Output {
    pub fn create(shared: Arc<Shared>) -> Self {
        match Self::try_device(shared.clone()) {
            Some(o) => o,
            None => Self::timer(shared),
        }
    }

    pub fn free_frames(&self) -> usize {
        self.producer.slots() / 2
    }

    pub fn buffered_frames(&self) -> usize {
        self.capacity_frames.saturating_sub(self.free_frames())
    }

    pub fn driver_latency_ms(&self) -> u64 {
        self.driver_latency_ms.load(Ordering::Relaxed)
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn is_timer(&self) -> bool {
        matches!(self._keepalive, Keepalive::Timer(_))
    }

    pub fn consumed_frames(&self) -> u64 {
        self.consumed_frames.load(Ordering::Relaxed)
    }

    pub fn push(&mut self, stereo: &[f32]) {
        let writable = stereo.len().min(self.producer.slots());
        if writable == 0 {
            return;
        }
        if let Ok(mut chunk) = self.producer.write_chunk(writable) {
            let (s1, s2) = chunk.as_mut_slices();
            let n1 = s1.len();
            s1.copy_from_slice(&stereo[..n1]);
            if !s2.is_empty() {
                s2.copy_from_slice(&stereo[n1..writable]);
            }
            chunk.commit_all();
        }
    }

    fn ring(rate: u32) -> (Producer<f32>, Consumer<f32>, usize) {
        let frames = ((rate as u64 * RING_MS) / 1000).max(2048) as usize;
        let (p, c) = RingBuffer::new(frames * 2);
        (p, c, frames)
    }

    fn open_with_config(
        device: &cpal::Device,
        format: SampleFormat,
        stream_config: cpal::StreamConfig,
        shared: Arc<Shared>,
    ) -> Option<Self> {
        let rate = stream_config.sample_rate;
        let channels = stream_config.channels as usize;
        let (producer, consumer, capacity_frames) = Self::ring(rate);
        let failed = Arc::new(AtomicBool::new(false));
        let consumed_frames = Arc::new(AtomicU64::new(0));
        let driver_latency_ms = Arc::new(AtomicU64::new(FALLBACK_DRIVER_LATENCY_MS));
        let pull = Pull::new(consumer, shared, rate);
        let f = failed.clone();
        let c = consumed_frames.clone();
        let lat = driver_latency_ms.clone();
        let stream = match format {
            SampleFormat::F32 => build::<f32>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::F64 => build::<f64>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::I16 => build::<i16>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::I24 => build::<cpal::I24>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::I32 => build::<i32>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::I64 => build::<i64>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::I8 => build::<i8>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::U16 => build::<u16>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::U24 => build::<cpal::U24>(device, &stream_config, pull, channels, f, c, lat),
            SampleFormat::U8 => build::<u8>(device, &stream_config, pull, channels, f, c, lat),
            _ => None,
        }?;
        stream.play().ok()?;
        #[cfg(target_os = "macos")]
        let device_guard = macos_device_monitor::DefaultDeviceGuard::register(failed.clone());
        Some(Self {
            producer,
            capacity_frames,
            rate,
            failed,
            consumed_frames,
            driver_latency_ms,
            _keepalive: Keepalive::Device {
                stream,
                #[cfg(target_os = "macos")]
                device_guard,
            },
        })
    }

    pub(super) fn try_device(shared: Arc<Shared>) -> Option<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        if let Ok(config) = device.default_output_config() {
            let format = config.sample_format();
            let stream_config: cpal::StreamConfig = config.into();
            if let Some(out) = Self::open_with_config(&device, format, stream_config, shared.clone()) {
                return Some(out);
            }
        }
        // Fallback for virtual/surround drivers or DACs whose default config fails to open:
        // prefer stereo 48kHz/44.1kHz F32/I32/I24/I16 configs.
        let mut ranges: Vec<_> = device.supported_output_configs().ok()?.collect();
        ranges.sort_by_key(|r| {
            let ch_pen = if r.channels() == 2 { 0 } else { 1 };
            let fmt_pen = match r.sample_format() {
                SampleFormat::F32 => 0,
                SampleFormat::I32 | SampleFormat::I24 => 1,
                SampleFormat::I16 => 2,
                _ => 3,
            };
            (ch_pen, fmt_pen)
        });
        for range in ranges {
            let target_rate = if range.min_sample_rate() <= 48_000 && range.max_sample_rate() >= 48_000 {
                48_000
            } else if range.min_sample_rate() <= 44_100 && range.max_sample_rate() >= 44_100 {
                44_100
            } else {
                range.max_sample_rate()
            };
            let format = range.sample_format();
            let cfg: cpal::StreamConfig = range.with_sample_rate(target_rate).into();
            if let Some(out) = Self::open_with_config(&device, format, cfg, shared.clone()) {
                return Some(out);
            }
        }
        None
    }

    /// Without a sound card the song still has to progress in real time.
    pub(super) fn timer(shared: Arc<Shared>) -> Self {
        const RATE: u32 = 44_100;
        let (producer, consumer, capacity_frames) = Self::ring(RATE);
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let state2 = state.clone();
        let consumed_frames = Arc::new(AtomicU64::new(0));
        let consumed2 = consumed_frames.clone();
        let mut pull = Pull::new(consumer, shared, RATE);
        let handle = std::thread::Builder::new()
            .name("audio-timer".into())
            .spawn(move || {
                let start = Instant::now();
                let mut simulated = 0u64;
                let (lock, cvar) = &*state2;
                let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*stopped {
                    drop(stopped);
                    let elapsed = (start.elapsed().as_secs_f64() * RATE as f64) as u64;
                    let frames = elapsed.saturating_sub(simulated).min(u64::from(RATE / 4));
                    if frames > 0 {
                        pull.drain_silent(frames as usize);
                        consumed2.fetch_add(frames, Ordering::Relaxed);
                    }
                    simulated = elapsed;
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if *guard {
                        break;
                    }
                    let (next_guard, _) = cvar
                        .wait_timeout(guard, Duration::from_millis(10))
                        .unwrap_or_else(|e| e.into_inner());
                    stopped = next_guard;
                }
            })
            .ok();
        Self {
            producer,
            capacity_frames,
            rate: RATE,
            failed: Arc::new(AtomicBool::new(false)),
            consumed_frames,
            driver_latency_ms: Arc::new(AtomicU64::new(0)),
            _keepalive: Keepalive::Timer(TimerGuard { state, handle }),
        }
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut pull: Pull,
    channels: usize,
    failed: Arc<AtomicBool>,
    consumed_frames: Arc<AtomicU64>,
    driver_latency_ms: Arc<AtomicU64>,
) -> Option<cpal::Stream>
where
    T: SizedSample + FromSample<f32> + Sample,
{
    device
        .build_output_stream(
            config.clone(),
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                // Measure real output latency dynamically from OS audio timestamps (CoreAudio / PipeWire / WASAPI).
                let ts = info.timestamp();
                if let Some(delta) = ts.playback.checked_duration_since(ts.callback) {
                    let measured_ms = delta.as_millis() as u64;
                    if (1..=500).contains(&measured_ms) {
                        let prev = driver_latency_ms.load(Ordering::Relaxed);
                        let smoothed = if prev == 0 {
                            measured_ms
                        } else {
                            (prev * 7 + measured_ms) / 8
                        };
                        driver_latency_ms.store(smoothed, Ordering::Relaxed);
                    }
                }
                let count = pull.fill_interleaved(data, channels);
                if count > 0 {
                    consumed_frames.fetch_add(count, Ordering::Relaxed);
                }
            },
            move |err: cpal::Error| {
                // Under-runs are harmless; anything else means the device went away.
                if !matches!(err.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied) {
                    failed.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flush_acknowledges_discarded_frames_before_the_next_deck_writes() {
        let shared = Arc::new(Shared::new());
        shared.paused.store(false, Ordering::Relaxed);
        let (mut producer, consumer) = RingBuffer::new(8);
        let mut pull = Pull::new(consumer, shared.clone(), 44_100);
        producer.push(1.0).unwrap();
        producer.push(1.0).unwrap();
        shared.flush_epoch.fetch_add(1, Ordering::Release);
        assert!(shared.waiting_for_flush());
        assert_eq!(pull.next_frame(), [0.0, 0.0]);
        assert!(!shared.waiting_for_flush());
        producer.push(-1.0).unwrap();
        producer.push(-1.0).unwrap();
        assert!(pull.next_frame().into_iter().all(|sample| sample < 0.0));
    }

    #[test]
    fn batched_fill_interleaved_matches_stereo_and_mono_downmix() {
        let shared = Arc::new(Shared::new());
        shared.paused.store(false, Ordering::Relaxed);
        shared.volume_bits.store(1.0f32.to_bits(), Ordering::Relaxed);
        let (mut producer, consumer) = RingBuffer::new(16);
        let mut pull = Pull::new(consumer, shared, 48_000);
        pull.level = 1.0;
        for (l, r) in [(0.4f32, 0.8f32), (-0.2, 0.6)] {
            producer.push(l).unwrap();
            producer.push(r).unwrap();
        }
        let mut mono = [0.0f32; 2];
        assert_eq!(pull.fill_interleaved(&mut mono, 1), 2);
        assert!((mono[0] - 0.6).abs() < 1e-4, "mono[0]={}", mono[0]);
        assert!((mono[1] - 0.2).abs() < 1e-4, "mono[1]={}", mono[1]);
    }

    #[test]
    fn timer_output_stops_background_thread_on_drop() {
        let shared = Arc::new(Shared::new());
        let out = Output::timer(shared);
        let consumed_ref = out.consumed_frames.clone();
        std::thread::sleep(Duration::from_millis(25));
        assert!(consumed_ref.load(Ordering::Relaxed) > 0);
        drop(out);
        let after_drop = consumed_ref.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(
            consumed_ref.load(Ordering::Relaxed),
            after_drop,
            "timer background thread must exit promptly on Output::drop"
        );
    }
}

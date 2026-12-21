use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use tokio::sync::mpsc;

pub const TARGET_SAMPLE_RATE: u32 = 48_000;
pub const FRAME_SAMPLES: usize = 2048;
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 2;

fn pick_input_device(host: &cpal::Host) -> Result<cpal::Device> {
    if let Ok(mut devices) = host.input_devices() {
        if let Some(pulse) = devices.find(|d| d.name().ok().as_deref() == Some("pulse")) {
            return Ok(pulse);
        }
    }
    host.default_input_device()
        .context("no default microphone device found")
}

/// Check default input device availability and config for `--selftest`.
/// Does not start recording.
pub fn check_default_microphone() -> Result<String> {
    let host = cpal::default_host();
    let device = pick_input_device(&host)?;
    let name = device.name().unwrap_or_else(|_| "unknown".to_string());
    let config = device
        .default_input_config()
        .context("failed to query default input config")?;
    Ok(format!(
        "{} (default: {} Hz, {} ch, {:?})",
        name,
        config.sample_rate().0,
        config.channels(),
        config.sample_format()
    ))
}

/// Stateful linear resampler + 2048-sample PCM16LE frame chunker.
pub struct AudioChunker {
    in_rate: u32,
    out_rate: u32,
    pos: f64,
    prev_sample: Option<f32>,
    pending_i16: Vec<i16>,
}

impl AudioChunker {
    pub fn new(in_rate: u32) -> Self {
        Self {
            in_rate: in_rate.max(1),
            out_rate: TARGET_SAMPLE_RATE,
            pos: 0.0,
            prev_sample: None,
            pending_i16: Vec::with_capacity(FRAME_SAMPLES * 2),
        }
    }

    /// Push mono `f32` samples in `[-1.0, 1.0]` and return any complete 2048-sample PCM16LE frames.
    pub fn push_mono_f32(&mut self, samples: &[f32]) -> Vec<Vec<u8>> {
        if samples.is_empty() {
            return Vec::new();
        }

        if self.in_rate == self.out_rate {
            for &s in samples {
                self.pending_i16.push(f32_to_i16(s));
            }
        } else {
            // Linear interpolation across input samples.
            let step = self.in_rate as f64 / self.out_rate as f64;
            let mut input_with_prev = Vec::with_capacity(samples.len() + 1);
            let offset = if let Some(prev) = self.prev_sample {
                input_with_prev.push(prev);
                1.0
            } else {
                0.0
            };
            input_with_prev.extend_from_slice(samples);
            self.pos += offset;

            while self.pos + 1.0 < input_with_prev.len() as f64 {
                let idx = self.pos.floor() as usize;
                let frac = (self.pos - idx as f64) as f32;
                let s0 = input_with_prev[idx];
                let s1 = input_with_prev[idx + 1];
                let interp = s0 + (s1 - s0) * frac;
                self.pending_i16.push(f32_to_i16(interp));
                self.pos += step;
            }

            // Keep position relative to the next buffer's prepended `prev_sample`.
            self.pos -= (input_with_prev.len() - 1) as f64;
            if self.pos < 0.0 {
                self.pos = 0.0;
            }
            self.prev_sample = samples.last().copied();
        }

        let mut frames = Vec::new();
        while self.pending_i16.len() >= FRAME_SAMPLES {
            let mut bytes = Vec::with_capacity(FRAME_BYTES);
            for sample in self.pending_i16.drain(..FRAME_SAMPLES) {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            frames.push(bytes);
        }
        frames
    }
}

#[inline]
fn f32_to_i16(s: f32) -> i16 {
    let clamped = s.clamp(-1.0, 1.0);
    (clamped * 32767.0).round() as i16
}

fn downmix_to_mono_f32<T, F>(data: &[T], channels: usize, to_f32: F) -> Vec<f32>
where
    F: Fn(&T) -> f32,
{
    if channels <= 1 {
        return data.iter().map(to_f32).collect();
    }
    let mut mono = Vec::with_capacity(data.len() / channels);
    for frame in data.chunks_exact(channels) {
        let sum: f32 = frame.iter().map(&to_f32).sum();
        mono.push(sum / channels as f32);
    }
    mono
}

#[derive(Debug, Clone, Copy)]
pub struct InputConfigCandidate {
    pub min_rate: u32,
    pub max_rate: u32,
    pub channels: u16,
    pub format: SampleFormat,
}

pub fn is_supported_sample_format(fmt: SampleFormat) -> bool {
    matches!(fmt, SampleFormat::I16 | SampleFormat::F32 | SampleFormat::U16)
}

pub fn select_input_config(
    default_rate: u32,
    default_channels: u16,
    default_format: SampleFormat,
    supported: &[InputConfigCandidate],
) -> (u32, u16, SampleFormat) {
    let mut fallback_48k: Option<(u16, SampleFormat)> = None;
    for c in supported {
        if !is_supported_sample_format(c.format) {
            continue;
        }
        if c.min_rate <= TARGET_SAMPLE_RATE && c.max_rate >= TARGET_SAMPLE_RATE {
            if c.channels == 1 && c.format == SampleFormat::I16 {
                return (TARGET_SAMPLE_RATE, 1, SampleFormat::I16);
            }
            if fallback_48k.is_none() {
                fallback_48k = Some((c.channels, c.format));
            }
        }
    }
    if let Some((ch, fmt)) = fallback_48k {
        return (TARGET_SAMPLE_RATE, ch, fmt);
    }
    (default_rate, default_channels, default_format)
}

/// Handle to a running microphone capture session. Dropping or calling `stop()` ends capture.
pub struct AudioCapture {
    stop_flag: Arc<AtomicBool>,
    join_handle: Option<thread::JoinHandle<()>>,
}

impl AudioCapture {
    pub fn start(frame_tx: mpsc::Sender<Vec<u8>>, err_tx: mpsc::UnboundedSender<String>) -> Result<Self> {
        let host = cpal::default_host();
        let device = pick_input_device(&host)?;
        let default_cfg = device
            .default_input_config()
            .context("failed to query default microphone config")?;

        let candidates: Vec<InputConfigCandidate> = device
            .supported_input_configs()
            .map(|iter| {
                iter.map(|r| InputConfigCandidate {
                    min_rate: r.min_sample_rate().0,
                    max_rate: r.max_sample_rate().0,
                    channels: r.channels(),
                    format: r.sample_format(),
                })
                .collect()
            })
            .unwrap_or_default();

        let (rate_u32, chosen_channels, chosen_format) = select_input_config(
            default_cfg.sample_rate().0,
            default_cfg.channels(),
            default_cfg.sample_format(),
            &candidates,
        );
        let chosen_rate = cpal::SampleRate(rate_u32);

        let stream_config = StreamConfig {
            channels: chosen_channels,
            sample_rate: chosen_rate,
            buffer_size: cpal::BufferSize::Default,
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);

        let join_handle = thread::Builder::new()
            .name("audio-capture".to_string())
            .spawn(move || {
                let mut chunker = AudioChunker::new(chosen_rate.0);
                let channels = chosen_channels as usize;

                let err_cb_tx = err_tx.clone();
                let err_callback = move |err: cpal::StreamError| {
                    let _ = err_cb_tx.send(format!("audio stream error: {err}"));
                };

                let frame_tx_i16 = frame_tx.clone();
                let frame_tx_f32 = frame_tx.clone();
                let frame_tx_u16 = frame_tx;

                let stream_res = match chosen_format {
                    SampleFormat::I16 => device.build_input_stream(
                        &stream_config,
                        move |data: &[i16], _| {
                            let mono = downmix_to_mono_f32(data, channels, |&s| s as f32 / 32768.0);
                            for frame in chunker.push_mono_f32(&mono) {
                                let _ = frame_tx_i16.try_send(frame);
                            }
                        },
                        err_callback,
                        None,
                    ),
                    SampleFormat::F32 => device.build_input_stream(
                        &stream_config,
                        move |data: &[f32], _| {
                            let mono = downmix_to_mono_f32(data, channels, |&s| s);
                            for frame in chunker.push_mono_f32(&mono) {
                                let _ = frame_tx_f32.try_send(frame);
                            }
                        },
                        err_callback,
                        None,
                    ),
                    SampleFormat::U16 => device.build_input_stream(
                        &stream_config,
                        move |data: &[u16], _| {
                            let mono = downmix_to_mono_f32(data, channels, |&s| {
                                (s as f32 - 32768.0) / 32768.0
                            });
                            for frame in chunker.push_mono_f32(&mono) {
                                let _ = frame_tx_u16.try_send(frame);
                            }
                        },
                        err_callback,
                        None,
                    ),
                    _other => Err(cpal::BuildStreamError::StreamConfigNotSupported),
                };

                let stream = match stream_res {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(anyhow::anyhow!("failed to build audio stream: {e}")));
                        return;
                    }
                };

                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(anyhow::anyhow!("failed to start audio stream: {e}")));
                    return;
                }

                let _ = ready_tx.send(Ok(()));

                while !stop_clone.load(Ordering::Relaxed) {
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                drop(stream);
            })
            .context("failed to spawn audio capture thread")?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop_flag,
                join_handle: Some(join_handle),
            }),
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::Relaxed);
                let _ = join_handle.join();
                Err(e)
            }
            Err(e) => {
                stop_flag.store(true, Ordering::Relaxed);
                let _ = join_handle.join();
                Err(anyhow::anyhow!("audio capture thread exited unexpectedly: {e}"))
            }
        }
    }

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.join_handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.join_handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_48k_produces_exact_2048_sample_frames() {
        let mut chunker = AudioChunker::new(48_000);
        let input = vec![0.25f32; 4096];
        let frames = chunker.push_mono_f32(&input);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].len(), FRAME_BYTES);
        assert_eq!(frames[1].len(), FRAME_BYTES);
    }

    #[test]
    fn linear_resampler_upsamples_24k_to_48k() {
        let mut chunker = AudioChunker::new(24_000);
        // 1025 samples at 24 kHz -> ~2048+ samples at 48 kHz
        let input: Vec<f32> = (0..1026).map(|i| (i as f32 / 1026.0) * 0.5).collect();
        let frames = chunker.push_mono_f32(&input);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].len(), FRAME_BYTES);
    }

    #[test]
    fn select_input_config_skips_unsupported_48k_formats_and_falls_back() {
        let candidates = vec![
            InputConfigCandidate {
                min_rate: 48_000,
                max_rate: 48_000,
                channels: 2,
                format: SampleFormat::I32,
            },
            InputConfigCandidate {
                min_rate: 48_000,
                max_rate: 48_000,
                channels: 1,
                format: SampleFormat::F64,
            },
        ];
        let selected = select_input_config(44_100, 2, SampleFormat::F32, &candidates);
        assert_eq!(selected, (44_100, 2, SampleFormat::F32));

        let with_valid = vec![
            candidates[0],
            InputConfigCandidate {
                min_rate: 48_000,
                max_rate: 48_000,
                channels: 2,
                format: SampleFormat::F32,
            },
        ];
        let selected2 = select_input_config(44_100, 2, SampleFormat::F32, &with_valid);
        assert_eq!(selected2, (48_000, 2, SampleFormat::F32));
    }

    #[tokio::test]
    #[ignore]
    async fn audio_capture_pulse_receives_nonzero_samples() {
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(32);
        let (err_tx, mut err_rx) = mpsc::unbounded_channel::<String>();
        let cap = AudioCapture::start(tx, err_tx).expect("AudioCapture::start failed");
        let mut peak: i16 = 0;
        let mut frames = 0usize;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(600);
        while tokio::time::Instant::now() < deadline && frames < 10 {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                err = err_rx.recv() => {
                    if let Some(e) = err {
                        panic!("audio stream error: {e}");
                    }
                }
                maybe_frame = rx.recv() => {
                    if let Some(bytes) = maybe_frame {
                        frames += 1;
                        for chunk in bytes.chunks_exact(2) {
                            let s = i16::from_le_bytes([chunk[0], chunk[1]]).saturating_abs();
                            if s > peak {
                                peak = s;
                            }
                        }
                    }
                }
            }
        }
        cap.stop();
        println!("captured frames={frames} peak={peak}");
        assert!(frames > 0, "expected audio frames");
        assert!(peak > 0, "expected non-zero microphone samples");
    }
}

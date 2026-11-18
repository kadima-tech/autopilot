//! The microphone and what it records. Capture lives on its own thread (a
//! cpal stream is not `Send`) and exists only while a [`Microphone`] does.

use autopilot_shared::voice::Failure;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;

/// Recorded speech, mono 16-bit, held only in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    pub samples: Vec<i16>,
    pub rate: u32,
}

impl Clip {
    pub fn from_mono(samples: &[f32], rate: u32) -> Self {
        Self {
            samples: samples.iter().map(|sample| to_i16(*sample)).collect(),
            rate,
        }
    }

    /// The samples as the models take them, in -1..1.
    pub fn mono(&self) -> Vec<f32> {
        self.samples
            .iter()
            .map(|sample| *sample as f32 / i16::MAX as f32)
            .collect()
    }

    pub fn seconds(&self) -> f32 {
        self.samples.len() as f32 / self.rate.max(1) as f32
    }

    pub fn wav(&self) -> Vec<u8> {
        let data = (self.samples.len() * 2) as u32;
        let mut out = Vec::with_capacity(44 + data as usize);
        out.extend(b"RIFF");
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes()); // PCM
        out.extend(1u16.to_le_bytes()); // mono
        out.extend(self.rate.to_le_bytes());
        out.extend((self.rate * 2).to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        out.extend(self.samples.iter().flat_map(|s| s.to_le_bytes()));
        out
    }
}

fn to_i16(sample: f32) -> i16 {
    (sample.clamp(-1., 1.) * i16::MAX as f32) as i16
}

/// Mix interleaved frames down to mono.
pub fn to_mono(frame_samples: &[f32], channels: usize) -> impl Iterator<Item = f32> + '_ {
    frame_samples
        .chunks(channels.max(1))
        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
}

/// An open microphone. Dropping it ends capture.
pub struct Microphone {
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
    /// The device's sample rate; what `sink` is handed.
    pub rate: u32,
}

impl Microphone {
    /// Open the default input and hand every chunk it captures, mixed to
    /// mono, to `sink` on the audio thread. Blocks until the stream is running
    /// or has failed, so call it off the UI thread.
    pub fn open(sink: impl FnMut(Vec<f32>) + Send + 'static) -> Result<Self, Failure> {
        let (stop, stopped) = channel::<()>();
        let (ready, started) = channel::<Result<u32, Failure>>();
        let thread = std::thread::spawn(move || {
            let mut sink = sink;
            let open = || -> Result<(cpal::Stream, u32), Failure> {
                let device = cpal::default_host()
                    .default_input_device()
                    .ok_or_else(|| Failure::NoMicrophone("no input device".into()))?;
                let config = device
                    .default_input_config()
                    .map_err(|e| classify(&e.to_string()))?;
                let (rate, channels) = (config.sample_rate(), config.channels() as usize);
                let on_error = |e| eprintln!("autopilot voice: {e}");
                let stream = match config.sample_format() {
                    cpal::SampleFormat::F32 => device.build_input_stream(
                        config.into(),
                        move |data: &[f32], _| sink(to_mono(data, channels).collect()),
                        on_error,
                        None,
                    ),
                    cpal::SampleFormat::I16 => device.build_input_stream(
                        config.into(),
                        move |data: &[i16], _| {
                            let floats: Vec<f32> =
                                data.iter().map(|s| *s as f32 / i16::MAX as f32).collect();
                            sink(to_mono(&floats, channels).collect())
                        },
                        on_error,
                        None,
                    ),
                    other => {
                        return Err(Failure::NoMicrophone(format!(
                            "unsupported sample format {other:?}"
                        )))
                    }
                }
                .map_err(|e| classify(&e.to_string()))?;
                stream.play().map_err(|e| classify(&e.to_string()))?;
                Ok((stream, rate))
            };
            match open() {
                Ok((stream, rate)) => {
                    let _ = ready.send(Ok(rate));
                    let _ = stopped.recv();
                    drop(stream);
                }
                Err(failure) => {
                    let _ = ready.send(Err(failure));
                }
            }
        });
        match started.recv() {
            Ok(Ok(rate)) => Ok(Self {
                stop,
                thread: Some(thread),
                rate,
            }),
            Ok(Err(failure)) => Err(failure),
            Err(_) => Err(Failure::NoMicrophone("capture thread ended".into())),
        }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn classify(error: &str) -> Failure {
    let lower = error.to_lowercase();
    if lower.contains("permission") || lower.contains("denied") || lower.contains("not authorized")
    {
        Failure::PermissionDenied
    } else {
        Failure::NoMicrophone(error.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_has_a_pcm_header_and_the_samples() {
        let clip = Clip {
            samples: vec![0, 1000, -1000],
            rate: 16_000,
        };
        let wav = clip.wav();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes([wav[48], wav[49]]), -1000);
    }

    #[test]
    fn frames_mix_down_to_mono_and_clip_to_sixteen_bits() {
        let mono: Vec<f32> = to_mono(&[1., -1., 0.5, 0.5], 2).collect();
        assert_eq!(mono, [0., 0.5]);
        let clip = Clip::from_mono(&[0.5, 2., -2.], 16_000);
        assert_eq!(
            clip.samples,
            [(0.5 * i16::MAX as f32) as i16, i16::MAX, -i16::MAX]
        );
        assert_eq!(clip.seconds(), 3. / 16_000.);
    }

    #[test]
    fn a_refused_microphone_is_told_apart_from_a_missing_one() {
        assert_eq!(classify("Permission denied"), Failure::PermissionDenied);
        assert_eq!(
            classify("device unplugged"),
            Failure::NoMicrophone("device unplugged".into())
        );
    }
}

//! Audio output through cpal. The device callback pulls samples from
//! [`Shared`] and, by doing so, drives the playback clock.

use std::sync::Arc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::shared::Shared;

/// The default output device and the format it wants.
pub(super) struct Device {
    device: cpal::Device,
    config: cpal::StreamConfig,
}

/// A running output stream. Dropping it stops the sound.
pub(super) struct Output {
    _stream: cpal::Stream,
}

impl Device {
    pub fn open_default() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("no audio output device")?;
        let config = device
            .default_output_config()
            .map_err(|e| format!("no usable audio output format: {e}"))?
            .config();
        if config.channels == 0 || config.sample_rate == 0 {
            return Err("audio output reports an empty format".to_owned());
        }
        Ok(Self { device, config })
    }

    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.config.channels
    }

    pub fn start(self, shared: Arc<Shared>) -> Result<Output, String> {
        let lost = shared.clone();
        let stream = self
            .device
            .build_output_stream(
                &self.config,
                move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    let timestamp = info.timestamp();
                    let delay = timestamp
                        .playback
                        .duration_since(&timestamp.callback)
                        .unwrap_or(Duration::ZERO);
                    shared.fill_audio(out, delay);
                },
                move |error| match error {
                    cpal::StreamError::BufferUnderrun => log::debug!("audio output: {error}"),
                    // WASAPI stops the stream after any other error, and a
                    // device that is gone (headphones unplugged, Bluetooth
                    // switched off) does so on every host. The clock then
                    // has nothing to follow: play on without sound until
                    // the backend opens a device again.
                    error => {
                        log::warn!("audio output stopped: {error}");
                        lost.lose_audio();
                    }
                },
                None,
            )
            .map_err(|e| format!("could not open audio output: {e}"))?;
        stream
            .play()
            .map_err(|e| format!("could not start audio output: {e}"))?;
        Ok(Output { _stream: stream })
    }
}

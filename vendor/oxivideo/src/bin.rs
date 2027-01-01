// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright © 2023 Adrian <adrian.eddy at gmail>

//! Decodes a file or URL and prints what came out of it.
//!
//! `gpu_video <file-or-url> [seek-seconds]`

use gpu_video::*;
use std::collections::HashMap;

fn main() -> Result<(), VideoProcessingError> {
    let time = std::time::Instant::now();

    let _ = simple_log::new(simple_log::LogConfig::default());

    let mut args = std::env::args().skip(1);
    let Some(input) = args.next() else {
        eprintln!("usage: gpu_video <file-or-url> [seek-seconds]");
        std::process::exit(2);
    };
    let seek_to = args.next().and_then(|x| x.parse::<f64>().ok());

    let mut decoder = Decoder::new(
        input.as_str(),
        DecoderOptions {
            // `GPU_VIDEO_GPU=0` decodes on the first hardware decoder FFmpeg offers.
        gpu_index: std::env::var("GPU_VIDEO_GPU").ok().and_then(|x| x.parse().ok()),
            custom_options: HashMap::from([("threads".to_string(), "0".to_string())]),
            interrupt: None,
        read_ahead_bytes: std::env::var("GPU_VIDEO_READ_AHEAD").ok().and_then(|x| x.parse().ok()),
            buffered_until_us: None,
            wake: None,
        },
    )?;

    for stream in decoder.streams() {
        println!("stream {stream:?}");
    }
    println!("duration: {:?} us", decoder.duration_us());
    if let Ok(info) = decoder.get_video_info() {
        println!(
            "{}x{} {:?} {:.3} fps, {:.1} s",
            info.width,
            info.height,
            info.codec,
            info.fps,
            info.duration_ms / 1000.0
        );
    }
    if let Some(seconds) = seek_to {
        decoder.seek((seconds * 1_000_000.0) as i64)?;
    }

    let mut video = VideoConverter::new(PixelFormat::YUV420P)?;
    let mut audio = AudioConverter::new(48000, 2);
    let (mut video_frames, mut audio_samples) = (0usize, 0usize);
    let (mut first_video, mut first_audio) = (None, None);

    while let Some(mut frame) = decoder.next_frame()? {
        match &mut frame {
            Frame::Video(v) => {
                first_video.get_or_insert(v.timestamp_us());
                let converted = video.convert(v)?;
                if video_frames == 0 {
                    println!(
                        "first video frame: {}x{} {:?} -> {:?}, planes {:?}, {:?} {:?}",
                        v.width(),
                        v.height(),
                        v.format(),
                        converted.format,
                        converted
                            .planes
                            .iter()
                            .map(|p| (p.width, p.height, p.data.len()))
                            .collect::<Vec<_>>(),
                        converted.color_space,
                        converted.color_range
                    );
                }
                video_frames += 1;
            }
            Frame::Audio(a) => {
                first_audio.get_or_insert(a.timestamp_us());
                audio_samples += audio.convert(a)?.len() / audio.channels() as usize;
            }
            Frame::Other => {}
        }
    }

    println!("video: {video_frames} frames, first at {first_video:?}");
    println!(
        "audio: {audio_samples} samples ({:.2} s at 48 kHz), first at {first_audio:?}",
        audio_samples as f64 / 48000.0
    );
    println!("Done in {:.3}s", time.elapsed().as_secs_f64());
    Ok(())
}

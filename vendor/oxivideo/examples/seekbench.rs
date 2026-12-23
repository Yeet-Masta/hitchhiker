//! Times far seeks in a network input while its read-ahead is downloading,
//! the way the player uses the decoder.
//!
//! `seekbench <url> [key=value ...]`: extra FFmpeg options to compare.

use gpu_video::*;
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn main() -> Result<(), VideoProcessingError> {
    let mut args = std::env::args().skip(1);
    let url = args.next().expect("usage: seekbench <url> [key=value ...]");
    let mut options: HashMap<String, String> = [
        ("threads", "0"),
        ("user_agent", "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0"),
        ("reconnect", "1"),
        ("reconnect_streamed", "1"),
        ("reconnect_on_network_error", "1"),
        ("reconnect_delay_max", "4"),
        ("rw_timeout", "20000000"),
        ("extension_picky", "0"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    for pair in args {
        if let Some((k, v)) = pair.split_once('=') {
            options.insert(k.to_owned(), v.to_owned());
        }
    }

    let opened = Instant::now();
    let mut decoder = Decoder::new(
        url.as_str(),
        DecoderOptions {
            gpu_index: Some(0),
            custom_options: options,
            interrupt: None,
            read_ahead_bytes: Some(96 * 1024 * 1024),
            buffered_until_us: None,
            wake: None,
        },
    )?;
    println!("opened in {:.0?}", opened.elapsed());
    for stream in decoder.streams() {
        stream.decode = matches!(stream.stream_type, StreamType::Video);
    }

    // Plays (decodes) for a while, so the read-ahead is mid-download.
    let mut play = |decoder: &mut Decoder, wall: Duration| -> Result<(), VideoProcessingError> {
        let until = Instant::now() + wall;
        while Instant::now() < until {
            if decoder.next_frame()?.is_none() {
                break;
            }
        }
        Ok(())
    };
    play(&mut decoder, Duration::from_secs(3))?;

    let mut first_total = Duration::ZERO;
    let mut exact_total = Duration::ZERO;
    let targets = [190.4, 507.7, 126.9, 380.7, 317.3, 45.2, 600.1, 260.9];
    for target in targets {
        let target_us = (target * 1e6) as i64;
        let started = Instant::now();
        decoder.seek(target_us)?;
        let mut first = None;
        let mut first_pts = 0;
        loop {
            match decoder.next_frame()? {
                Some(Frame::Video(frame)) => {
                    let pts = frame.timestamp_us().unwrap_or(0);
                    if first.is_none() {
                        first = Some(started.elapsed());
                        first_pts = pts;
                    }
                    if pts >= target_us - 20_000 {
                        break;
                    }
                }
                Some(_) => {}
                None => break,
            }
        }
        let exact = started.elapsed();
        let first = first.unwrap_or(exact);
        first_total += first;
        exact_total += exact;
        println!(
            "seek {target:>6.1} s: first frame {:>5.0?} (at {:.2} s), exact frame {:>5.0?}",
            first,
            first_pts as f64 / 1e6,
            exact
        );
        play(&mut decoder, Duration::from_secs(2))?;
    }
    println!(
        "average: first frame {:.0?}, exact frame {:.0?}",
        first_total / targets.len() as u32,
        exact_total / targets.len() as u32
    );
    Ok(())
}

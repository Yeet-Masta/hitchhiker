//! Checks seeks the way the player makes them, on a local file:
//!
//! - through a reader FFmpeg cannot seek, the seek fails, and decoding must
//!   carry on from where it was (it used to wait for good, which the player
//!   showed as Buffering until the next seek);
//! - on the file itself, the seek lands at the target.
//!
//! `seekfail <file>`: any file of 20 s or more, for example one made with
//! `ffmpeg -f lavfi -i testsrc2=size=640x360:rate=30 -t 20 -g 30 test.ts`.

use gpu_video::*;
use std::time::{Duration, Instant};

const TARGET_US: i64 = 15_000_000;

fn open(input: IoType<'static>) -> Result<Decoder, VideoProcessingError> {
    let mut decoder = Decoder::new(input, DecoderOptions {
        gpu_index: None,
        custom_options: Default::default(),
        interrupt: None,
        // Small, so the read-ahead fills and its thread goes to sleep.
        read_ahead_bytes: Some(256 * 1024),
        buffered_until_us: None,
        wake: None,
    })?;
    for stream in decoder.streams() {
        stream.decode = matches!(stream.stream_type, StreamType::Video);
    }
    Ok(decoder)
}

/// Decodes a second of video, then seeks, then reports the first frame
/// decoded after the seek, or `None` if none came within 5 s.
fn seek_and_decode(mut decoder: Decoder) -> Result<(bool, Option<i64>), VideoProcessingError> {
    for _ in 0..30 {
        decoder.next_frame()?;
    }
    std::thread::sleep(Duration::from_millis(500));
    let seeked = decoder.seek(TARGET_US).is_ok();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || loop {
        match decoder.next_frame() {
            Ok(Some(Frame::Video(frame))) => {
                let _ = tx.send(frame.timestamp_us().unwrap_or(0));
                return;
            }
            Ok(Some(_)) => {}
            _ => return,
        }
    });
    Ok((seeked, rx.recv_timeout(Duration::from_secs(5)).ok()))
}

fn main() -> Result<(), VideoProcessingError> {
    let path = std::env::args().nth(1).expect("usage: seekfail <file>");
    let started = Instant::now();

    let (seeked, first) = seek_and_decode(open(IoType::from(path.clone()))?)?;
    match (seeked, first) {
        // Within a keyframe interval or so: MPEG-TS seeks are not exact.
        (true, Some(pts)) if (pts - TARGET_US).abs() < 2_000_000 => {
            println!("file: seek landed at {:.2} s", pts as f64 / 1e6)
        }
        other => {
            println!("file: seek went wrong: {other:?}");
            std::process::exit(1);
        }
    }

    let reader = IoType::from_read(std::fs::File::open(&path).expect("cannot open the file"), None);
    let (seeked, first) = seek_and_decode(open(reader)?)?;
    match (seeked, first) {
        (true, _) => println!("unseekable input: the seek unexpectedly worked; nothing checked"),
        (false, Some(pts)) => println!("unseekable input: seek failed, decoding went on at {:.2} s", pts as f64 / 1e6),
        (false, None) => {
            println!("unseekable input: seek failed and decoding STOPPED");
            std::process::exit(1);
        }
    }

    println!("done in {:.1?}", started.elapsed());
    Ok(())
}

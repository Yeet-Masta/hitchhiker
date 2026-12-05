//! Asks Return YouTube Dislike, SponsorBlock and DeArrow about one video.
//! `cargo run --release -p hh-api --example community -- <video id>`

use hh_api::community;

#[tokio::main]
async fn main() {
    let id = std::env::args().nth(1).unwrap_or_else(|| "dQw4w9WgXcQ".to_owned());
    println!("votes: {:?}", community::votes(&id).await);
    let categories: Vec<String> = community::CATEGORIES.iter().map(|(k, _)| k.to_string()).collect();
    match community::segments(&id, &categories).await {
        Ok(segments) => {
            for s in segments {
                println!("segment {:.1}-{:.1} {}", s.start, s.end, s.label());
            }
        }
        Err(e) => println!("segments: {e}"),
    }
    println!("title: {:?}", community::title(&id).await);
}

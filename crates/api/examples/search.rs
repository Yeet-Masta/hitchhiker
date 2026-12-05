//! Prints search results: `cargo run -p hh-api --example search -- <terms>`.
//! Live streams are marked, which makes this a quick way to find one.
//! Filters go first: `--long`, `--short`, `--today`, `--channels`, `--views`.

use hh_api::{SearchDate, SearchKind, SearchLength, SearchOptions, SearchSort};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut options = SearchOptions::default();
    let mut terms = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--long" => options.length = SearchLength::Long,
            "--short" => options.length = SearchLength::Short,
            "--today" => options.date = SearchDate::Today,
            "--channels" => options.kind = SearchKind::Channels,
            "--views" => options.sort = SearchSort::ViewCount,
            _ => terms.push(arg),
        }
    }
    let client = hh_api::Client::connect().await?;
    let page = client.search_with(&terms.join(" "), &options).await?;
    for channel in page.channels {
        println!("{} CHAN {}", channel.id, channel.name);
    }
    for video in page.videos {
        let live = if video.is_live { "LIVE" } else { "    " };
        println!("{} {live} {:>8} {}", video.id, video.duration.unwrap_or_default(), video.title);
    }
    Ok(())
}

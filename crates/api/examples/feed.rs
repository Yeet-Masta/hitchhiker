//! Reads the endless recommended feed anonymously, a few loads deep:
//! `cargo run -p hh-api --example feed -- [loads]`. Prints how many videos
//! each load brings and how many are new.

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let loads: usize = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(8);
    let client = hh_api::Client::connect().await?;
    let mut seen = std::collections::HashSet::new();
    let mut page = client.feed().await?;
    for load in 1..=loads {
        let new = page.videos.iter().filter(|v| seen.insert(v.id.clone())).count();
        println!(
            "load {load}: {} videos, {new} new, first: {:?}, more: {}",
            page.videos.len(),
            page.videos.first().map(|v| v.title.as_str()),
            page.more.is_some()
        );
        let Some(more) = page.more.take() else { break };
        page = client.more_feed(&more).await?;
    }
    Ok(())
}

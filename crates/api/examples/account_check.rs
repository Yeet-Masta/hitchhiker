//! Signs in from the application's saved credentials and exercises every
//! page, account and public: `cargo run -p hh-api --example account_check`.
//! Prints counts and the first entry of each feed; never the credentials.

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    let base = std::path::PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA")?);
    #[cfg(not(windows))]
    let base = std::path::PathBuf::from(std::env::var_os("HOME").ok_or("HOME")?).join(".config");
    let saved = std::fs::read_to_string(base.join("hitchhiker/account.json"))?;

    let client = hh_api::Client::connect().await?;
    client.restore_sign_in(&saved).await?;
    println!("signed in: {}", client.signed_in());

    let first = |v: &[hh_api::VideoSummary]| {
        v.first()
            .map(|v| format!("{} | {} | {:?} | {:?} | {:?}", v.title, v.channel, v.views, v.published, v.duration))
            .unwrap_or_default()
    };
    for (name, result) in [
        ("subscriptions", client.subscriptions().await),
        ("history", client.history().await),
    ] {
        match result {
            Ok(mut page) => {
                println!("{name}: {} videos; first: {}", page.videos.len(), first(&page.videos));
                // Scrolling loads the rest: a few more pages.
                for _ in 0..3 {
                    let Some(token) = page.continuation.take() else { break };
                    match client.more_account_videos(&token).await {
                        Ok(more) => {
                            println!("  more {name}: {} videos; first: {}", more.videos.len(), first(&more.videos));
                            page = more;
                        }
                        Err(e) => println!("  more {name} FAILED: {e}"),
                    }
                }
            }
            Err(e) => println!("{name} FAILED: {e}"),
        }
    }
    match client.subscribed_channels().await {
        Ok(channels) => {
            println!("subscribed channels: {}", channels.len());
            for c in channels.iter().take(3) {
                println!("  {} | {:?} | {:?} | {}", c.name, c.handle, c.subscribers, c.avatar_url.is_some());
            }
            for c in channels.iter().take(3) {
                println!("  description of {}: {:?}", c.name, client.channel_description(&c.id).await);
            }
        }
        Err(e) => println!("subscribed channels FAILED: {e}"),
    }
    // The recommended feed, read deep: it should stay the account's.
    match client.feed().await {
        Ok(mut page) => {
            let mut seen = std::collections::HashSet::new();
            for load in 1..=20 {
                let new = page.videos.iter().filter(|v| seen.insert(v.id.clone())).count();
                println!("feed load {load}: {} videos, {new} new; next: {}", page.videos.len(), kind(&format!("{:?}", page.more)));
                let Some(more) = page.more.take() else { break };
                page = match client.more_feed(&more).await {
                    Ok(page) => page,
                    Err(e) => { println!("feed FAILED: {e}"); break }
                };
            }
        }
        Err(e) => println!("feed FAILED: {e}"),
    }
    match client.home().await {
        Ok(mut page) => {
            for shelf in &page.shelves {
                println!("home shelf {:?}: {} videos", shelf.title, shelf.videos.len());
            }
            // The page goes on as it is scrolled: a few more loads.
            for load in 1..=12 {
                let Some(more) = page.more.take() else {
                    println!("home ends after load {load}");
                    break;
                };
                match client.more_home(&more).await {
                    Ok(next) => {
                        let videos: usize = next.shelves.iter().map(|s| s.videos.len()).sum();
                        let titles: Vec<&str> = next.shelves.iter().take(3).map(|s| s.title.as_str()).collect();
                        println!(
                            "home load {}: {} shelves, {videos} videos, next: {}, {titles:?}",
                            load + 1,
                            next.shelves.len(),
                            kind(&format!("{:?}", next.more))
                        );
                        page = next;
                    }
                    Err(e) => {
                        println!("home load {} FAILED: {e}", load + 1);
                        break;
                    }
                }
            }
        }
        Err(e) => println!("home FAILED: {e}"),
    }
    match client.search("blender open movie").await {
        Ok(page) => println!("search (signed in): {} videos", page.videos.len()),
        Err(e) => println!("search FAILED: {e}"),
    }
    match client.watch("aqz-KE-bpKQ").await {
        Ok(page) => println!("watch page (signed in): {:?}", page.title),
        Err(e) => println!("watch FAILED: {e}"),
    }
    match client.streams("aqz-KE-bpKQ").await {
        Ok(streams) => println!("streams (signed in): {}", streams.len()),
        Err(e) => println!("streams FAILED: {e}"),
    }
    Ok(())
}

/// Which phase a feed's `more` is in, without its tokens.
fn kind(more: &str) -> &'static str {
    ["Account", "Rows", "Topics"]
        .into_iter()
        .find(|k| more.contains(&format!("({k}(")))
        .unwrap_or("end")
}

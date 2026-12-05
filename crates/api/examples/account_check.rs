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
    match client.subscriptions().await {
        Ok(v) => println!("subscriptions: {} videos; first: {}", v.len(), first(&v)),
        Err(e) => println!("subscriptions FAILED: {e}"),
    }
    match client.history().await {
        Ok(v) => println!("history: {} videos; first: {}", v.len(), first(&v)),
        Err(e) => println!("history FAILED: {e}"),
    }
    match client.home().await {
        Ok(mut page) => {
            for shelf in &page.shelves {
                println!("home shelf {:?}: {} videos", shelf.title, shelf.videos.len());
            }
            // The page goes on as it is scrolled: a few more loads.
            for load in 1..=5 {
                let Some(more) = page.more.take() else {
                    println!("home ends after load {load}");
                    break;
                };
                match client.more_home(&more).await {
                    Ok(next) => {
                        let videos: usize = next.shelves.iter().map(|s| s.videos.len()).sum();
                        println!(
                            "home load {}: {} shelves, {videos} videos, more: {}",
                            load + 1,
                            next.shelves.len(),
                            next.more.is_some()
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

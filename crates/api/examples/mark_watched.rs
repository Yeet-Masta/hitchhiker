//! Adds a video to the signed-in account's watch history and shows the
//! history's first entry before and after:
//! `cargo run -p hh-api --example mark_watched -- <video id>`.

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let id = std::env::args().nth(1).ok_or("usage: mark_watched <video id>")?;
    #[cfg(windows)]
    let base = std::path::PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA")?);
    #[cfg(not(windows))]
    let base = std::path::PathBuf::from(std::env::var_os("HOME").ok_or("HOME")?).join(".config");
    let saved = std::fs::read_to_string(base.join("hitchhiker/account.json"))?;

    let client = hh_api::Client::connect().await?;
    client.restore_sign_in(&saved).await?;
    let first = |v: Vec<hh_api::VideoSummary>| v.first().map(|v| format!("{} ({})", v.title, v.id));
    println!("history before: {:?}", first(client.history().await?.videos));
    client.mark_watched(&id).await?;
    println!("marked {id} watched");
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    println!("history after: {:?}", first(client.history().await?.videos));
    Ok(())
}

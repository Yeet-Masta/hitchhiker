//! Prints a channel's banner, About tab and playlists, and the first
//! playlist's videos: `cargo run -p hh-api --example channel_probe -- <channel id>`.

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let id = std::env::args().nth(1).unwrap_or("UCSMOQeBJ2RAnuFungnQOxLg".into());
    let client = hh_api::Client::connect().await?;
    let page = client.channel_page(&id).await?;
    println!("{} | {} uploads | banner {:?}", page.channel.name, page.uploads.videos.len(), page.banner_url);
    if let Some(token) = &page.about_token {
        println!("{:#?}", client.channel_about(token).await?);
    }
    let playlists = client.channel_playlists(&id).await?;
    println!("{} playlists, more: {}", playlists.playlists.len(), playlists.continuation.is_some());
    for playlist in playlists.playlists.iter().take(3) {
        println!("  {} {} [{:?}] {:?}", playlist.id, playlist.title, playlist.count, playlist.thumbnail_url.as_deref().map(|u| &u[..40]));
    }
    if let Some(token) = &playlists.continuation {
        println!("next page: {} playlists", client.more_channel_playlists(token).await?.playlists.len());
    }
    if let Some(first) = playlists.playlists.first() {
        let list = client.playlist(&first.id).await?;
        println!("{} by {:?}: {:?} videos, {:?}, {:?}; {} here, more: {}", list.title, list.channel, list.count, list.views, list.updated, list.videos.videos.len(), list.videos.continuation.is_some());
        if let Some(token) = &list.videos.continuation {
            println!("next page: {} videos", client.more_playlist(token).await?.videos.len());
        }
    }
    Ok(())
}

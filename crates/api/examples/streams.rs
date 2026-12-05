//! Prints what the API offers for a video: streams, comments, captions and
//! live chat. A quick way to see whether YouTube changed something.
//!
//! `cargo run -p hh-api --example streams -- <video-id> [--urls]`

struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.target().starts_with("hh_api")
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("[{}] {}", record.level(), record.args());
        }
    }
    fn flush(&self) {}
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _ = log::set_logger(&StderrLog);
    log::set_max_level(log::LevelFilter::Debug);

    let mut args = std::env::args().skip(1);
    let id = args.next().unwrap_or_else(|| "aqz-KE-bpKQ".to_owned());
    let urls = args.any(|a| a == "--urls");

    let client = hh_api::Client::connect().await?;
    let page = client.watch(&id).await?;
    println!(
        "{} ({:?}), published {:?}, {:?} likes, more related: {}",
        page.title,
        page.duration,
        page.published,
        page.likes,
        page.related_continuation.is_some()
    );
    match client.channel_page(&page.channel.id).await {
        Ok(channel) => println!(
            "channel: {} ({:?}), {} uploads, more: {}",
            channel.channel.name,
            channel.channel.subscribers,
            channel.uploads.videos.len(),
            channel.uploads.continuation.is_some()
        ),
        Err(e) => println!("channel: {e}"),
    }
    let streams = client.streams(&id).await?;
    for (index, stream) in streams.iter().enumerate() {
        println!("{index}: {:<10} {:?}", stream.label, stream.kind);
        if urls {
            println!("   video: {}", stream.url);
            if let Some(audio) = &stream.audio_url {
                println!("   audio: {audio}");
            }
        }
    }

    match client.comments(&id).await {
        Ok(page) => {
            println!(
                "comments: {:?}, {} on the first page",
                page.total,
                page.comments.len()
            );
            for comment in page.comments.iter().take(2) {
                println!(
                    "   {} ({:?}): {:.70}",
                    comment.author, comment.published, comment.text
                );
            }
        }
        Err(e) => println!("comments: {e}"),
    }
    // Paging and threads: each "more" call should add to what came before.
    if let Ok(page) = client.comments(&id).await {
        if let Some(token) = page.comments.iter().find_map(|c| c.replies.clone()) {
            match client.comment_replies(&token).await {
                Ok(replies) => println!(
                    "replies: {} to the first thread, first by {:?}",
                    replies.len(),
                    replies.first().map(|r| &r.author)
                ),
                Err(e) => println!("replies: {e}"),
            }
        }
    }
    if let Some(token) = &page.related_continuation {
        match client.more_related(token).await {
            Ok(more) => println!("more related: {} videos", more.videos.len()),
            Err(e) => println!("more related: {e}"),
        }
    }
    match client.channel_page(&page.channel.id).await {
        Ok(channel) => {
            if let Some(token) = &channel.uploads.continuation {
                match client.more_channel_videos(&channel.channel, token).await {
                    Ok(more) => println!("more uploads: {} videos", more.videos.len()),
                    Err(e) => println!("more uploads: {e}"),
                }
            }
        }
        Err(e) => println!("channel: {e}"),
    }
    match client.search(&page.title).await {
        Ok(first) => match &first.continuation {
            Some(token) => match client.more_search(&page.title, &Default::default(), token).await {
                Ok(more) => println!(
                    "search: {} results, then {} more",
                    first.videos.len(),
                    more.videos.len()
                ),
                Err(e) => println!("more search: {e}"),
            },
            None => println!("search: {} results, no further page", first.videos.len()),
        },
        Err(e) => println!("search: {e}"),
    }
    match client.caption_tracks(&id).await {
        Ok(tracks) => println!(
            "caption tracks: {:?}",
            tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()
        ),
        Err(e) => println!("caption tracks: {e}"),
    }
    match client.captions(&id, "en").await {
        Ok(captions) => println!(
            "captions: {} lines in {:?}, first: {:?}",
            captions.lines.len(),
            captions.language,
            captions.lines.first().map(|l| &l.text)
        ),
        Err(e) => println!("captions: {e}"),
    }
    match client.live_chat(&id).await {
        Ok(Some(token)) => match client.poll_live_chat(&token).await {
            Ok(batch) => {
                println!(
                    "live chat: {} messages, next poll in {:?}",
                    batch.messages.len(),
                    batch.poll_after
                );
                for message in batch.messages.iter().take(3) {
                    println!("   {}: {:.70}", message.author, message.text);
                }
            }
            Err(e) => println!("live chat: {e}"),
        },
        Ok(None) => println!("live chat: none"),
        Err(e) => println!("live chat: {e}"),
    }
    Ok(())
}

//! Lists the audio tracks YouTube offers for a video, from the HLS master
//! playlist and from the separate audio files:
//! `cargo run -p hh-api --example audio_tracks -- <video id>`.
//! A development aid for choosing the original-language track.

use innertube_rs::models::video::GetVideoInfoOptions;
use innertube_rs::Innertube;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let id = std::env::args().nth(1).ok_or("usage: audio_tracks <video id>")?;
    let yt = Innertube::new().await?;
    for client in ["VISIONOS", "ANDROID_VR"] {
        let options = GetVideoInfoOptions {
            client: Some(client.to_owned()),
            ..GetVideoInfoOptions::default()
        };
        let info = yt.get_basic_info(&id, Some(&options)).await?;
        let Some(data) = info.player_response.streaming_data.as_ref() else {
            println!("{client}: no streaming data");
            continue;
        };
        println!("== {client}");
        for f in data.adaptive_formats.iter().filter(|f| f.mime_type.starts_with("audio/")) {
            println!(
                "  itag {} {} clen={:?} original={} track={:?}",
                f.itag,
                f.mime_type,
                f.content_length,
                f.is_original(),
                f.audio_track.as_ref().map(|t| (&t.display_name, &t.id, t.audio_is_default))
            );
        }
        if let Some(url) = &data.hls_manifest_url {
            let master = yt.session.http_client.get(url).send().await?.text().await?;
            println!("  hls: {} lines", master.lines().count());
            let mut lines = master.lines();
            while let Some(line) = lines.next() {
                if line.starts_with("#EXT-X-MEDIA") && line.contains("TYPE=AUDIO") {
                    let cut = line.find("URI=").unwrap_or(line.len());
                    let rest = line[cut..].find(',').map_or("", |j| &line[cut + j..]);
                    println!("  {}{}", &line[..cut], rest);
                } else if let Some(info) = line.strip_prefix("#EXT-X-STREAM-INF:") {
                    let url = lines.next().unwrap_or_default();
                    // The path segments that name the audio, without signatures.
                    let tags: Vec<&str> = url
                        .split('/')
                        .collect::<Vec<_>>()
                        .windows(2)
                        .filter(|w| ["itag", "xtags", "acont", "lang", "sgoap", "sgovp"].contains(&w[0]))
                        .map(|w| w[1])
                        .collect();
                    println!("  {} -> {:?}", info.split(",URI").next().unwrap_or(info), tags);
                }
            }
        }
    }
    Ok(())
}

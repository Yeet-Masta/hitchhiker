//! Prints the seek-bar storyboard of a video:
//! `cargo run -p hh-api --example storyboard -- <video id>`.

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let id = std::env::args().nth(1).unwrap_or_else(|| "aqz-KE-bpKQ".to_owned());
    let client = hh_api::Client::connect().await?;
    match client.storyboard(&id).await? {
        Some(board) => {
            let (url, x, y) = board.frame(120.0, 634.0);
            println!("{}x{} frames, {} in {}x{} sheets, every {} ms", board.width, board.height, board.count, board.columns, board.rows, board.interval_ms);
            let bytes = client.fetch_image(&url).await?;
            println!("frame at 2:00: sheet {} bytes, at ({x}, {y})", bytes.len());
        }
        None => println!("no storyboard"),
    }
    Ok(())
}

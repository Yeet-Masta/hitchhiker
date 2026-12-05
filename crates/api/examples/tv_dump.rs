//! Writes the TV client's answer for a browse id to a file, signed in from
//! the application's saved credentials. A development aid for the TV page
//! parser in `hh_api::tv`.
//!
//! `cargo run -p hh-api --example tv_dump -- FEsubscriptions out.json`

use innertube_rs::Innertube;
use serde_json::{json, Value};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let browse_id = args.next().unwrap_or_else(|| "FEsubscriptions".to_owned());
    let out = args.next().unwrap_or_else(|| "tv.json".to_owned());

    #[cfg(windows)]
    let base = std::path::PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA")?);
    #[cfg(not(windows))]
    let base = std::path::PathBuf::from(std::env::var_os("HOME").ok_or("HOME")?).join(".config");
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(base.join("hitchhiker/account.json"))?)?;

    let yt = Innertube::new().await?;
    *yt.session.oauth_client.write().unwrap() = Some(serde_json::from_value(saved["client"].clone())?);
    yt.session
        .sign_in_with_tokens(serde_json::from_value(saved["tokens"].clone())?)
        .await?;
    let response = yt
        .session
        .post_innertube_client("TV", "/browse", json!({ "browseId": browse_id }))
        .await?;
    let body: Value = response.json().await?;
    std::fs::write(&out, serde_json::to_string_pretty(&body)?)?;
    println!("wrote {out}");
    Ok(())
}

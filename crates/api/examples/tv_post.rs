//! Posts one request to an InnerTube endpoint as the TV client, signed in
//! from the application's saved credentials, and writes the answer to a
//! file. A development aid for the account code in `hh_api`.
//!
//! `cargo run -p hh-api --example tv_post -- /next '{"videoId":"…"}' out.json`
//!
//! `HH_CLIENT=TV_SIMPLY` posts as another client. A `/player` request gets
//! the player script's signature timestamp added (`HH_STS` overrides it).

use innertube_rs::Innertube;
use serde_json::Value;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let endpoint = args.next().unwrap_or_else(|| "/account/accounts_list".to_owned());
    let mut payload: Value = serde_json::from_str(&args.next().unwrap_or_else(|| "{}".to_owned()))?;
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
    if endpoint == "/player" {
        let sts = std::env::var("HH_STS").ok().and_then(|v| v.parse::<u32>().ok());
        println!("web player signature timestamp: {}", yt.player.decipherer.signature_timestamp);
        payload["playbackContext"]["contentPlaybackContext"]["signatureTimestamp"] =
            sts.unwrap_or(yt.player.decipherer.signature_timestamp).into();
    }
    let client = std::env::var("HH_CLIENT").unwrap_or_else(|_| "TV".to_owned());
    let response = yt.session.post_innertube_client(&client, &endpoint, payload).await?;
    let status = response.status();
    let body: Value = response.json().await?;
    std::fs::write(&out, serde_json::to_string_pretty(&body)?)?;
    println!("{status}: wrote {out}");
    Ok(())
}

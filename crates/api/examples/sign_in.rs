//! Runs the sign-in flow without the interface:
//! `cargo run -p hh-api --example sign_in`.
//!
//! Prints the code to enter at the address shown, waits for approval, then
//! reads the Subscriptions feed with the new session and signs in a second
//! time from the saved credentials, as the application does on its next
//! start. Credentials are not printed and not written anywhere.

use std::time::Instant;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let client = hh_api::Client::connect().await?;
    let code = client.begin_sign_in().await?;
    println!(
        "Enter {} at {} (valid {:?}); code after {:.1?}",
        code.code,
        code.url,
        code.expires_in,
        started.elapsed()
    );

    let credentials = client.finish_sign_in(&code).await?;
    println!("approved; signed_in = {}", client.signed_in());
    report("subscriptions", client.subscriptions().await.map(|v| v.videos.len()));
    report("history", client.history().await.map(|v| v.videos.len()));
    report("home", client.home().await.map(|page| page.shelves.len()));

    let fresh = hh_api::Client::connect().await?;
    match fresh.restore_sign_in(&credentials).await {
        Ok(_) => {
            println!("restored from saved credentials");
            report("subscriptions (restored)", fresh.subscriptions().await.map(|v| v.videos.len()));
        }
        Err(e) => println!("restoring failed: {e}"),
    }
    Ok(())
}

fn report(what: &str, result: Result<usize, hh_api::ApiError>) {
    match result {
        Ok(n) => println!("{what}: {n} items"),
        Err(e) => println!("{what}: FAILED: {e}"),
    }
}

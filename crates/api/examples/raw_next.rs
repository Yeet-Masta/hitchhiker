//! Dumps where continuation tokens sit in YouTube's raw watch page data.
//! A development aid for `hh_api::extras`, which reads that data directly.
//!
//! `cargo run -p hh-api --example raw_next -- <video id>`

use serde_json::Value;

/// Prints the path of every continuation token under `value`.
fn walk(value: &Value, path: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let here = format!("{path}/{key}");
                if key == "token" || key == "continuation" {
                    if let Some(token) = child.as_str() {
                        out.push(format!("{here} ({} chars)", token.len()));
                    }
                }
                walk(child, &here, out);
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                walk(child, &format!("{path}/{index}"), out);
            }
        }
        _ => {}
    }
}

fn first_token(value: &Value, under: &str) -> Option<String> {
    let mut found = None;
    fn find(value: &Value, in_scope: bool, under: &str, found: &mut Option<String>) {
        if found.is_some() {
            return;
        }
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    let scope = in_scope || key == under;
                    if scope && key == "token" {
                        if let Some(token) = child.as_str() {
                            *found = Some(token.to_owned());
                            return;
                        }
                    }
                    find(child, scope, under, found);
                }
            }
            Value::Array(items) => items.iter().for_each(|c| find(c, in_scope, under, found)),
            _ => {}
        }
    }
    find(value, false, under, &mut found);
    found
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let id = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "dQw4w9WgXcQ".to_owned());
    let yt = innertube_rs::Innertube::new().await?;
    let post = |payload: Value| async {
        let response = yt.session.post_innertube("/next", payload).await?;
        Ok::<Value, Box<dyn std::error::Error>>(response.json().await?)
    };

    let page = post(serde_json::json!({ "videoId": id })).await?;
    let mut paths = Vec::new();
    walk(&page, "", &mut paths);
    println!("== watch page: {} tokens", paths.len());
    for path in paths.iter().filter(|p| {
        !p.contains("/secondaryResults/secondaryResults/results/")
            || p.contains("continuationItemRenderer")
    }) {
        println!("{path}");
    }

    // The comments section's own continuation, then one page of comments.
    if let Some(token) = first_token(&page, "itemSectionRenderer") {
        let comments = post(serde_json::json!({ "continuation": token })).await?;
        let mut paths = Vec::new();
        walk(&comments, "", &mut paths);
        println!("== comments page: {} tokens; first thread's:", paths.len());
        for path in paths
            .iter()
            .filter(|p| p.contains("/continuationItems/0/") || p.contains("/continuationItems/1/"))
            .take(12)
        {
            println!("{path}");
        }
    }

    // What the two continuations hh-api parses by hand come back as.
    let shape = |value: &Value| -> String {
        fn keys(value: &Value, depth: usize, out: &mut String) {
            if depth == 0 {
                return;
            }
            match value {
                Value::Object(map) => {
                    out.push('{');
                    for (key, child) in map.iter().take(14) {
                        out.push_str(key);
                        keys(child, depth - 1, out);
                        out.push(' ');
                    }
                    out.push('}');
                }
                Value::Array(items) => {
                    out.push_str(&format!("[{}", items.len()));
                    if let Some(first) = items.first() {
                        keys(first, depth, out);
                    }
                    out.push(']');
                }
                _ => {}
            }
        }
        let mut out = String::new();
        keys(value, 7, &mut out);
        out
    };
    if let Some(token) = first_token(&page, "secondaryResults") {
        let related = post(serde_json::json!({ "continuation": token })).await?;
        println!(
            "== more related:\n{}",
            shape(&related["onResponseReceivedEndpoints"])
        );
    }
    if let Some(token) = first_token(&page, "itemSectionRenderer") {
        let comments = post(serde_json::json!({ "continuation": token })).await?;
        if let Some(token) = first_token(&comments, "replies") {
            let replies = post(serde_json::json!({ "continuation": token })).await?;
            println!(
                "== replies:\n{}",
                shape(&replies["onResponseReceivedEndpoints"])
            );
            println!(
                "== replies mutations:\n{}",
                shape(&replies["frameworkUpdates"])
            );
        }
    }
    Ok(())
}

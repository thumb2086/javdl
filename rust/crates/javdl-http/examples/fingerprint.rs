//! 診斷用：以可選的額外 header 抓一個網址，印出結果。
//!
//! 執行：
//! - `cargo run -p javdl-http --example fingerprint`
//! - `cargo run -p javdl-http --example fingerprint -- https://httpbin.org/headers chrome147`
//! - `$env:JAVDL_TEST_HEADERS="Accept-Encoding: gzip, deflate, br, zstd"; cargo run ...`

use javdl_http::{ClientOptions, HttpClient, profile_from_name};
use url::Url;

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    let (url, profile_name) = match first {
        Some(value) if value.contains("://") => (Some(value), args.next()),
        other => (None, other),
    };
    let profile = profile_name
        .and_then(|name| profile_from_name(&name))
        .unwrap_or_default();
    let client = HttpClient::new(ClientOptions {
        profile,
        ..ClientOptions::default()
    })
    .unwrap();
    let headers: Vec<(String, String)> = std::env::var("JAVDL_TEST_HEADERS")
        .unwrap_or_default()
        .split(';')
        .filter_map(|pair| pair.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    let url = Url::parse(
        url.as_deref()
            .unwrap_or("https://tls.browserleaks.com/json"),
    )
    .unwrap();
    match client.get_bytes_with_headers(&url, None, &headers).await {
        Ok(downloaded) => {
            println!(
                "OK {} bytes final={}",
                downloaded.bytes.len(),
                downloaded.final_url
            );
            print!("{}", String::from_utf8_lossy(&downloaded.bytes));
        }
        Err(error) => println!("ERR {error}"),
    }
}

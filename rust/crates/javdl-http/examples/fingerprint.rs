//! 印出本 client 的 TLS／HTTP2 指紋（診斷 Cloudflare 差異用）。
//!
//! 執行：`cargo run -p javdl-http --example fingerprint -- [profile]`

use javdl_http::{ClientOptions, HttpClient, profile_from_name};

#[tokio::main]
async fn main() {
    let profile = std::env::args()
        .nth(1)
        .and_then(|name| profile_from_name(&name))
        .unwrap_or_default();
    let client = HttpClient::new(ClientOptions {
        profile,
        ..ClientOptions::default()
    })
    .unwrap();
    let url = url::Url::parse("https://tls.browserleaks.com/json").unwrap();
    match client.get_bytes(&url, None).await {
        Ok(downloaded) => {
            print!("{}", String::from_utf8_lossy(&downloaded.bytes));
        }
        Err(error) => eprintln!("失敗: {error}"),
    }
}

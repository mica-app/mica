//! `cargo run -p mica-yt --example findja -- <query>`: ids of search results (to look for videos with captions).
use mica_yt::Extractor;
#[tokio::main]
async fn main() {
    let ex = Extractor::new().expect("client");
    let q = std::env::args().nth(1).unwrap_or_default();
    for it in ex.search(&q).await.unwrap_or_default() {
        println!(
            "{}",
            format!("{it:?}").chars().take(160).collect::<String>()
        );
    }
}

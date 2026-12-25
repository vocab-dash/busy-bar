//! `cargo run --release --example atlas`: draws the on-device app's letters and banners again.
//! `... --example atlas -- <out.json> <word>...`: the frames the companion shows, to compare with.

use std::path::Path;

use vocab_dash_busybar::model::Language;
use vocab_dash_busybar::render::{FrontView, LedRenderer};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let app = Path::new(env!("CARGO_MANIFEST_DIR")).join("app");
    let Some((out, words)) = args.split_first() else {
        let kanji = std::fs::read_to_string(app.join("scripts/kanji.txt"))?;
        return vocab_dash_busybar::atlas::write(&app, &kanji);
    };
    let mut r = LedRenderer::new();
    let mut frames = serde_json::Map::new();
    for w in words {
        for (key, view) in [
            ("word", FrontView::Word),
            ("reading", FrontView::Reading),
            ("meaning", FrontView::Meaning),
        ] {
            let png = r.render_front_png(Language::Japanese, w, w, w, view, None)?;
            let mut reader = png::Decoder::new(std::io::Cursor::new(&png)).read_info()?;
            let mut rgb = vec![0u8; 72 * 16 * 3];
            reader.next_frame(&mut rgb)?;
            frames.insert(format!("{key}:{w}"), rgb.into());
        }
    }
    std::fs::write(out, serde_json::Value::Object(frames).to_string())?;
    Ok(())
}

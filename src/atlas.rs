//! Draws the on-device app's letters and banners (`app/`) with this crate's own renderer, so both
//! look alike. The bar has no such fonts, but it plays `.anim` files a section at a time: here a
//! file is a set of still pictures, one section each.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::Result;
use cosmic_text::{Attrs, Buffer, Color, Family, Metrics, Shaping, Weight, Wrap};

use crate::render::{
    FRONT_H, FRONT_W, GlyphBox, LedRenderer, ScriptProfile, decompose_kana_char,
    enhance_local_contrast_params, stamp_kana_marks,
};

/// Pictures in one file. The bar keeps a file's whole section table in memory.
const PER_FILE: usize = 128;
/// Largest session with its own banners.
const MAX_TARGET: u32 = 30;
/// Bytes in a file before its section table.
const HEADER: usize = 34;
const QUARTERS: [f32; 4] = [0.0, 0.25, 0.5, 0.75];

/// `(size, x fraction)` of a square letter. The sidecar centers a word, so an odd width starts on
/// half a pixel; which sizes do follows from the lengths each is used for. Smaller ones blur, so the
/// app shows words over five letters in the bar's own pixel font.
const CELLS: [(f32, f32); 4] = [(15.0, 0.0), (15.0, 0.5), (14.0, 0.0), (13.0, 0.5)];
const LATIN_SIZES: [f32; 5] = [13.0, 12.0, 11.0, 10.0, 9.0];

struct Picture {
    name: String,
    /// `depth` bytes a pixel: blue, green, red and, with four, how opaque it is.
    pixels: Vec<u8>,
}

/// The firmware's run-length encoding (`lib/toolbox/rle_encode`), in units of one pixel: a count
/// and the pixel it repeats, or a count with the top bit set and that many pixels as they are.
fn run_lengths(pixels: &[u8], depth: usize) -> Vec<u8> {
    let px: Vec<&[u8]> = pixels.chunks(depth).collect();
    let run = |at: usize| {
        px[at..]
            .iter()
            .take(127)
            .take_while(|p| **p == px[at])
            .count()
    };
    let mut out = Vec::new();
    let mut at = 0;
    while at < px.len() {
        let same = run(at);
        if same >= 3 {
            out.push(same as u8);
            out.extend(px[at]);
            at += same;
            continue;
        }
        let from = at;
        while at < px.len() && at - from < 127 && run(at) < 3 {
            at += 1;
        }
        out.push(0x80 | (at - from) as u8);
        px[from..at].iter().for_each(|p| out.extend(*p));
    }
    out
}

/// The firmware's `lib/anim_file/anim_file_format.h`, one frame a section.
fn write_anim(path: &Path, width: usize, depth: usize, pictures: &[Picture]) -> Result<()> {
    let mut names: Vec<(&str, usize, usize)> = vec![("default", 0, pictures.len() - 1)];
    names.extend(
        pictures
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.as_str(), i, i)),
    );
    let table: usize = names.iter().map(|(n, ..)| 13 + n.len()).sum();
    let mut frames = Vec::new();
    let mut offsets = Vec::new();
    let mut longest = 0;
    for p in pictures {
        offsets.push((HEADER + table + frames.len()) as u32);
        let runs = run_lengths(&p.pixels, depth);
        let (encoding, data) = if runs.len() < p.pixels.len() {
            (1, &runs)
        } else {
            (0, &p.pixels)
        };
        longest = longest.max(data.len());
        // Every pixel present.
        frames.push(1 << 4 | encoding);
        frames.extend(0u16.to_le_bytes());
        frames.extend((data.len() as u16).to_le_bytes());
        frames.extend(data);
    }
    let mut out = b"bicycle1".to_vec();
    out.extend([
        0,
        width as u8,
        FRONT_H as u8,
        if depth == 3 { 0 } else { 2 },
    ]);
    out.extend(0u16.to_le_bytes());
    out.extend((longest as u16).to_le_bytes());
    // Frames a second: only how soon a picture is first drawn, as the app plays each once.
    out.extend([30, 0]);
    for v in [table, frames.len(), names.len(), pictures.len()] {
        out.extend((v as u32).to_le_bytes());
    }
    for (name, start, end) in names {
        for v in [start as u32, end as u32, offsets[start]] {
            out.extend(v.to_le_bytes());
        }
        out.extend(name.as_bytes());
        out.push(0);
    }
    out.extend(frames);
    fs::write(path, out)?;
    Ok(())
}

struct Cell {
    /// Coverage of the whole 72×16 screen, the letter starting at x = 8.
    alpha: Vec<f32>,
    advance: f32,
    top: usize,
    bottom: usize,
}

const AT: usize = 8;

fn draw(
    r: &mut LedRenderer,
    ch: char,
    family: Family,
    weight: Weight,
    size: f32,
    dx: f32,
) -> Option<Cell> {
    let mut buf = Buffer::new(&mut r.font_system, Metrics::new(size, 16.0));
    buf.set_wrap(Wrap::None);
    buf.set_size(None, Some(16.0));
    let attrs = Attrs::new().family(family).weight(weight);
    buf.set_text(&ch.to_string(), &attrs, Shaping::Advanced, None);
    buf.shape_until_scroll(&mut r.font_system, false);
    let mut alpha = vec![0.0_f32; FRONT_W * FRONT_H];
    let (mut top, mut bottom) = (FRONT_H, 0);
    let mut advance = 0.0;
    for run in buf.layout_runs() {
        for glyph in run.glyphs {
            if glyph.glyph_id == 0 {
                return None;
            }
            advance += glyph.w;
            let at = glyph.physical((AT as f32 + dx, run.line_y), 1.0);
            r.swash_cache.with_pixels(
                &mut r.font_system,
                at.cache_key,
                Color::rgb(255, 255, 255),
                |x, y, color| {
                    let (x, y) = (at.x + x, at.y + y);
                    let a = f32::from(color.a()) / 255.0;
                    if a > 0.0 && (0..FRONT_W as i32).contains(&x) && (0..16).contains(&y) {
                        let slot = &mut alpha[y as usize * FRONT_W + x as usize];
                        *slot = (*slot + a * (1.0 - *slot)).min(1.0);
                        if a > 0.15 {
                            top = top.min(y as usize);
                            bottom = bottom.max(y as usize);
                        }
                    }
                },
            );
        }
    }
    Some(Cell {
        alpha,
        advance,
        top,
        bottom,
    })
}

/// Black with the letter cut out of it: the app puts the color behind.
/// A letter in the white of words, which is all kanji are shown in: smaller than a stencil.
fn white(name: String, alpha: &[f32], width: usize) -> Picture {
    let mut pixels = Vec::with_capacity(width * FRONT_H * 3);
    for y in 0..FRONT_H {
        for x in 0..width {
            let cover = alpha[y * FRONT_W + AT + x];
            pixels.extend([237.0, 247.0, 255.0].map(|c: f32| (c * cover).round() as u8));
        }
    }
    Picture { name, pixels }
}

fn stencil(name: String, alpha: &[f32], width: usize) -> Picture {
    let mut pixels = Vec::with_capacity(width * FRONT_H * 4);
    for y in 0..FRONT_H {
        for x in 0..width {
            let cover = alpha[y * FRONT_W + AT + x];
            pixels.extend([0, 0, 0, 255 - (cover * 255.0).round() as u8]);
        }
    }
    Picture { name, pixels }
}

/// How a letter is drawn depends on the word it is in: `k` with kanji, `m` kana alone,
/// `v` kana alone with a voiced one among them.
fn square_letters(
    r: &mut LedRenderer,
    dir: &Path,
    style: char,
    chars: &[char],
) -> Result<Vec<String>> {
    let (weight, contrast) = match style {
        'k' => (
            ScriptProfile::Kanji.weight(),
            ScriptProfile::Kanji.contrast(),
        ),
        'm' => (ScriptProfile::Kana.weight(), ScriptProfile::Kana.contrast()),
        _ => (Weight::NORMAL, (0.70, 0.16, 0.88)),
    };
    let mut inks = Vec::new();
    for (index, &(size, dx)) in CELLS.iter().enumerate() {
        let mut ink = String::new();
        for (block, set) in chars.chunks(PER_FILE).enumerate() {
            let mut pictures = Vec::new();
            for (i, &ch) in set.iter().enumerate() {
                let base = decompose_kana_char(ch).map_or(ch, |(base, _)| base);
                let cell = draw(r, base, Family::Name("Noto Sans CJK JP"), weight, size, dx)
                    .ok_or_else(|| anyhow::anyhow!("no glyph for {ch}"))?;
                let sharp = enhance_local_contrast_params(&cell.alpha, contrast);
                if style == 'k' {
                    // One character for both, as there are thousands: a kanji spans rows 7 to 8.
                    ink.push((48 + cell.top.min(7) * 8 + cell.bottom.max(8) - 8) as u8 as char);
                } else {
                    ink.push(char::from_digit(cell.top.min(15) as u32, 16).unwrap());
                    ink.push(char::from_digit(cell.bottom as u32, 16).unwrap());
                }
                let width = (size + dx).ceil() as usize;
                pictures.push(if style == 'k' {
                    white(i.to_string(), &sharp, width)
                } else {
                    stencil(i.to_string(), &sharp, width)
                });
            }
            write_anim(
                &dir.join(format!("{style}{index}_{block}.anim")),
                (size + dx).ceil() as usize,
                if style == 'k' { 3 } else { 4 },
                &pictures,
            )?;
        }
        inks.push(ink);
    }
    Ok(inks)
}

/// The dots and rings of voiced kana. They keep their rows wherever the letters are moved to, and
/// dim what is around them, so they are pictures of their own.
fn marks(dir: &Path) -> Result<()> {
    let mut set = Vec::new();
    for (view, [r, g, b]) in [("word", [255, 247, 237]), ("reading", [103, 232, 249])] {
        for (kind, mark) in [("dots", 'が'), ("ring", 'ぱ')] {
            let mark = decompose_kana_char(mark);
            // On a half-lit screen: lit, cleared, dimmed and untouched pixels all differ.
            let mut alpha = vec![0.5_f32; FRONT_W * FRONT_H];
            stamp_kana_marks(
                &mut alpha,
                &[
                    GlyphBox {
                        left: 8,
                        right: 24,
                        mark,
                    },
                    GlyphBox {
                        left: 24,
                        right: 40,
                        mark: None,
                    },
                ],
                14.0,
            );
            let mut pixels = Vec::new();
            for y in 0..FRONT_H {
                for x in 16..24 {
                    pixels.extend(match alpha[y * FRONT_W + x] {
                        1.0 => [b, g, r, 255],
                        a => [0, 0, 0, 255 - (a * 2.0 * 255.0).round() as u8],
                    });
                }
            }
            set.push(Picture {
                name: format!("{view}_{kind}"),
                pixels,
            });
        }
    }
    write_anim(&dir.join("marks.anim"), 8, 4, &set)
}

fn latin_letters(
    r: &mut LedRenderer,
    dir: &Path,
    chars: &[char],
) -> Result<BTreeMap<String, String>> {
    let mut data = BTreeMap::new();
    for size in LATIN_SIZES {
        let (mut widths, mut ink) = (Vec::new(), String::new());
        for (q, dx) in QUARTERS.iter().enumerate() {
            let mut pictures = Vec::new();
            for (i, &ch) in chars.iter().enumerate() {
                let cell = draw(
                    r,
                    ch,
                    Family::SansSerif,
                    ScriptProfile::Latin.weight(),
                    size,
                    *dx,
                )
                .ok_or_else(|| anyhow::anyhow!("no glyph for {ch}"))?;
                if q == 0 {
                    widths.push(format!("{:.3}", cell.advance));
                    ink.push(char::from_digit(cell.top.min(15) as u32, 16).unwrap());
                    ink.push(char::from_digit(cell.bottom as u32, 16).unwrap());
                }
                let sharp =
                    enhance_local_contrast_params(&cell.alpha, ScriptProfile::Latin.contrast());
                // Clear past the letter's own width, so it doesn't cover its neighbor.
                let mut picture = stencil(i.to_string(), &sharp, 16);
                let end = (dx + cell.advance).round() as usize;
                for (p, px) in picture.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    if p % 16 >= end {
                        px[3] = 0;
                    }
                }
                pictures.push(picture);
            }
            write_anim(&dir.join(format!("l{size}_{q}.anim")), 16, 4, &pictures)?;
        }
        data.insert(
            format!("{size}"),
            format!("{{\"w\":[{}],\"ink\":\"{ink}\"}}", widths.join(",")),
        );
    }
    Ok(data)
}

fn banner(name: String, rgb: &[u8]) -> Picture {
    let pixels = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [b, g, r])
        .collect();
    Picture { name, pixels }
}

fn banners(r: &mut LedRenderer, dir: &Path) -> Result<()> {
    const BLACK: [u8; 3] = [0, 0, 0];
    const AMBER: [u8; 3] = [245, 158, 11];
    const GOLD: [u8; 3] = [252, 211, 77];
    const RED: [u8; 3] = [255, 24, 0];
    const WHITE: [u8; 3] = [255, 247, 237];
    const EMERALD: [u8; 3] = [16, 185, 129];
    // With a bar under them the letters are smaller. The app draws the bar over these three rows.
    let bar = Some((BLACK, BLACK, 0));
    for n in 1..=MAX_TARGET {
        let review = format!("REVIEW 0/{n}");
        let mut set = vec![
            banner(
                "review1".into(),
                &r.render_banner(AMBER, BLACK, &review, None),
            ),
            banner(
                "review0".into(),
                &r.render_banner(BLACK, GOLD, &review, None),
            ),
            banner(
                "done".into(),
                &r.render_banner(EMERALD, BLACK, &format!("DONE {n}/{n}"), None),
            ),
        ];
        for x in 1..=n {
            let finish = format!("FINISH {x}/{n}");
            set.push(banner(
                format!("finish{x}_1"),
                &r.render_banner(RED, BLACK, &finish, bar),
            ));
            set.push(banner(
                format!("finish{x}_0"),
                &r.render_banner(BLACK, RED, &finish, bar),
            ));
            set.push(banner(
                format!("at{x}"),
                &r.render_banner(BLACK, WHITE, &format!("{x}/{n}"), bar),
            ));
        }
        write_anim(&dir.join(format!("b{n}.anim")), FRONT_W, 3, &set)?;
    }
    let notices: Vec<Picture> = ["SNOOZE 1/3", "SNOOZE 2/3", "SNOOZE 3/3", "NO SNOOZE"]
        .iter()
        .enumerate()
        .map(|(i, label)| banner(i.to_string(), &r.render_banner(BLACK, GOLD, label, None)))
        .collect();
    write_anim(&dir.join("notice.anim"), FRONT_W, 3, &notices)?;
    Ok(())
}

/// Writes the pictures to `app/src/animations` and what the app needs to place them to
/// `app/src/letters.json`. `kanji` is the kanji to draw.
pub fn write(app: &Path, kanji: &str) -> Result<()> {
    let dir = app.join("src/animations");
    fs::create_dir_all(&dir)?;
    let mut r = LedRenderer::new();
    let kana: Vec<char> = ('ぁ'..='ゔ')
        .chain('ァ'..='ヴ')
        .chain(['ー', '々', '・', '〜'])
        .collect();
    let mut words = kana.clone();
    words.extend(
        kanji
            .chars()
            .filter(|c| !c.is_whitespace() && !kana.contains(c)),
    );
    let latin: Vec<char> = (' '..='~')
        .chain('¡'..='ÿ')
        .filter(|&c| c != '\u{ad}')
        .collect();
    let k = square_letters(&mut r, &dir, 'k', &words)?;
    let m = square_letters(&mut r, &dir, 'm', &kana)?;
    let v = square_letters(&mut r, &dir, 'v', &kana)?;
    let l = latin_letters(&mut r, &dir, &latin)?;
    marks(&dir)?;
    banners(&mut r, &dir)?;
    let sizes: Vec<String> = l.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect();
    let json = serde_json::json!({
        "words": words.iter().collect::<String>(), "latin": latin.iter().collect::<String>(),
        "ink": { "k": k, "m": m, "v": v },
    });
    let text = json.to_string();
    fs::write(
        app.join("src/letters.json"),
        format!(
            "{},\"sizes\":{{{}}}}}\n",
            &text[..text.len() - 1],
            sizes.join(",")
        ),
    )?;
    Ok(())
}

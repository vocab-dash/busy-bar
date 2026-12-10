//! Pure-Rust 72×16 RGB PNG renderer for the Flipper BUSY Bar front LED matrix using `cosmic-text`
//! (system Noto Sans / Noto Sans CJK fonts, HarfBuzz shaping, script-tuned local-contrast
//! sharpening, and accent-colored definitions).

use anyhow::Result;
use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};

use crate::model::Language;

pub const FRONT_W: usize = 72;
pub const FRONT_H: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrontView {
    #[default]
    Word,
    Reading,
    Meaning,
}

impl FrontView {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Word => "word",
            Self::Reading => "reading",
            Self::Meaning => "meaning",
        }
    }

    pub fn color_rgb(self, language: Language) -> [u8; 3] {
        match self {
            Self::Word => [255, 247, 237],
            Self::Reading => [103, 232, 249],
            Self::Meaning => language.accent_rgb(),
        }
    }
}

#[derive(Clone, Copy)]
enum ScriptProfile {
    Kanji,
    Kana,
    Latin,
}

impl ScriptProfile {
    fn detect(text: &str) -> Self {
        if text
            .chars()
            .any(|c| matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF))
        {
            Self::Kanji
        } else if text
            .chars()
            .any(|c| matches!(c as u32, 0x3000..=0x30FF | 0xAC00..=0xD7AF | 0xFF00..=0xFFEF))
        {
            Self::Kana
        } else {
            Self::Latin
        }
    }

    fn weight(self) -> Weight {
        match self {
            Self::Kanji => Weight::NORMAL,
            Self::Kana | Self::Latin => Weight::MEDIUM,
        }
    }

    /// `(unsharp_amount, noise_floor, stroke_gamma)` tuned for 16 px LED legibility.
    fn contrast(self) -> (f32, f32, f32) {
        match self {
            Self::Kanji => (1.15, 0.18, 0.85),
            Self::Kana => (0.45, 0.14, 0.90),
            Self::Latin => (0.35, 0.12, 0.92),
        }
    }
}

pub struct LedRenderer {
    font_system: FontSystem,
    swash_cache: SwashCache,
}

impl Default for LedRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl LedRenderer {
    pub fn new() -> Self {
        Self {
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
        }
    }

    pub fn render_front_png(
        &mut self,
        language: Language,
        spelling: &str,
        reading: &str,
        meaning: &str,
        view: FrontView,
    ) -> Result<Vec<u8>> {
        let text = match view {
            FrontView::Word => spelling,
            FrontView::Reading if !reading.is_empty() => reading,
            FrontView::Meaning if !meaning.is_empty() => meaning,
            _ => spelling,
        }
        .trim();

        let profile = ScriptProfile::detect(text);
        let family = match (view, language) {
            (FrontView::Meaning, _) => Family::SansSerif,
            (_, Language::Japanese) => Family::Name("Noto Sans CJK JP"),
            (_, Language::Chinese) => Family::Name("Noto Sans CJK SC"),
            (_, Language::Korean) => Family::Name("Noto Sans CJK KR"),
            _ => Family::SansSerif,
        };
        let attrs = Attrs::new().family(family).weight(profile.weight());

        // Fit the largest crisp pixel size that stays inside the usable 68 px width (x = 2..70).
        let candidates: &[f32] = match profile {
            ScriptProfile::Kanji | ScriptProfile::Kana => &[15.0, 13.0, 12.0, 11.0, 10.0],
            ScriptProfile::Latin => &[13.0, 12.0, 11.0, 10.0, 9.0],
        };
        let mut chosen = *candidates.last().unwrap();
        let mut buf = Buffer::new(&mut self.font_system, Metrics::new(chosen, 16.0));
        for &size in candidates {
            let mut trial = Buffer::new(&mut self.font_system, Metrics::new(size, 16.0));
            trial.set_wrap(Wrap::None);
            trial.set_size(Some(68.0), Some(16.0));
            trial.set_text(text, &attrs, Shaping::Advanced, Some(Align::Center));
            trial.shape_until_scroll(&mut self.font_system, false);
            let line_w = trial
                .layout_runs()
                .map(|r| r.line_w)
                .fold(0.0_f32, f32::max);
            chosen = size;
            buf = trial;
            if line_w <= 67.0 {
                break;
            }
        }
        let _ = chosen;

        // Rasterize into a temporary alpha canvas so we can vertically center by true inked bounds.
        let mut raw = vec![0.0_f32; FRONT_W * FRONT_H];
        let mut min_y = FRONT_H;
        let mut max_y = 0usize;
        buf.draw(
            &mut self.font_system,
            &mut self.swash_cache,
            Color::rgb(255, 255, 255),
            |x, y, w, h, color| {
                let a = f32::from(color.a()) / 255.0;
                if a <= 0.0 {
                    return;
                }
                for dy in 0..h as i32 {
                    let py = y + dy;
                    if !(0..FRONT_H as i32).contains(&py) {
                        continue;
                    }
                    for dx in 0..w as i32 {
                        let px = x + dx + 2; // shift past 1 px left accent stripe
                        if !(2..FRONT_W as i32).contains(&px) {
                            continue;
                        }
                        let (ux, uy) = (px as usize, py as usize);
                        let slot = &mut raw[uy * FRONT_W + ux];
                        *slot = (*slot + a * (1.0 - *slot)).min(1.0);
                        if a > 0.15 {
                            min_y = min_y.min(uy);
                            max_y = max_y.max(uy);
                        }
                    }
                }
            },
        );

        let alpha = if min_y <= max_y {
            let target_top = (FRONT_H.saturating_sub(max_y - min_y + 1)) / 2;
            let shift = target_top as isize - min_y as isize;
            if shift == 0 {
                raw
            } else {
                let mut centered = vec![0.0_f32; FRONT_W * FRONT_H];
                for y in 0..FRONT_H {
                    let ny = y as isize + shift;
                    if (0..FRONT_H as isize).contains(&ny) {
                        let dst = (ny as usize) * FRONT_W;
                        let src = y * FRONT_W;
                        centered[dst..dst + FRONT_W].copy_from_slice(&raw[src..src + FRONT_W]);
                    }
                }
                centered
            }
        } else {
            raw
        };

        let sharp = enhance_local_contrast(&alpha, profile);
        let color = view.color_rgb(language);
        let accent = language.accent_rgb();
        let mut rgb = vec![0u8; FRONT_W * FRONT_H * 3];

        for (i, &cov) in sharp.iter().enumerate() {
            if cov > 0.0 {
                let off = i * 3;
                rgb[off] = (f32::from(color[0]) * cov).round() as u8;
                rgb[off + 1] = (f32::from(color[1]) * cov).round() as u8;
                rgb[off + 2] = (f32::from(color[2]) * cov).round() as u8;
            }
        }
        // 1 px left language accent stripe with softly tapered top/bottom endpoints.
        for y in 0..FRONT_H {
            let factor = if y == 0 || y + 1 == FRONT_H {
                0.55
            } else {
                1.0
            };
            let off = y * FRONT_W * 3;
            rgb[off] = (f32::from(accent[0]) * factor).round() as u8;
            rgb[off + 1] = (f32::from(accent[1]) * factor).round() as u8;
            rgb[off + 2] = (f32::from(accent[2]) * factor).round() as u8;
        }

        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, FRONT_W as u32, FRONT_H as u32);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&rgb)?;
        }
        Ok(out)
    }
}

fn enhance_local_contrast(alpha: &[f32], profile: ScriptProfile) -> Vec<f32> {
    let (amount, floor, gamma) = profile.contrast();
    let at = |x: isize, y: isize| -> f32 {
        if (0..FRONT_W as isize).contains(&x) && (0..FRONT_H as isize).contains(&y) {
            alpha[(y as usize) * FRONT_W + (x as usize)]
        } else {
            0.0
        }
    };

    let mut out = vec![0.0_f32; FRONT_W * FRONT_H];
    let mut nonzero = Vec::new();
    for y in 0..FRONT_H {
        let yi = y as isize;
        for x in 0..FRONT_W {
            let xi = x as isize;
            let c = at(xi, yi);
            let blur = (at(xi - 1, yi - 1)
                + 2.0 * at(xi, yi - 1)
                + at(xi + 1, yi - 1)
                + 2.0 * at(xi - 1, yi)
                + 4.0 * c
                + 2.0 * at(xi + 1, yi)
                + at(xi - 1, yi + 1)
                + 2.0 * at(xi, yi + 1)
                + at(xi + 1, yi + 1))
                / 16.0;
            let v = (c + amount * (c - blur)).clamp(0.0, 1.0);
            out[y * FRONT_W + x] = v;
            if v > 0.05 {
                nonzero.push(v);
            }
        }
    }

    let scale = if !nonzero.is_empty() {
        nonzero.sort_by(f32::total_cmp);
        let peak = nonzero[((nonzero.len() - 1) as f32 * 0.98) as usize];
        if peak > 0.10 { 1.0 / peak } else { 1.0 }
    } else {
        1.0
    };

    for v in &mut out {
        let norm = (*v * scale).clamp(0.0, 1.0);
        *v = if norm < floor {
            0.0
        } else {
            ((norm - floor) / (1.0 - floor)).clamp(0.0, 1.0).powf(gamma)
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_kanji_and_accent_meaning_pngs() {
        let mut r = LedRenderer::new();
        let word = r
            .render_front_png(
                Language::Japanese,
                "図書館",
                "としょかん",
                "library",
                FrontView::Word,
            )
            .unwrap();
        let meaning = r
            .render_front_png(
                Language::Japanese,
                "図書館",
                "としょかん",
                "library",
                FrontView::Meaning,
            )
            .unwrap();
        assert_eq!(&word[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&meaning[..8], b"\x89PNG\r\n\x1a\n");

        let decode = |bytes: &[u8]| {
            let mut dec = png::Decoder::new(std::io::Cursor::new(bytes))
                .read_info()
                .unwrap();
            let mut buf = vec![0; dec.output_buffer_size().unwrap()];
            let info = dec.next_frame(&mut buf).unwrap();
            assert_eq!((info.width, info.height), (FRONT_W as u32, FRONT_H as u32));
            buf.truncate(info.buffer_size());
            buf
        };
        let word_rgb = decode(&word);
        let meaning_rgb = decode(&meaning);
        let lit_word = word_rgb
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|px| px[0].max(px[1]).max(px[2]) >= 180)
            .count();
        let lit_indigo = meaning_rgb
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|px| px[2] > px[0] && px[2] >= 120)
            .count();
        assert!(lit_word >= 40, "expected lit kanji strokes, got {lit_word}");
        assert!(
            lit_indigo >= 20,
            "expected indigo accent meaning strokes, got {lit_indigo}"
        );
    }
}

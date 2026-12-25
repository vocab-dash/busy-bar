//! Pure-Rust 72×16 RGB renderer for the Flipper BUSY Bar front LED matrix using `cosmic-text`
//! (system Noto Sans / Noto Sans CJK fonts, HarfBuzz shaping, script-tuned local-contrast
//! sharpening, and accent-colored definitions).

use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};

use crate::model::Language;

pub const FRONT_W: usize = 72;
pub const FRONT_H: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WickPixels {
    pub full_h: u32,
    pub fill_rgb: [u8; 3],
    pub tip_rgb: Option<[u8; 3]>,
}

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
pub(crate) enum ScriptProfile {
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

    pub(crate) fn weight(self) -> Weight {
        match self {
            Self::Kanji => Weight::NORMAL,
            Self::Kana | Self::Latin => Weight::MEDIUM,
        }
    }

    /// `(unsharp_amount, noise_floor, stroke_gamma)` tuned for 16 px LED legibility.
    pub(crate) fn contrast(self) -> (f32, f32, f32) {
        match self {
            Self::Kanji => (1.15, 0.18, 0.85),
            Self::Kana => (0.45, 0.14, 0.90),
            Self::Latin => (0.35, 0.12, 0.92),
        }
    }
}

/// Whether `text` has kanji, kana or hangul, whose letters are all about as wide as they are tall.
pub fn has_square_letters(text: &str) -> bool {
    !matches!(ScriptProfile::detect(text), ScriptProfile::Latin)
}

pub struct LedRenderer {
    pub(crate) font_system: FontSystem,
    pub(crate) swash_cache: SwashCache,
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

    pub fn render_front(
        &mut self,
        language: Language,
        spelling: &str,
        reading: &str,
        meaning: &str,
        view: FrontView,
        wick: Option<WickPixels>,
    ) -> Vec<u8> {
        let text = match view {
            FrontView::Word => spelling,
            FrontView::Reading if !reading.is_empty() => reading,
            FrontView::Meaning if !meaning.is_empty() => meaning,
            _ => spelling,
        }
        .trim();

        let profile = ScriptProfile::detect(text);
        let (shaped_text, marks) = if language == Language::Japanese && view != FrontView::Meaning {
            decompose_voiced_kana(text)
        } else {
            (text.to_string(), Vec::new())
        };
        let has_marks = !marks.is_empty();

        let family = match (view, language) {
            (FrontView::Meaning, _) => Family::SansSerif,
            (_, Language::Japanese) => Family::Name("Noto Sans CJK JP"),
            (_, Language::Chinese) => Family::Name("Noto Sans CJK SC"),
            (_, Language::Korean) => Family::Name("Noto Sans CJK KR"),
            _ => Family::SansSerif,
        };
        let weight = if has_marks {
            Weight::NORMAL
        } else {
            profile.weight()
        };
        let attrs = Attrs::new().family(family).weight(weight);

        // Fit the largest crisp pixel size that stays inside the usable width (x = 2..70).
        let (fit_w, candidates): (f32, &[f32]) = if has_marks {
            (66.0, &[14.0, 13.0, 12.0, 11.0, 10.0, 9.0, 8.0])
        } else {
            match profile {
                ScriptProfile::Kanji | ScriptProfile::Kana => {
                    (68.0, &[15.0, 13.0, 12.0, 11.0, 10.0, 9.0, 8.0])
                }
                ScriptProfile::Latin => (68.0, &[13.0, 12.0, 11.0, 10.0, 9.0]),
            }
        };
        let mut chosen = *candidates.last().unwrap();
        let mut buf = Buffer::new(&mut self.font_system, Metrics::new(chosen, 16.0));
        for &size in candidates {
            let mut trial = Buffer::new(&mut self.font_system, Metrics::new(size, 16.0));
            trial.set_wrap(Wrap::None);
            trial.set_size(Some(fit_w), Some(16.0));
            trial.set_text(&shaped_text, &attrs, Shaping::Advanced, Some(Align::Center));
            trial.shape_until_scroll(&mut self.font_system, false);
            let line_w = trial
                .layout_runs()
                .map(|r| r.line_w)
                .fold(0.0_f32, f32::max);
            chosen = size;
            buf = trial;
            if line_w <= fit_w - 1.0 {
                break;
            }
        }

        let glyph_boxes: Vec<GlyphBox> = if has_marks {
            buf.layout_runs()
                .flat_map(|run| run.glyphs.iter())
                .map(|g| GlyphBox {
                    left: g.x.floor() as i32 + 2,
                    right: (g.x + g.w).round() as i32 + 2,
                    mark: marks
                        .iter()
                        .find(|&&(bi, _, _)| bi == g.start)
                        .map(|&(_, base, mk)| (base, mk)),
                })
                .collect()
        } else {
            Vec::new()
        };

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
            let bias_down: isize = if has_marks && (max_y - min_y + 1) <= 13 {
                1
            } else {
                0
            };
            let max_top = FRONT_H.saturating_sub(max_y - min_y + 1) as isize;
            let target_top = ((max_top / 2) + bias_down).clamp(0, max_top);
            let shift = target_top - min_y as isize;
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

        let mut sharp = if has_marks && matches!(profile, ScriptProfile::Kana) {
            enhance_local_contrast_params(&alpha, (0.70, 0.16, 0.88))
        } else {
            enhance_local_contrast(&alpha, profile)
        };
        if has_marks {
            stamp_kana_marks(&mut sharp, &glyph_boxes, chosen);
        }
        let color = view.color_rgb(language);
        let mut rgb = vec![0u8; FRONT_W * FRONT_H * 3];

        for (i, &cov) in sharp.iter().enumerate() {
            if cov > 0.0 {
                let off = i * 3;
                rgb[off] = (f32::from(color[0]) * cov).round() as u8;
                rgb[off + 1] = (f32::from(color[1]) * cov).round() as u8;
                rgb[off + 2] = (f32::from(color[2]) * cov).round() as u8;
            }
        }
        if let Some(w) = wick {
            paint_edge_wicks(&mut rgb, w);
        }
        rgb
    }

    /// Renders the hold-to-peek `MM:SS` / `XhMM` countdown directly into a 72×16 frame so
    /// switching between Word and Countdown updates the same `"front"` element with zero flash.
    pub fn render_countdown(&self, label: &str, color: [u8; 3], wick: WickPixels) -> Vec<u8> {
        let mut rgb = vec![0u8; FRONT_W * FRONT_H * 3];
        paint_edge_wicks(&mut rgb, wick);

        // Crisp 5×9 LED pixel digits centered in usable x = 2..70, y = 3..12.
        let glyph_w = |ch: char| -> i32 { if ch == ':' { 2 } else { 5 } };
        let spacing = 2i32;
        let total_w: i32 = label.chars().map(glyph_w).sum::<i32>()
            + spacing * (label.chars().count().saturating_sub(1) as i32);
        let mut cx = 2 + (68 - total_w) / 2;
        let y0 = 3i32;
        for ch in label.chars() {
            let gw = glyph_w(ch);
            for (ry, bits) in digit_5x9(ch).iter().enumerate() {
                for rx in 0..gw {
                    if (bits & (1 << (gw - 1 - rx))) != 0 {
                        let (px, py) = (cx + rx, y0 + ry as i32);
                        if (2..70).contains(&px) && (0..FRONT_H as i32).contains(&py) {
                            let off = (py as usize * FRONT_W + px as usize) * 3;
                            rgb[off..off + 3].copy_from_slice(&color);
                        }
                    }
                }
            }
            cx += gw + spacing;
        }
        rgb
    }

    /// Renders just the black background and optional matching left+right 1 px countdown bars so
    /// native scrolling text overlays share the exact same `"front"` element as static views.
    pub fn render_chrome(&self, wick: Option<WickPixels>) -> Vec<u8> {
        let mut rgb = vec![0u8; FRONT_W * FRONT_H * 3];
        if let Some(w) = wick {
            paint_edge_wicks(&mut rgb, w);
        }
        rgb
    }

    /// Renders a centered status banner (`REVIEW 0/5`, `3/5`, `FINISH 3/5`, `DONE 5/5`, or blank)
    /// into a 72×16 frame so EVERY display mode shares the exact same `"front"` element with zero
    /// layout changes and zero screen flashes.
    pub fn render_banner(
        &mut self,
        bg: [u8; 3],
        fg: [u8; 3],
        label: &str,
        progress_bar: Option<([u8; 3], [u8; 3], u32)>,
    ) -> Vec<u8> {
        let mut rgb = vec![0u8; FRONT_W * FRONT_H * 3];
        for px in rgb.as_chunks_mut::<3>().0 {
            *px = bg;
        }
        let text_h = if progress_bar.is_some() { 13 } else { FRONT_H };

        if !label.trim().is_empty() {
            let attrs = Attrs::new().family(Family::SansSerif).weight(Weight::BOLD);
            let candidates: &[f32] = if progress_bar.is_some() {
                &[11.0, 10.0, 9.0, 8.0]
            } else {
                &[12.0, 11.0, 10.0, 9.0, 8.0]
            };
            let fit_w = (FRONT_W - 2) as f32;
            let mut chosen = *candidates.last().unwrap();
            let mut buf = Buffer::new(&mut self.font_system, Metrics::new(chosen, 16.0));
            for &size in candidates {
                let mut trial = Buffer::new(&mut self.font_system, Metrics::new(size, 16.0));
                trial.set_wrap(Wrap::None);
                trial.set_size(Some(fit_w), Some(text_h as f32));
                trial.set_text(label.trim(), &attrs, Shaping::Advanced, Some(Align::Center));
                trial.shape_until_scroll(&mut self.font_system, false);
                let line_w = trial
                    .layout_runs()
                    .map(|r| r.line_w)
                    .fold(0.0_f32, f32::max);
                chosen = size;
                buf = trial;
                if line_w <= fit_w - 1.0 {
                    break;
                }
            }
            let _ = chosen;
            let mut raw = vec![0.0_f32; FRONT_W * text_h];
            let mut min_y = text_h;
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
                        if !(0..text_h as i32).contains(&py) {
                            continue;
                        }
                        for dx in 0..w as i32 {
                            let px = x + dx + 1;
                            if !(0..FRONT_W as i32).contains(&px) {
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
            let shift = if min_y <= max_y {
                let max_top = text_h.saturating_sub(max_y - min_y + 1) as isize;
                (max_top / 2) - min_y as isize
            } else {
                0
            };
            for y in 0..text_h {
                let ny = y as isize + shift;
                if !(0..text_h as isize).contains(&ny) {
                    continue;
                }
                for x in 0..FRONT_W {
                    let cov = raw[y * FRONT_W + x];
                    if cov > 0.15 {
                        let a = cov.powf(0.85).clamp(0.0, 1.0);
                        let off = (ny as usize * FRONT_W + x) * 3;
                        for c in 0..3 {
                            let blended = f32::from(bg[c]) * (1.0 - a) + f32::from(fg[c]) * a;
                            rgb[off + c] = blended.round() as u8;
                        }
                    }
                }
            }
        }

        if let Some((track, fill, fill_w)) = progress_bar {
            let clamped = (fill_w as usize).min(FRONT_W);
            for y in 13..FRONT_H {
                for x in 0..FRONT_W {
                    let off = (y * FRONT_W + x) * 3;
                    rgb[off..off + 3].copy_from_slice(if x < clamped { &fill } else { &track });
                }
            }
        }

        rgb
    }
}

/// Paints matching 1 px draining countdown bars along both the left (`x = 0`) and right
/// (`x = 71`) edges of the 72×16 front display.
fn paint_edge_wicks(rgb: &mut [u8], w: WickPixels) {
    const TRACK: [u8; 3] = [20, 20, 24]; // #141418
    let tip_h = usize::from(w.tip_rgb.is_some());
    let full_h = (w.full_h as usize).min(FRONT_H);
    let empty_h = FRONT_H.saturating_sub(full_h + tip_h);
    for y in 0..FRONT_H {
        let px = if y < empty_h {
            TRACK
        } else if y == empty_h && tip_h == 1 {
            w.tip_rgb.unwrap_or(TRACK)
        } else {
            w.fill_rgb
        };
        for x in [0usize, FRONT_W - 1] {
            let off = (y * FRONT_W + x) * 3;
            rgb[off..off + 3].copy_from_slice(&px);
        }
    }
}

/// The frame as the XPM text the bar draws directly, with no file to store first. XPM on the bar
/// has at most 32 colors, so the closest are merged until that many are left.
pub fn xpm(rgb: &[u8]) -> String {
    const NAMES: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef";
    let pixels = rgb.as_chunks::<3>().0;
    let mut colors: Vec<([u8; 3], usize)> = Vec::new();
    for px in pixels {
        match colors.iter_mut().find(|(c, _)| c == px) {
            Some((_, n)) => *n += 1,
            None => colors.push((*px, 1)),
        }
    }
    let apart = |a: &[u8; 3], b: &[u8; 3]| -> i32 {
        (0..3)
            .map(|i| (i32::from(a[i]) - i32::from(b[i])).pow(2))
            .sum()
    };
    while colors.len() > NAMES.len() {
        let mut closest = (i32::MAX, 0, 1);
        for i in 0..colors.len() {
            for j in i + 1..colors.len() {
                let d = apart(&colors[i].0, &colors[j].0);
                if d < closest.0 {
                    closest = (d, i, j);
                }
            }
        }
        // The rarer of the two goes.
        let (_, i, j) = closest;
        let gone = if colors[i].1 < colors[j].1 { i } else { j };
        let n = colors[gone].1;
        colors[i + j - gone].1 += n;
        colors.remove(gone);
    }
    let mut out = format!("! XPM2\n{FRONT_W} {FRONT_H} {} 1\n", colors.len());
    for ((c, _), name) in colors.iter().zip(NAMES) {
        out += &format!(
            "{} c #{:02X}{:02X}{:02X}\n",
            char::from(*name),
            c[0],
            c[1],
            c[2]
        );
    }
    for row in pixels.chunks(FRONT_W) {
        for px in row {
            let nearest = (0..colors.len())
                .min_by_key(|&i| apart(&colors[i].0, px))
                .unwrap_or(0);
            out.push(char::from(NAMES[nearest]));
        }
        out.push('\n');
    }
    out.truncate(out.len() - 1);
    out
}

fn digit_5x9(ch: char) -> [u8; 9] {
    match ch {
        '0' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x01, 0x06, 0x08, 0x10, 0x10, 0x1F],
        '3' => [0x0E, 0x11, 0x01, 0x01, 0x06, 0x01, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x10, 0x1E, 0x01, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x11, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x02, 0x04, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x11, 0x0F, 0x01, 0x01, 0x11, 0x0E],
        'h' => [0x10, 0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11, 0x11],
        ':' => [0x00, 0x00, 0x03, 0x03, 0x00, 0x03, 0x03, 0x00, 0x00],
        _ => [0x00; 9],
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KanaMark {
    Dakuten,
    Handakuten,
}

pub(crate) struct GlyphBox {
    pub(crate) left: i32,
    pub(crate) right: i32,
    pub(crate) mark: Option<(char, KanaMark)>,
}

pub(crate) fn decompose_kana_char(ch: char) -> Option<(char, KanaMark)> {
    use KanaMark::{Dakuten as D, Handakuten as H};
    let pair = match ch {
        'が' => ('か', D),
        'ぎ' => ('き', D),
        'ぐ' => ('く', D),
        'げ' => ('け', D),
        'ご' => ('こ', D),
        'ざ' => ('さ', D),
        'じ' => ('し', D),
        'ず' => ('す', D),
        'ぜ' => ('せ', D),
        'ぞ' => ('そ', D),
        'だ' => ('た', D),
        'ぢ' => ('ち', D),
        'づ' => ('つ', D),
        'で' => ('て', D),
        'ど' => ('と', D),
        'ば' => ('は', D),
        'び' => ('ひ', D),
        'ぶ' => ('ふ', D),
        'べ' => ('へ', D),
        'ぼ' => ('ほ', D),
        'ぱ' => ('は', H),
        'ぴ' => ('ひ', H),
        'ぷ' => ('ふ', H),
        'ぺ' => ('へ', H),
        'ぽ' => ('ほ', H),
        'ゔ' => ('う', D),
        'ガ' => ('カ', D),
        'ギ' => ('キ', D),
        'グ' => ('ク', D),
        'ゲ' => ('ケ', D),
        'ゴ' => ('コ', D),
        'ザ' => ('サ', D),
        'ジ' => ('シ', D),
        'ズ' => ('ス', D),
        'ゼ' => ('セ', D),
        'ゾ' => ('ソ', D),
        'ダ' => ('タ', D),
        'ヂ' => ('チ', D),
        'ヅ' => ('ツ', D),
        'デ' => ('テ', D),
        'ド' => ('ト', D),
        'バ' => ('ハ', D),
        'ビ' => ('ヒ', D),
        'ブ' => ('フ', D),
        'ベ' => ('ヘ', D),
        'ボ' => ('ホ', D),
        'パ' => ('ハ', H),
        'ピ' => ('ヒ', H),
        'プ' => ('フ', H),
        'ペ' => ('ヘ', H),
        'ポ' => ('ホ', H),
        'ヴ' => ('ウ', D),
        _ => return None,
    };
    Some(pair)
}

fn decompose_voiced_kana(text: &str) -> (String, Vec<(usize, char, KanaMark)>) {
    let mut base_str = String::with_capacity(text.len());
    let mut marks = Vec::new();
    for ch in text.chars() {
        let byte_idx = base_str.len();
        if let Some((base, mark)) = decompose_kana_char(ch) {
            base_str.push(base);
            marks.push((byte_idx, base, mark));
        } else {
            base_str.push(ch);
        }
    }
    (base_str, marks)
}

/// Stamps pixel-crisp dakuten (`゛`) and hollow-ring handakuten (`゜`) marks at the top-right of
/// each decomposed kana, scaling cleanly down to 8 px long words without clipping neighbors.
pub(crate) fn stamp_kana_marks(alpha: &mut [f32], boxes: &[GlyphBox], font_size: f32) {
    let compact = font_size <= 10.5;
    for (idx, gb) in boxes.iter().enumerate() {
        let Some((base_ch, mark)) = gb.mark else {
            continue;
        };
        let next_left = boxes.get(idx + 1).map(|n| n.left).unwrap_or(70);
        let max_right = next_left.min(70);
        let pat: &[&[u8]] = match (mark, compact) {
            (KanaMark::Dakuten, false) => &[&[1, 0, 1, 0], &[0, 1, 0, 1]],
            (KanaMark::Dakuten, true) => &[&[1, 0, 1], &[1, 0, 1]],
            (KanaMark::Handakuten, _) => &[&[1, 1, 1], &[1, 0, 1], &[1, 1, 1]],
        };
        let pw = pat[0].len() as i32;
        let ph = pat.len() as i32;
        let right_nudge = match base_ch {
            'へ' | 'ヘ' if font_size >= 13.0 => 2,
            'へ' | 'ヘ' | 'フ' | 'ふ' => 1,
            _ => 0,
        };
        let ox = (gb.right - pw + right_nudge)
            .min(max_right - pw)
            .max(gb.left);
        let oy: i32 = if font_size <= 10.0 { 1 } else { 0 };

        for dy in -1..=ph {
            for dx in -1..=pw {
                let (px, py) = (ox + dx, oy + dy);
                if !(2..70).contains(&px) || !(0..FRONT_H as i32).contains(&py) {
                    continue;
                }
                let inside = dx >= 0 && dx < pw && dy >= 0 && dy < ph;
                let slot = &mut alpha[(py as usize) * FRONT_W + (px as usize)];
                if inside {
                    *slot = if pat[dy as usize][dx as usize] != 0 {
                        1.0
                    } else {
                        0.0
                    };
                } else if px < next_left {
                    *slot *= 0.2;
                }
            }
        }
    }
}

fn enhance_local_contrast(alpha: &[f32], profile: ScriptProfile) -> Vec<f32> {
    enhance_local_contrast_params(alpha, profile.contrast())
}

pub(crate) fn enhance_local_contrast_params(
    alpha: &[f32],
    (amount, floor, gamma): (f32, f32, f32),
) -> Vec<f32> {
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
    fn renders_kanji_and_accent_meanings() {
        let mut r = LedRenderer::new();
        let word_rgb = r.render_front(
            Language::Japanese,
            "図書館",
            "としょかん",
            "library",
            FrontView::Word,
            None,
        );
        let meaning_rgb = r.render_front(
            Language::Japanese,
            "図書館",
            "としょかん",
            "library",
            FrontView::Meaning,
            None,
        );
        assert_eq!(word_rgb.len(), FRONT_W * FRONT_H * 3);
        for frame in [&word_rgb, &meaning_rgb] {
            let xpm = xpm(frame);
            let lines: Vec<&str> = xpm.split('\n').collect();
            let colors: usize = lines[1].split(' ').nth(2).unwrap().parse().unwrap();
            assert!((2..=32).contains(&colors), "{}", lines[1]);
            assert_eq!(lines.len(), 2 + colors + FRONT_H);
            assert!(lines[2 + colors..].iter().all(|l| l.len() == FRONT_W));
        }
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

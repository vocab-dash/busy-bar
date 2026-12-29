//! Ogg Opus → the one thing the BUSY Bar plays: raw mono 16-bit samples at 44.1 kHz (`.snd`). It
//! reads no headers, and would play a WAV's as a tick of noise.

use std::f64::consts::PI;
use std::io::Cursor;

use anyhow::{Result, bail};
use ogg::PacketReader;

const OPUS_RATE: u32 = 48_000;
pub const SAMPLE_RATE: u32 = 44_100;

/// Decodes an Ogg Opus clip via `libopus` and resamples it to what the bar plays.
pub fn ogg_opus_to_snd(ogg_bytes: &[u8]) -> Result<Vec<u8>> {
    let mut reader = PacketReader::new(Cursor::new(ogg_bytes));

    let head = reader
        .read_packet()?
        .ok_or_else(|| anyhow::anyhow!("empty Ogg stream"))?;
    if head.data.len() < 19 || &head.data[..8] != b"OpusHead" {
        bail!("invalid OpusHead header");
    }
    let channels = match head.data[9] {
        1 => opus::Channels::Mono,
        2 => opus::Channels::Stereo,
        n => bail!("unsupported Opus channel count: {n}"),
    };
    let ch_count = match channels {
        opus::Channels::Mono => 1usize,
        opus::Channels::Stereo => 2usize,
    };
    let pre_skip = usize::from(u16::from_le_bytes([head.data[10], head.data[11]]));

    let tags = reader
        .read_packet()?
        .ok_or_else(|| anyhow::anyhow!("missing OpusTags header"))?;
    if !tags.data.starts_with(b"OpusTags") {
        bail!("expected OpusTags header");
    }

    let mut decoder = opus::Decoder::new(OPUS_RATE, channels)
        .map_err(|e| anyhow::anyhow!("opus decoder init failed: {e}"))?;
    let mut frame = vec![0.0_f32; (OPUS_RATE as usize) * 120 / 1000 * ch_count];
    let mut pcm_48k = Vec::new();
    let mut last_granule = 0u64;

    while let Some(pkt) = reader.read_packet()? {
        if pkt.absgp_page() != u64::MAX {
            last_granule = pkt.absgp_page();
        }
        if pkt.data.is_empty() {
            continue;
        }
        let n = decoder
            .decode_float(&pkt.data, &mut frame, false)
            .map_err(|e| anyhow::anyhow!("opus decode failed: {e}"))?;
        if ch_count == 1 {
            pcm_48k.extend_from_slice(&frame[..n]);
        } else {
            for pair in frame[..n * 2].as_chunks::<2>().0 {
                pcm_48k.push((pair[0] + pair[1]) * 0.5);
            }
        }
    }

    if last_granule > 0 {
        pcm_48k.truncate((last_granule as usize).min(pcm_48k.len()));
    }
    if pre_skip < pcm_48k.len() {
        pcm_48k.drain(..pre_skip);
    }

    Ok(padded_snd(&resample_to_44k1(&pcm_48k)))
}

/// `samples` as the bar reads them, between brief silences that let its amplifier wake and keep it
/// from cutting off short clips.
pub(crate) fn padded_snd(samples: &[i16]) -> Vec<u8> {
    let silence = |ms: usize| std::iter::repeat_n(0, SAMPLE_RATE as usize * ms / 1000);
    let all = silence(20)
        .chain(samples.iter().copied())
        .chain(silence(80));
    all.flat_map(i16::to_le_bytes).collect()
}

/// 44.1 kHz is 147 samples for every 160 of Opus's 48 kHz.
const UP: usize = 147;
const DOWN: usize = 160;
/// Samples each side that make up one of the result.
const REACH: usize = 48;
/// Where the filter is halfway down, as a part of 48 kHz: 20.9 kHz, gone by the 22.05 that 44.1 kHz
/// can hold. Anything above would come back as a tone that isn't in the recording.
const CUTOFF: f64 = 20_900.0 / 48_000.0;

/// Windowed-sinc resampling. Drawing straight lines between samples instead dulls the consonants and
/// adds noise to them.
fn resample_to_44k1(pcm: &[f32]) -> Vec<i16> {
    let filters: Vec<[f32; 2 * REACH]> = (0..UP).map(filter).collect();
    (0..pcm.len() * UP / DOWN)
        .map(|i| {
            let (at, phase) = (i * DOWN / UP, i * DOWN % UP);
            let sum: f32 = filters[phase]
                .iter()
                .enumerate()
                .filter_map(|(k, weight)| Some(pcm.get((at + k + 1).checked_sub(REACH)?)? * weight))
                .sum();
            (sum * f32::from(i16::MAX)).round() as i16
        })
        .collect()
}

/// The weights of the samples around one that falls `phase / UP` of the way to the next.
fn filter(phase: usize) -> [f32; 2 * REACH] {
    let weights: [f64; 2 * REACH] = std::array::from_fn(|k| {
        let x = k as f64 + 1.0 - REACH as f64 - phase as f64 / UP as f64;
        let sinc = if x == 0.0 {
            2.0 * CUTOFF
        } else {
            (2.0 * PI * CUTOFF * x).sin() / (PI * x)
        };
        // Blackman.
        let t = PI * x / REACH as f64;
        sinc * (0.42 + 0.5 * t.cos() + 0.08 * (2.0 * t).cos())
    });
    let sum: f64 = weights.iter().sum();
    weights.map(|w| (w / sum) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, rate: u32, len: usize) -> Vec<f32> {
        let step = 2.0 * PI * freq / f64::from(rate);
        (0..len)
            .map(|i| (0.5 * (step * i as f64).sin()) as f32)
            .collect()
    }

    #[test]
    fn resampling_keeps_every_pitch_and_adds_nothing() {
        // How far what comes out is from the same tone made at 44.1 kHz, in decibels.
        let error = |freq| {
            let got = resample_to_44k1(&tone(freq, OPUS_RATE, 48_000));
            let want = tone(freq, SAMPLE_RATE, 44_100);
            let off: f64 = (1_000..43_000)
                .map(|i| (f64::from(got[i]) / 32_767.0 - f64::from(want[i])).powi(2))
                .sum();
            10.0 * (off / 42_000.0 / 0.125).log10()
        };
        for freq in [
            100.0, 1_000.0, 4_000.0, 8_000.0, 12_000.0, 16_000.0, 19_000.0,
        ] {
            assert!(error(freq) < -70.0, "{freq} Hz: {:.0} dB", error(freq));
        }
        // Above what 44.1 kHz holds, silence.
        let gone = resample_to_44k1(&tone(23_000.0, OPUS_RATE, 48_000));
        assert!(gone[1_000..43_000].iter().all(|s| s.abs() < 20));
    }

    #[test]
    fn rejects_non_ogg_input() {
        assert!(ogg_opus_to_snd(b"not-ogg").is_err());
    }

    #[test]
    fn decodes_both_celt_and_silk_cleanly_matching_libopus() {
        for (app, extra) in [("audio", &[][..]), ("voip", &["-b:a", "24k"][..])] {
            let mut cmd = std::process::Command::new("ffmpeg");
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "aevalsrc=0.4*sin(2*PI*220*t)+0.3*sin(2*PI*660*t)*sin(2*PI*5*t):d=0.4:s=48000",
                "-ac",
                "1",
                "-c:a",
                "libopus",
                "-application",
                app,
            ]);
            cmd.args(extra);
            cmd.args(["-f", "ogg", "pipe:1"]);
            let Ok(out) = cmd.stderr(std::process::Stdio::null()).output() else {
                return;
            };
            if !out.status.success() || out.stdout.is_empty() {
                return;
            }
            let ref_out = std::process::Command::new("ffmpeg")
                .args([
                    "-i", "pipe:0", "-ac", "1", "-ar", "44100", "-f", "s16le", "pipe:1",
                ])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .and_then(|mut c| {
                    use std::io::Write;
                    c.stdin.take().unwrap().write_all(&out.stdout)?;
                    c.wait_with_output()
                })
                .expect("ref decode");
            let ref_samples: Vec<i16> = ref_out
                .stdout
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b))
                .collect();

            let snd = ogg_opus_to_snd(&out.stdout).expect("a clip the bar plays");
            let samples = snd.as_chunks::<2>().0;
            let got_all: Vec<i16> = samples.iter().map(|b| i16::from_le_bytes(*b)).collect();
            let lead = (44_100usize * 20) / 1000;
            let got = &got_all[lead..];
            let n = got.len().min(ref_samples.len());
            assert!(n > 10_000, "too few decoded samples ({n}) for {app}");
            let (mut dot, mut na, mut nb) = (0.0_f64, 0.0_f64, 0.0_f64);
            for i in 0..n {
                let (a, b) = (f64::from(got[i]), f64::from(ref_samples[i]));
                dot += a * b;
                na += a * a;
                nb += b * b;
            }
            let corr = dot / (na.sqrt() * nb.sqrt()).max(1.0);
            assert!(
                corr > 0.99,
                "libopus 44.1 kHz mismatch for {app}: corr={corr:.4}"
            );
        }
    }
}

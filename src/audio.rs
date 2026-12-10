//! Ogg Opus → mono 16-bit PCM WAV decoder (`ogg` + `libopus` + `hound`) targeting the BUSY Bar's
//! native 44.1 kHz mono speaker DAC.

use std::io::Cursor;

use anyhow::{Result, bail};
use hound::{SampleFormat, WavSpec, WavWriter};
use ogg::PacketReader;

const OPUS_RATE: u32 = 48_000;
pub const DEFAULT_SAMPLE_RATE: u32 = 44_100;

/// Snaps any requested rate to `16000`, `22050`, or `44100` Hz (default `44100` Hz).
pub fn resolve_sample_rate(rate: u32) -> u32 {
    match rate {
        0..=19_025 => 16_000,
        19_026..=33_075 => 22_050,
        _ => 44_100,
    }
}

/// Decodes an Ogg Opus clip via `libopus` and resamples cleanly to mono 16-bit PCM `.wav`.
pub fn ogg_opus_to_wav(ogg_bytes: &[u8], requested_rate: u32) -> Result<Vec<u8>> {
    let rate = resolve_sample_rate(requested_rate);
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

    let samples = resample_48k_to_i16(&pcm_48k, rate);
    encode_mono_wav(&samples, rate)
}

/// Crisp two-note rising bell chime (`E5 → B5`) for due-review nudges.
pub fn synth_nudge_wav(requested_rate: u32) -> Result<Vec<u8>> {
    let rate = resolve_sample_rate(requested_rate);
    let mut pcm = Vec::new();
    append_bell_tone(&mut pcm, rate, 659.25, 130, 0.55, false); // E5
    append_silence(&mut pcm, rate, 35);
    append_bell_tone(&mut pcm, rate, 987.77, 260, 0.65, false); // B5
    encode_mono_wav(&pcm, rate)
}

/// Urgent double-tap alert (`A5 → D6`, repeated) when stalled >2 min mid-review (`FINISH x/n`).
pub fn synth_mad_wav(requested_rate: u32) -> Result<Vec<u8>> {
    let rate = resolve_sample_rate(requested_rate);
    let mut pcm = Vec::new();
    for hit in 0..2 {
        append_bell_tone(&mut pcm, rate, 880.0, 95, 0.72, true); // A5
        append_silence(&mut pcm, rate, 25);
        append_bell_tone(&mut pcm, rate, 1174.66, 125, 0.78, true); // D6
        if hit == 0 {
            append_silence(&mut pcm, rate, 85);
        }
    }
    encode_mono_wav(&pcm, rate)
}

/// Upbeat rising arpeggio (`C5 → E5 → G5 → C6`) for review celebration (`DONE x/n`).
pub fn synth_done_wav(requested_rate: u32) -> Result<Vec<u8>> {
    let rate = resolve_sample_rate(requested_rate);
    let mut pcm = Vec::new();
    for (freq, ms) in [(523.25, 95u32), (659.25, 95), (783.99, 95), (1046.50, 260)] {
        append_bell_tone(&mut pcm, rate, freq, ms, 0.58, false);
        append_silence(&mut pcm, rate, 18);
    }
    encode_mono_wav(&pcm, rate)
}

fn append_silence(out: &mut Vec<i16>, rate: u32, ms: u32) {
    let n = (rate as usize * ms as usize) / 1000;
    out.resize(out.len() + n, 0);
}

fn append_bell_tone(out: &mut Vec<i16>, rate: u32, freq: f64, ms: u32, amp: f64, urgent: bool) {
    let n = (rate as usize * ms as usize) / 1000;
    let attack = ((rate as usize * 4) / 1000).max(1) as f64;
    let decay_k = if urgent { 3.2 } else { 5.0 };
    let tau = std::f64::consts::TAU;
    for i in 0..n {
        let t = i as f64 / f64::from(rate);
        let frac = i as f64 / n.max(1) as f64;
        let env = (i as f64 / attack).min(1.0) * (-decay_k * frac).exp();
        let tail_fade = if frac > 0.88 {
            ((1.0 - frac) / 0.12).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let wave = if urgent {
            0.65 * (tau * freq * t).sin()
                + 0.25 * (tau * freq * 2.0 * t).sin()
                + 0.15 * (tau * freq * 3.0 * t).sin()
        } else {
            0.78 * (tau * freq * t).sin() + 0.22 * (tau * freq * 2.0 * t).sin()
        };
        let s = (wave * env * tail_fade * amp * f64::from(i16::MAX))
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        out.push(s);
    }
}

fn encode_mono_wav(samples: &[i16], rate: u32) -> Result<Vec<u8>> {
    // Brief lead/tail silence lets the Class-D amp wake cleanly and prevents cutting off short clips.
    let lead_pad = (rate as usize * 20) / 1000;
    let tail_pad = (rate as usize * 80) / 1000;
    let spec = WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut wav = Vec::with_capacity(44 + (lead_pad + samples.len() + tail_pad) * 2);
    {
        let mut writer = WavWriter::new(Cursor::new(&mut wav), spec)?;
        for _ in 0..lead_pad {
            writer.write_sample(0i16)?;
        }
        for &s in samples {
            writer.write_sample(s)?;
        }
        for _ in 0..tail_pad {
            writer.write_sample(0i16)?;
        }
        writer.finalize()?;
    }
    Ok(wav)
}

fn resample_48k_to_i16(pcm_48k: &[f32], target_rate: u32) -> Vec<i16> {
    if pcm_48k.is_empty() {
        return Vec::new();
    }
    let to_i16 = |s: f32| -> i16 {
        (s.clamp(-1.0, 1.0) * f32::from(i16::MAX))
            .round()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
    };
    let step = f64::from(OPUS_RATE) / f64::from(target_rate);
    let out_len = ((pcm_48k.len() as f64) / step).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = (i as f64) * step;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let s0 = pcm_48k[idx];
        let s1 = pcm_48k.get(idx + 1).copied().unwrap_or(s0);
        out.push(to_i16(s0 + (s1 - s0) * frac));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snaps_to_supported_rates() {
        assert_eq!(resolve_sample_rate(16_000), 16_000);
        assert_eq!(resolve_sample_rate(22_050), 22_050);
        assert_eq!(resolve_sample_rate(44_100), 44_100);
    }

    #[test]
    fn rejects_non_ogg_input() {
        assert!(ogg_opus_to_wav(b"not-ogg", 44_100).is_err());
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

            let wav = ogg_opus_to_wav(&out.stdout, 44_100).expect("valid 44.1 kHz WAV");
            let mut reader = hound::WavReader::new(Cursor::new(&wav)).expect("readable WAV");
            assert_eq!(reader.spec().sample_rate, 44_100);
            let got_all: Vec<i16> = reader.samples::<i16>().filter_map(Result::ok).collect();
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

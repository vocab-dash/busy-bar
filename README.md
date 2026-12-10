# vocab-dash/busy-bar

Standalone pure-Rust companion daemon (`vocab-dash-busybar`) connecting a **Flipper BUSY Bar** to your [Vocab Dash](https://vocabdash.com) account over USB, LAN Wi-Fi, or BUSY Cloud.

## Features

- **Pure-Rust 72×16 LED rendering (`cosmic-text`):** Renders CJK, Kana, Hangul, Hebrew, Devanagari, Telugu, and Latin from system Noto fonts with script-tuned local-contrast sharpening and accent-colored definitions — no `rsvg-convert` subprocess needed.
- **Local spoken audio (`ogg` + `opus` + `hound`):** Downloads raw `/audio/{lang}/{clip_id}.ogg` clips from Vocab Dash, decodes Ogg Opus → 44.1 kHz mono 16-bit PCM WAV via `libopus`, and plays them on the BUSY Bar speaker.
- **Real-time `<1 s` SSE updates (`eventsource-stream`):** Subscribes to `/api/v1/busybar/events` so review progress updates immediately as you grade cards.
- **Ambient countdown wick:** Subtle 1 px right-edge draining bar (`x=71`) transitioning smoothly from green → yellow → red with sub-pixel top-LED dimming. Hold the wheel (`OK`) to peek at the live `MM:SS` countdown and release to return; press `Back` or flip the mode switch to yield to other BUSY Bar apps.
- **Due-review alarm:** Flashes high-contrast amber and chimes every 6 s until your first review (or hold `Start`/`OK` to snooze 5 min, max 3 times), switches to an emerald `done/target` progress bar, gets mad (flashing red `FINISH x/n` + red LED + 5 s chime) if you stall mid-session for > 2 min, and plays a completion chime on `target/target`.
- **Blank rear OLED:** Keeps the 160×80 rear OLED dark (`#000000FF`).

## Quick start

1. In Vocab Dash, open **Settings → BUSY Bar** and generate a personal device token (`vdu_…`).
2. Make sure Noto fonts are installed (for CJK / scripts):
   - Debian/Ubuntu: `sudo apt install fonts-noto-core fonts-noto-cjk`
   - Arch/Omarchy: `sudo pacman -S noto-fonts noto-fonts-cjk`
3. Run the companion:

```bash
# USB (default: http://10.0.4.20)
cargo run --release -- --token vdu_...

# Wi-Fi LAN
cargo run --release -- --transport lan --busybar-url http://10.0.0.201 --busybar-token <bar-token> --token vdu_...
```

## Configuration

| Flag | Environment variable | Default | Description |
| --- | --- | --- | --- |
| `--server` | `VOCAB_DASH_SERVER` | `https://vocabdash.com` | Vocab Dash server URL |
| `--token` | `VOCAB_DASH_TOKEN` | *(required)* | Personal `vdu_…` device token |
| `--transport` | `BUSYBAR_TRANSPORT` | `usb` | `usb`, `lan`, or `cloud` |
| `--busybar-url` | `BUSYBAR_URL` | per transport | Override BUSY Bar HTTP base URL |
| `--busybar-token` | `BUSYBAR_TOKEN` | none | `X-API-Token` (LAN) or Bearer token (Cloud) |
| `--poll-secs` | `BUSYBAR_POLL_SECS` | `30` | Fallback state poll interval |
| `--audio-rate` | `BUSYBAR_AUDIO_RATE` | `24000` | Speaker WAV sample rate (`16000`, `24000`, `48000`) |
| `--no-countdown` | `BUSYBAR_NO_COUNTDOWN` | `false` | Hide right-edge countdown wick |
| `--no-nudge-sound` | `BUSYBAR_NO_NUDGE_SOUND` | `false` | Mute due-nudge repeating chime |
| `--blank-outside-active-hours` | `BUSYBAR_BLANK_OUTSIDE_ACTIVE_HOURS` | `false` | Blank display outside active hours |

## License

MIT — see [LICENSE](./LICENSE).

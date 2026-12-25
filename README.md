# vocab-dash/busy-bar

Standalone pure-Rust companion daemon (`vocab-dash-busybar`) connecting a **Flipper BUSY Bar** to your [Vocab Dash](https://vocabdash.com) account over USB, LAN Wi-Fi, or BUSY Cloud.

No computer to run it on? [`app/`](./app/README.md) is a smaller version that runs on the bar itself.

## Features

- **Pure-Rust 72×16 LED rendering (`cosmic-text`):** Renders CJK, Kana, Hangul, Hebrew, Devanagari, Telugu, and Latin from system Noto fonts with script-tuned local-contrast sharpening and accent-colored definitions — no `rsvg-convert` subprocess needed.
- **Long words stay readable:** Japanese, Chinese and Korean words over five letters use the bar's own crisp 11-pixel font, scrolling from seven, rather than shrinking to fit.
- **Local spoken audio (`ogg` + `opus` + `hound`):** Downloads raw `/audio/{lang}/{clip_id}.ogg` clips from Vocab Dash, decodes Ogg Opus → 44.1 kHz mono 16-bit PCM WAV via `libopus`, and plays them on the BUSY Bar speaker.
- **Real-time `<1 s` SSE updates (`eventsource-stream`):** Subscribes to `/api/v1/busybar/events` so review progress updates immediately as you grade cards.
- **Ambient countdown bars:** Matching 1 px left & right draining bars (`x=0` and `x=71`) transitioning smoothly from green → yellow → red with sub-pixel top-LED dimming. Hold the wheel (`OK`) to peek at the live `MM:SS` countdown and release to return; flip to **Apps** and hold `Start/Stop` to launch, or press `Back` / switch away to yield.
- **Escalating due-review alarm:** Flashes amber and escalates across 3 stages (a bell now and then → chirps after 30 s → after 90 s, harsh noises with hardly a pause), strung together at random so it never sounds the same twice, while the light flashes faster and faster, until you grade a card or hold to snooze 5 min (max 3 times). Switches to a language-colored `done/target` progress bar, its light flashing faster the longer since the last card, flashes red `FINISH x/n` if stalled 2–7 min (then gives up gracefully), and celebrates in emerald green on `target/target`.
- **Home Assistant presence webhook (optional):** Run with `--presence-port 8765` (and optional `--presence-secret`) so Home Assistant can push `{"state": "home" | "not_home"}` to `POST /presence` without giving the companion any Home Assistant credentials.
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
| `--audio-rate` | `BUSYBAR_AUDIO_RATE` | `44100` | Sample rate of spoken words (`16000`, `22050`, `44100`) |
| `--no-countdown` | `BUSYBAR_NO_COUNTDOWN` | `false` | Hide edge countdown bars |
| `--no-nudge-sound` | `BUSYBAR_NO_NUDGE_SOUND` | `false` | Mute due-nudge escalating alarm |
| `--blank-outside-active-hours` | `BUSYBAR_BLANK_OUTSIDE_ACTIVE_HOURS` | `false` | Blank display outside active hours |
| `--presence-port` | `BUSYBAR_PRESENCE_PORT` | none | TCP port for Home Assistant `POST /presence` webhooks |
| `--presence-secret` | `BUSYBAR_PRESENCE_SECRET` | none | Optional `X-Presence-Secret` / `Bearer` token for `/presence` |

## Home Assistant presence (zero HA credentials)

Start with `--presence-port 8765 --presence-secret <secret>`, then add a `rest_command` and automation in Home Assistant:

```yaml
# configuration.yaml
rest_command:
  busybar_presence:
    url: "http://<your-pc-ip>:8765/presence"
    method: POST
    headers:
      X-Presence-Secret: "<secret>"
    content_type: "application/json"
    payload: '{"state": "{{ state }}"}'
```

```yaml
# Automation: trigger on person.<you> state change
alias: Sync Home Presence to Vocab Dash BUSY Bar
triggers:
  - trigger: state
    entity_id: person.<you>
actions:
  - action: rest_command.busybar_presence
    data:
      state: "{{ states('person.<you>') }}"
```

## License

MIT — see [LICENSE](./LICENSE).

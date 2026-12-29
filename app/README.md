# Vocab Dash on the BUSY Bar itself

A JavaScript app that runs on the bar and needs only its Wi-Fi: no computer, no companion. It
looks and works like the [companion](../README.md): the words due for review, draining edge bars
to the next session, then a flashing reminder that gets louder until you review.

Both can be set up on one bar. While the bar is plugged into the computer the companion runs on,
the companion has the screen and this app keeps quiet under it; unplugged, the app has it. To have
the companion leave the bar alone while the app is open, turn on **Keep the companion off** in the
app's settings and open it again.

## Install

Needs firmware 1.3.1 or later and the bar on Wi-Fi. To build it: Rust, the Noto fonts the companion
needs, and Node 24 or 25 (26 doesn't work yet).

```bash
npm install
npm run letters        # draws src/animations and src/letters.json
npm run build          # dist/com.vocabdash.bar.tgz
npm run app:install    # over USB; or upload the .tgz in the bar's web page, Apps, Add app
```

Close the app on the bar before installing a new version: firmware 1.6.2 refuses to install over an
open one, and leaves the old one uninstalled.

1. In Vocab Dash, open Settings, BUSY Bar and make a device token (`vdu_...`).
2. Open the bar's web page (http://10.0.4.20 over USB), then Apps, Vocab Dash, Settings, and paste it.
3. On the bar, switch to Apps, choose Vocab Dash and press Start.

How often it reminds you, the size of a session, the hours and which words it shows are in Vocab
Dash's settings. The app's own settings are the token, sounds on or off, keeping the companion off, and
the server.

## Controls

| Control | What it does |
| --- | --- |
| Wheel | Next or previous word |
| Press the wheel | Word, reading, meaning |
| Hold the wheel | The countdown, until you let go; in a session, snooze 5 minutes (up to 3 times) |
| Start | Word, reading, meaning; or the next word, if Vocab Dash's settings say so |
| Hold Start | Word, reading, meaning; in a session, snooze |
| Back | Quit. It takes up to five seconds to end after the screen clears |

## How it differs from the companion

| | Companion | This app |
| --- | --- | --- |
| Progress as you review | At once | At once, or a second or two later when the bar was just connecting. With a server that can't hold a request (`/api/v1/busybar/wait`): a second or two in a session, and up to about 12 seconds for the first review outside one |
| Spoken words | Yes | No: the bar plays only raw sound, not the server's Ogg Opus |
| Korean and Chinese | In Noto | In the bar's pixel font |
| Hebrew, Hindi, Telugu, Klingon script | Yes | The meaning only: the bar's font has no letters for them |
| Quiet when you're away (Home Assistant) | Yes | No: an app can't be called from outside |
| Starting by itself | Holding Start on the Apps switcher | No: start it from Apps, again after leaving Apps or a restart |

## Development

Firmware 1.5.1 to 1.6.2 has a bug that shapes how the app talks to the server: closing an app from outside
(the switch, the web page) while it's reading a reply's body leaves the script engine dead, and the
bar shows "JS fatal error, restart device" until it's restarted. So the app doesn't use the server's
event stream, and reads a body only once it's all there (`body` in `src/main.ts`). Waiting for a reply's
headers is safe, so the server holds a request until something changes and answers in headers alone (`hold`).
The bar gives up on a request with no answer after 5 seconds, a second or two of which go on
connecting, so in a session two requests take turns. The firmware's
own source has a fix for streams that isn't in a release yet. The emulator doesn't show the bug;
test on a bar by opening the app and turning the switch away, many times over.

`src/logic.ts` decides what to show and has no device calls; `src/main.ts` talks to the bar and the
server. `npm test` and `npm run typecheck` check them. `npm run sounds` writes `src/sounds/` again.

The bar has no Noto fonts and an app can't draw its own pixels quickly, so `npm run letters` draws
each letter and banner with the companion's renderer (`../src/atlas.rs`) into the bar's animation
files, one still picture a section. `scripts/kanji.txt` is the kanji it draws. After a change to
`../src/render.rs`, draw them again.

The [emulator](https://github.com/busy-app/busybar-emulator) runs the bar's own firmware and starts
from source on Linux with `node --no-wasm-inlining --no-wasm-lazy-compilation packages/server/index.mjs`.
`cargo run --release --example atlas -- <out.json> <word>...` writes the companion's frames for
some words, to compare with its `/api/screen`.

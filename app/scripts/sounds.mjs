// Writes src/sounds/*.snd, and src/sounds.json, how long each is in milliseconds: raw 16-bit little-endian mono at 44.1 kHz, the bar's own format. The
// companion plays the same files (../src/audio.rs).
//
// The first two stages ask nicely. The last, once nobody has come for a while, is meant to be
// unbearable. The bar's speaker is small and its volume already at the top, so what makes it loud is what
// it plays: square waves, which carry the most a sample can, between 2 and 3.6 kHz, where the
// speaker and the ear are both at their best, for most of the time there is. What makes it hard to
// ignore is roughness (a tone cut 30 to 90 times a second, or two tones that beat) and change.
import { mkdirSync, rmSync, writeFileSync } from "node:fs";

const RATE = 44_100;
const TAU = 2 * Math.PI;
const out = new URL("../src/sounds/", import.meta.url);
const samples = (ms) => Math.floor((RATE * ms) / 1000);
const clamp = (v) => Math.max(-32768, Math.min(32767, Math.round(v * 32767)));

const rest = (ms) => new Array(samples(ms)).fill(0);

function bell(freq, ms, amp) {
  const n = samples(ms);
  return Array.from({ length: n }, (_, i) => {
    const t = (TAU * freq * i) / RATE;
    const at = i / n;
    const envelope = Math.min(1, i / samples(3)) * Math.exp(-4 * at) * (at > 0.88 ? (1 - at) / 0.12 : 1);
    return clamp((0.72 * Math.sin(t) + 0.2 * Math.sin(2 * t) + 0.08 * Math.sin(3 * t)) * envelope * amp);
  });
}

function tone(freq, ms) {
  const n = samples(ms);
  return Array.from({ length: n }, (_, i) => {
    const phase = (TAU * freq * (i + 1)) / RATE;
    const raw = Math.sin(phase) + 0.45 * Math.sin(3 * phase) + 0.25 * Math.sin(2 * phase);
    const edge = Math.min(1, i / samples(3), (n - i) / samples(3));
    return clamp((Math.tanh(2.2 * raw) / Math.tanh(2.2)) * edge * 0.92);
  });
}

/** Close to a square wave at the pitches `freqsAt` gives, and cut `rough` times a second. */
function buzz(ms, freqsAt, { rough = 0, amp = 0.99, drive = 9 } = {}) {
  const n = samples(ms);
  const phases = [];
  return Array.from({ length: n }, (_, i) => {
    const freqs = freqsAt(i / RATE, i / n);
    let sum = 0;
    freqs.forEach((f, k) => {
      phases[k] = (phases[k] || 0) + (TAU * f) / RATE;
      sum += Math.sin(phases[k]);
    });
    const gate = rough ? 0.5 + 0.5 * Math.tanh(6 * (Math.sin((TAU * rough * i) / RATE) + 0.45)) : 1;
    const edge = Math.min(1, i / samples(1.5), (n - i) / samples(1.5));
    return clamp(Math.tanh(drive * sum) * gate * edge * amp);
  });
}

const beep = (freq, ms, options) => buzz(ms, () => [freq], options);
const sweep = (a, b, ms, options) => buzz(ms, (_, at) => [a + (b - a) * at], options);

const pitches = (name, freqs, make) => freqs.map((f, i) => [`${name}${i}`, make(f)]);

// Single noises. The alarm strings them together at random (`phrase` in ../src/logic.ts), so it
// never plays the same thing twice.
const sounds = Object.fromEntries([
  ...pitches("bell", [587.33, 659.25, 783.99, 880, 987.77, 1174.66], (f) => bell(f, 200, 0.85)),
  ...pitches("chirp", [1760, 1975.53, 2217.46, 2349.32, 2637.02, 2959.96], (f) => tone(f, 85)),
  ...pitches("beep", [2200, 2450, 2650, 2850, 3050, 3250, 3450, 3600], (f) => beep(f, 90)),
  ...pitches("blip", [2300, 2800, 3400], (f) => beep(f, 45)),
  ...pitches("whoop", [[1700, 3000], [2000, 3300], [2300, 3600], [1700, 3600], [3500, 2000], [3100, 1700]], ([a, b]) => sweep(a, b, 300)),
  // Grating: cut dozens of times a second, wavering.
  ...pitches("buzz", [[2550, 40], [2800, 55], [3000, 70], [3200, 85]], ([f, rough]) => buzz(480, (t) => [f + 200 * Math.sin(TAU * 5 * t)], { rough })),
  // Two tones that beat against each other.
  ...pitches("clash", [[2450, 110], [2800, 140], [3100, 180]], ([f, apart]) => buzz(320, () => [f, f + apart])),
  ["done", [523.25, 659.25, 783.99, 1046.5].flatMap((f, i) => [...bell(f, i === 3 ? 260 : 95, 0.72), ...rest(18)])],
]);

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
const lengths = {};
for (const [name, sound] of Object.entries(sounds)) {
  // The bar wakes its amplifier first and plays a file to its end, so there's no silence around it.
  const pcm = Int16Array.from(sound);
  writeFileSync(new URL(`${name}.snd`, out), Buffer.from(pcm.buffer));
  lengths[name] = Math.round((pcm.length / RATE) * 1000);
}
writeFileSync(new URL("../src/sounds.json", import.meta.url), `${JSON.stringify(lengths, null, 2)}\n`);

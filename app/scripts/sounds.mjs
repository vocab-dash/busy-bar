// Writes src/sounds/*.snd: raw 16-bit little-endian mono at 44.1 kHz, the bar's own format.
// The recipes are the companion's (../src/audio.rs), so both sound the same.
import { mkdirSync, writeFileSync } from "node:fs";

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

function pulse(freqAt, ms, amp, drive) {
  const n = samples(ms);
  let phase = 0;
  return Array.from({ length: n }, (_, i) => {
    phase += (TAU * freqAt(i / RATE, i / n)) / RATE;
    const raw = Math.sin(phase) + 0.45 * Math.sin(3 * phase) + 0.25 * Math.sin(2 * phase);
    const edge = Math.min(1, i / samples(3), (n - i) / samples(3));
    return clamp((Math.tanh(drive * raw) / Math.tanh(drive)) * edge * amp);
  });
}

const tone = (f, ms, amp = 0.98, drive = 3.8) => pulse(() => f, ms, amp, drive);
const warble = (a, b, ms) => pulse((t) => a + (b - a) * (0.5 + 0.5 * Math.sin(TAU * 32 * t)), ms, 0.98, 3.8);
const sweep = (a, b, ms, drive = 3.6) => pulse((_, at) => a + (b - a) * at, ms, 0.98, drive);

const sounds = {
  ask: [bell(659.25, 120, 0.82), rest(30), bell(987.77, 230, 0.88)],
  impatient: [tone(1760, 85, 0.92, 2.2), rest(35), tone(2349.32, 85, 0.92, 2.2), rest(35), tone(2637.02, 85, 0.92, 2.2)],
  upset0: [sweep(1900, 3250, 175), rest(45), tone(2950, 75), rest(35), tone(3180, 95)],
  upset1: [tone(2600, 58), rest(26), tone(3150, 58), rest(42), tone(2300, 58), rest(26), tone(3380, 58), rest(42), tone(2820, 58)],
  upset2: [warble(2349.32, 3135.96, 120), rest(40), warble(2489.02, 3322.44, 120), rest(40), warble(2349.32, 3135.96, 120)],
  upset3: [sweep(3320, 1960, 130), rest(35), sweep(3200, 2050, 115), rest(55), tone(3420, 105)],
  upset4: [tone(2750, 65), rest(30), warble(2220, 3080, 165), rest(55), tone(3350, 60), rest(25), sweep(2150, 3420, 135, 3.8)],
  done: [523.25, 659.25, 783.99, 1046.5].flatMap((f, i) => [bell(f, i === 3 ? 260 : 95, 0.72), rest(18)]),
};

mkdirSync(out, { recursive: true });
for (const [name, parts] of Object.entries(sounds)) {
  // Silence at both ends wakes the amplifier and keeps the end from being cut.
  const pcm = Int16Array.from([rest(20), ...parts, rest(80)].flat());
  writeFileSync(new URL(`${name}.snd`, out), Buffer.from(pcm.buffer));
}

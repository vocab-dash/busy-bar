// The companion's screens (../../src/engine.rs and render.rs), with no device calls, so they run
// under `npm test`. Letters and banners are pictures its renderer drew: see ../../src/atlas.rs.

import lengths from "./sounds.json" with { type: "json" };
export type Mode = "ambient" | "nudging" | "celebrating";
export type View = "word" | "reading" | "meaning";

export interface Word {
  spelling: string;
  reading: string;
  meaning: string;
}

/** The parts of `GET /api/v1/busybar/state` the app uses. */
export interface State {
  mode: Mode;
  done: number;
  target: number;
  due: number;
  startedAt: number | null;
  nextAt: number | null;
  /** Seconds the whole countdown lasts, for the edge bars. */
  span: number;
  words: Word[];
  rotateSecs: number;
  enabled: boolean;
  snoozed: boolean;
  nextWordButton: boolean;
  accent: Rgb;
  /** Server time minus the bar's clock, in ms. */
  offset: number;
  /** When the server wrote it, to tell an older reply that arrives late. */
  at: number;
}

/** Where `atlas.rs` put each letter, and what's needed to place it. */
export interface Letters {
  words: string;
  latin: string;
  /** Top and bottom inked row of each letter, by style and size. */
  ink: { k: string[]; m: string[]; v: string[] };
  sizes: Record<string, { w: number[]; ink: string }>;
}

export type Rgb = [number, number, number];
export type Element = { id: string; type: string; [key: string]: unknown };

export interface Screen {
  elements: Element[];
  led: string;
}

export const SNOOZE_MINS = 5;
export const MAX_SNOOZES = 3;
/** A session left half done this long gets a reminder, and is let go after the second. */
export const STALL_MS = 120_000;
export const STALL_GIVE_UP_MS = 420_000;
export const CELEBRATE_MS = 6_000;
export const FLASH_MS = 750;
/** How slowly the light flashes right after a review. Left on longer, it blinks once a second itself. */
export const FLASH_REVIEWED_MS = 1_000;

const WHITE: Rgb = [255, 247, 237];
const CYAN: Rgb = [103, 232, 249];
const BLACK = "#000000FF";
const AMBER = "#F59E0BFF";
const GOLD = "#FCD34DFF";
const RED = "#FF1800FF";
const ORANGE_RED = "#FF5500FF";
const EMERALD = "#10B981FF";
/** Sessions up to this size have drawn banners (`MAX_TARGET` in atlas.rs). */
const MAX_TARGET = 30;

const ACCENTS: Record<string, Rgb> = {
  ja: [129, 140, 248], he: [245, 158, 11], es: [20, 184, 166], fr: [167, 139, 250],
  ko: [251, 113, 133], zh: [250, 204, 21], te: [52, 211, 153], hi: [56, 189, 248],
  ase: [96, 165, 250], tlh: [249, 115, 22],
};

/** The server's timestamps have up to 9 decimals; the bar's Date reads 3. */
export function parseTime(value: unknown): number | null {
  if (typeof value !== "string") return null;
  const ms = Date.parse(value.replace(/(\.\d{3})\d+/, "$1"));
  return isNaN(ms) ? null : ms;
}

const num = (value: unknown, fallback: number) => (typeof value === "number" ? value : fallback);

/** Keeps only what the app shows, so the rest of the reply can be freed. An event has no words, so
 * those stay as they were. */
export function parseState(raw: any, now: number, words: Word[] = []): State {
  const nudge = raw.nudge || {};
  const config = raw.config || {};
  const serverTime = parseTime(raw.server_time);
  return {
    mode: raw.mode === "nudging" || raw.mode === "celebrating" ? raw.mode : "ambient",
    done: num(nudge.done, 0),
    target: Math.max(1, num(nudge.target, 1)),
    due: num(nudge.due_count, 0),
    startedAt: parseTime(nudge.started_at),
    nextAt: config.nudge_enabled === false ? null : parseTime(nudge.next_nudge_at),
    span: 60 * (nudge.snoozed_until ? SNOOZE_MINS : Math.max(1, num(config.nudge_every_mins, 90))),
    words: !raw.words ? words : raw.words.map((w: any) => ({
      spelling: String(w.spelling || "").trim(),
      reading: String(w.reading || "").trim(),
      meaning: String(w.meaning || "").trim(),
    })),
    rotateSecs: Math.max(5, num(config.rotate_secs, 30)),
    enabled: config.enabled !== false,
    snoozed: !!nudge.snoozed_until,
    nextWordButton: config.button_action === "next_word",
    accent: ACCENTS[config.language] || ACCENTS.ja,
    offset: serverTime === null ? 0 : serverTime - now,
    at: serverTime === null ? now : serverTime,
  };
}

function hex([r, g, b]: Rgb): string {
  const two = (n: number) => (n < 15.5 ? "0" : "") + Math.round(n).toString(16).toUpperCase();
  return `#${two(r)}${two(g)}${two(b)}FF`;
}

const mix = (a: Rgb, b: Rgb, t: number): Rgb => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];

/** Green with all the time left, yellow at half, red at the end. */
export function countdownColor(fraction: number): Rgb {
  const f = Math.min(1, Math.max(0, fraction));
  return f >= 0.5 ? mix([255, 208, 0], [0, 230, 64], (f - 0.5) * 2) : mix([255, 24, 0], [255, 208, 0], f * 2);
}

/** 0 asking, 1 impatient, 2 upset. */
export type Mood = 0 | 1 | 2;

export function moodAfter(ms: number): Mood {
  return ms >= PATIENCE_MS ? 2 : ms >= 30_000 ? 1 : 0;
}

/** A noise of the alarm and the silence after it, in milliseconds. */
export interface Note { name: string; rest: number }

/** How long a sound takes. The bar ends one on a boundary of its buffer. */
export const soundMs = (name: string): number => lengths[name as keyof typeof lengths] + 50;

/** The next few noises of the alarm: which, how many, how far apart and how long until the next few
 * are all random. The companion's alarm.rs does the same. */
export function phrase(mood: Mood, random: () => number = Math.random): Note[] {
  const between = (a: number, b: number) => a + (b - a) * random();
  const kinds = mood === 0 ? ["bell"] : mood === 1 ? ["chirp"]
    // Upset: now and then a volley of beeps, or else anything.
    : random() < 0.35 ? ["beep", "blip"] : ["beep", "blip", "whoop", "buzz", "clash"];
  const names = Object.keys(lengths).filter((name) => kinds.some((kind) => name.indexOf(kind) === 0));
  const count = Math.floor(mood === 0 ? between(2, 4) : mood === 1 ? between(2, 6) : between(1, 10));
  const notes: Note[] = [];
  let last = "";
  for (let i = 0; i < count; i++) {
    const others = names.filter((name) => name !== last);
    last = others[Math.floor(random() * others.length)];
    notes.push({ name: last, rest: mood === 2 ? between(0, 130) : between(20, 90) });
  }
  // Upset, it mostly goes on at once, and now and then seems to be over.
  notes[count - 1].rest = mood === 0 ? between(7_000, 12_500) : mood === 1 ? between(3_500, 7_500)
    : random() < 0.8 ? between(60, 600) : between(1_200, 3_500);
  return notes;
}

/** How long the reminder asks before it is upset. */
export const PATIENCE_MS = 90_000;
/** Half of the shortest flash: faster than three a second can cause seizures. */
const FASTEST_MS = 170;

/** How long the light stays on, and then off, with `left` (1 to 0) of the time left: from `slowest`
 * it gets faster and faster. */
export function flashMs(left: number, slowest: number): number {
  return Math.round(FASTEST_MS * Math.pow(slowest / FASTEST_MS, Math.min(1, Math.max(0, left))));
}

function box(id: string, x: number, y: number, width: number, height: number, color: string, z: number): Element {
  return {
    id, type: "rectangle", x, y, width, height, z_index: z, align: "top_left",
    radius: 0, fill: "solid", fill_colors: [color], border_width: 0,
  };
}

/** A still from an animation file: played once, so it is read once. */
function picture(id: string, file: string, section: string, x: number, y: number, z: number): Element {
  return {
    id, type: "animation", path: `animations/${file}.anim`, section, loop: false,
    x, y, z_index: z, align: "top_left",
  };
}

/** `y` counts from the font's line box, which has empty rows above and below the letters. */
function text(id: string, value: string, font: string, color: string, x: number, y: number, align: string): Element {
  return { id, type: "text", text: value, font, color, x, y, align, z_index: 5 };
}

const scrolling = (id: string, value: string, color: string, y = 8): Element => ({
  ...text(id, value, "global", color, 3, y, "mid_left"), width: 66, scroll_rate: 780,
  // Time to read the start, each time round.
  scroll_start_delay: 2000, scroll_repeat_delay: 2000,
});

/** The bar starts a picture again only when its file changes. For another picture of the same file,
 * the path is spelled another way. */
function respell(element: Element, shown: Element | undefined) {
  if (element.type !== "animation" || !shown || shown.type !== "animation") return;
  const before = String(shown.path);
  const doubled = before.indexOf("//") >= 0;
  if (before.replace("//", "/") !== element.path) return;
  if ((shown.section === element.section) === doubled) element.path = String(element.path).replace("/", "//");
}

const samePicture = (a: Element | undefined, b: Element) =>
  !!a && a.type === b.type && String(a.path).replace("//", "/") === b.path && a.section === b.section;

/** Gives each picture one of two places, `id.a` and `id.b`. The bar shows white until it has read a
 * picture, so a new one is read off the screen (`loading`, to send first) in the place that isn't on
 * it, and then takes over from the old one. `shownAs` is what the bar has by id. */
export function place(elements: Element[], shownAs: (id: string) => Element | undefined): { elements: Element[]; loading: Element[] } {
  const loading: Element[] = [];
  const placed = elements.map((element) => {
    if (element.type !== "animation") return element;
    const places = [`${element.id}.a`, `${element.id}.b`];
    const has = places.filter((id) => samePicture(shownAs(id), element))[0];
    if (has) return { ...element, id: has, path: shownAs(has)!.path };
    const free = places.filter((id) => !shownAs(id) || shownAs(id)!.y === OFF_Y)[0];
    const next = { ...element, id: free };
    respell(next, shownAs(free));
    loading.push(hide(next));
    return next;
  });
  return { elements: placed, loading };
}

/** Below the screen. */
const OFF_Y = 200;

/** Off the screen: taking an element away and drawing the rest are two requests, and would blink. */
export function hide(element: Element): Element {
  return { ...element, y: OFF_Y };
}

// ---------- Edge bars ----------

export function remaining(state: State, now: number): number | null {
  if (state.nextAt === null) return null;
  const left = Math.floor((state.nextAt - state.offset - now) / 1000);
  return left > 0 ? left : null;
}

/** One-pixel bars on both sides that drain, the top light dimming on its way out. */
function edgeBars(state: State, now: number): Element[] {
  const left = remaining(state, now);
  if (left === null) return [];
  const exact = Math.min(1, left / state.span) * 16;
  const full = Math.floor(exact);
  // Colored by the step, not the second, so they are redrawn only as they shrink.
  const color = countdownColor(Math.ceil(exact) / 16);
  const level = Math.max(Math.round(Math.pow(exact - full, 1.8) * 8) / 8, full === 0 ? 0.25 : 0);
  const out: Element[] = [];
  for (const [side, x] of [["l", 0], ["r", 71]] as [string, number][]) {
    out.push(box(`track${side}`, x, 0, 1, 16, "#141418FF", 6));
    if (full > 0) out.push(box(`bar${side}`, x, 16 - full, 1, full, hex(color), 7));
    if (full < 16 && level > 0) out.push(box(`tip${side}`, x, 15 - full, 1, 1, hex(mix([0, 0, 0], color, level)), 7));
  }
  return out;
}

// ---------- Letters ----------

const RINGED = /[ぱぴぷぺぽパピプペポ]/;
const VOICED = /[がぎぐげござじずぜぞだぢづでどばびぶべぼぱぴぷぺぽゔガギグゲゴザジズゼゾダヂヅデドバビブベボパピプペポヴ]/;
const KANJI = /[\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF]/;
const PER_FILE = 128;

/** Rows to move the letters by so what is inked sits in the middle. */
function centered(top: number, bottom: number, lower: boolean): number {
  if (top > bottom) return 0;
  const room = 16 - (bottom - top + 1);
  return Math.min(room, Math.floor(room / 2) + (lower && bottom - top + 1 <= 13 ? 1 : 0)) - top;
}

/** A Japanese word in the companion's letters, or null if it has one that wasn't drawn or won't fit. */
function squareWord(value: string, view: View, letters: Letters): Element[] | null {
  const n = value.length;
  const voiced = VOICED.test(value);
  const style = KANJI.test(value) ? "k" : voiced ? "v" : "m";
  // The companion's sizes for up to five letters. It shrinks longer words until they fit, too small
  // to read, so those are left to the bar's pixel font.
  const sizes = voiced ? [14, 13] : [15, 13];
  const fit = voiced ? 66 : 68;
  let size = 0;
  // Kanji are drawn in the white of words alone.
  if (style === "k" && view !== "word") return null;
  for (const s of sizes) if (size === 0 && n * s <= fit - 1) size = s;
  if (n === 0 || size === 0) return null;
  const start = 2 + (fit - n * size) / 2;
  const cell = size === 15 ? (start % 1 === 0 ? 0 : 1) : size === 14 ? 2 : 3;

  let top = 15;
  let bottom = 0;
  const at: number[] = [];
  const ink = letters.ink[style][cell];
  for (let i = 0; i < n; i++) {
    const index = letters.words.indexOf(value.charAt(i));
    if (index < 0 || (style !== "k" && index * 2 >= ink.length)) return null;
    at.push(index);
    if (style === "k") {
      const packed = ink.charCodeAt(index) - 48;
      top = Math.min(top, packed >> 3);
      bottom = Math.max(bottom, 8 + (packed & 7));
    } else {
      top = Math.min(top, parseInt(ink.charAt(index * 2), 16));
      bottom = Math.max(bottom, parseInt(ink.charAt(index * 2 + 1), 16));
    }
  }
  const y = centered(top, bottom, voiced);
  const x = Math.floor(start);
  const out = [box("ink", x, 0, n * size, 16, hex(view === "reading" ? CYAN : WHITE), 1)];
  at.forEach((index, i) => {
    out.push(picture(`c${i}`, `${style}${cell}_${Math.floor(index / PER_FILE)}`, String(index % PER_FILE), x + i * size, y, 2));
  });
  // The rows the letters were moved from.
  if (y > 0) out.push(box("edge", x, 0, n * size, y, BLACK, 3));
  if (y < 0) out.push(box("edge", x, 16 + y, n * size, -y, BLACK, 3));
  // Dots and rings, by the companion's rules (stamp_kana_marks): against the next letter's edge,
  // a little further right on the letters that leave room.
  for (let i = 0; i < n; i++) {
    const letter = value.charAt(i);
    if (!VOICED.test(letter)) continue;
    const ring = RINGED.test(letter);
    const width = ring ? 3 : 4;
    const reach = /[べぺベペ]/.test(letter) ? 2 : /[ぶぷブプ]/.test(letter) ? 1 : 0;
    const limit = i + 1 < n ? Math.floor(start + (i + 1) * size) : 70;
    const right = Math.max(Math.min(Math.round(start + (i + 1) * size) + reach, limit), Math.floor(start + i * size) + width);
    out.push(picture(`m${i}`, "marks", `${view}_${ring ? "ring" : "dots"}`, right - 8, 0, 4));
  }
  return out;
}

/** The same for Latin letters, which have widths of their own and start on quarter pixels. */
function latinWord(value: string, color: Rgb, letters: Letters): Element[] | null {
  const at: number[] = [];
  for (let i = 0; i < value.length; i++) {
    const index = letters.latin.indexOf(value.charAt(i));
    if (index < 0) return null;
    at.push(index);
  }
  if (at.length === 0) return null;
  for (const size of [13, 12, 11, 10, 9]) {
    const set = letters.sizes[size];
    const width = at.reduce((sum, i) => sum + set.w[i], 0);
    // The smallest may run a pixel over.
    if (width > (size === 9 ? 69 : 67)) continue;
    let x = 2 + Math.max(0, (68 - width) / 2);
    let top = 15;
    let bottom = 0;
    const out: Element[] = [];
    const cells: [number, number, number][] = [];
    for (const index of at) {
      const quarter = Math.floor(x * 4 + 0.5) / 4;
      const from = Math.floor(quarter);
      if (letters.latin.charAt(index) !== " ") {
        top = Math.min(top, parseInt(set.ink.charAt(index * 2), 16));
        bottom = Math.max(bottom, parseInt(set.ink.charAt(index * 2 + 1), 16));
      }
      cells.push([index, from, (quarter - from) * 4]);
      x += set.w[index];
    }
    const y = centered(top, bottom, false);
    cells.forEach(([index, from, quarter], i) => out.push(picture(`c${i}`, `l${size}_${quarter}`, String(index), from, y, 2)));
    const first = cells[0][1];
    const [last, from, quarter] = cells[cells.length - 1];
    out.push(box("ink", first, 0, from + Math.round(quarter / 4 + set.w[last]) - first, 16, hex(color), 1));
    if (y > 0) out.push(box("edge", 2, 0, 68, y, BLACK, 3));
    if (y < 0) out.push(box("edge", 2, 16 + y, 68, -y, BLACK, 3));
    return out;
  }
  return null;
}

/** Hebrew, Devanagari, Telugu and pIqaD: scripts the bar's own font has no letters for. */
export function drawable(value: string): boolean {
  return value !== "" && !/[\u0590-\u05FF\u0900-\u097F\u0C00-\u0C7F\uE000-\uF8FF]/.test(value);
}

/** Plain punctuation, for the scrolling font. */
export function plain(value: string): string {
  return value
    .replace(/[\u2018\u2019]/g, "'")
    .replace(/[\u201C\u201D]/g, '"')
    .replace(/[\u2013\u2014]/g, "-")
    .replace(/\u2026/g, "...");
}

// ---------- Screens ----------

export function wordScreen(state: State, word: Word, view: View, letters: Letters, now: number): Screen {
  let value = view === "reading" ? word.reading : view === "meaning" ? word.meaning : word.spelling;
  if (value === "") value = word.spelling;
  if (!drawable(value)) {
    value = word.meaning || "?";
    view = "meaning";
  }
  const elements = edgeBars(state, now);
  const color = view === "word" ? WHITE : view === "reading" ? CYAN : state.accent;
  if (view === "meaning") {
    value = plain(value);
    const drawn = value.length > 10 ? null : latinWord(value, color, letters);
    elements.push(...(drawn || [scrolling("scroll", `${value}   --   `, hex(color))]));
  } else {
    const drawn = squareWord(value, view, letters) || latinWord(value, color, letters);
    // Longer words, and letters that weren't drawn: the bar's own font has most, 11 pixels wide.
    const wide = value.length * 11 > 66;
    elements.push(...(drawn || [wide
      ? scrolling("scroll", `${value}   `, hex(color))
      : text("plain", value, "global", hex(color), 36, 8, "center")]));
  }
  return { elements, led: BLACK };
}

export function caughtUpScreen(state: State, letters: Letters, now: number): Screen {
  const value = "ALL CAUGHT UP";
  const drawn = latinWord(value, state.accent, letters);
  return {
    elements: [...edgeBars(state, now), ...(drawn || [scrolling("scroll", value, hex(state.accent))])],
    led: BLACK,
  };
}

const DIGITS: Record<string, number[]> = {
  "0": [14, 17, 17, 17, 17, 17, 17, 17, 14], "1": [4, 12, 4, 4, 4, 4, 4, 4, 14],
  "2": [14, 17, 1, 1, 6, 8, 16, 16, 31], "3": [14, 17, 1, 1, 6, 1, 1, 17, 14],
  "4": [2, 6, 10, 18, 31, 2, 2, 2, 2], "5": [31, 16, 16, 30, 1, 1, 1, 17, 14],
  "6": [14, 17, 16, 30, 17, 17, 17, 17, 14], "7": [31, 1, 2, 2, 4, 4, 8, 8, 8],
  "8": [14, 17, 17, 17, 14, 17, 17, 17, 14], "9": [14, 17, 17, 17, 15, 1, 1, 17, 14],
  h: [16, 16, 16, 30, 17, 17, 17, 17, 17], ":": [0, 0, 3, 3, 0, 3, 3, 0, 0],
};

/** `MM:SS`, or `XhMM` from an hour up. */
export function clock(seconds: number): string {
  const two = (n: number) => (n < 10 ? "0" : "") + n;
  const minutes = Math.floor(seconds / 60);
  return seconds >= 3600 ? `${Math.floor(minutes / 60)}h${two(minutes % 60)}` : `${two(minutes)}:${two(seconds % 60)}`;
}

export function countdownScreen(state: State, now: number): Screen | null {
  const left = remaining(state, now);
  if (left === null) return null;
  const chars = clock(left).split("");
  const rows: string[] = [];
  for (let y = 0; y < 9; y++) {
    rows.push(chars.map((c) => {
      let row = "";
      for (let bit = c === ":" ? 1 : 4; bit >= 0; bit--) row += (DIGITS[c][y] >> bit) & 1 ? "#" : ".";
      return row;
    }).join(".."));
  }
  const width = rows[0].length;
  const color = hex(countdownColor(Math.min(1, left / state.span))).slice(0, 7);
  return {
    elements: [...edgeBars(state, now), {
      id: "clock", type: "xpmbitmap", x: 2 + Math.floor((68 - width) / 2), y: 3, z_index: 5, align: "top_left",
      data: `! XPM2\n${width} 9 2 1\n. c none\n# c ${color}\n${rows.join("\n")}`,
    }],
    led: BLACK,
  };
}

function banner(state: State, section: string, fallback: string, back: string, ink: string): Element[] {
  if (state.target <= MAX_TARGET && state.done <= state.target) return [picture("banner", `b${state.target}`, section, 0, 0, 1)];
  return [box("ground", 0, 0, 72, 16, back, 1), text("label", fallback, "bold", ink, 36, 7, "center")];
}

function progressBar(state: State, track: string, fill: string): Element[] {
  const width = Math.max(2, Math.floor((72 * Math.min(state.done, state.target)) / state.target));
  return [box("track", 0, 13, 72, 3, track, 3), box("fill", 0, 13, width, 3, fill, 4)];
}

export function reviewScreen(state: State, bright: boolean): Screen {
  return {
    elements: banner(state, `review${bright ? 1 : 0}`, `REVIEW 0/${state.target}`, bright ? AMBER : BLACK, bright ? BLACK : GOLD),
    led: bright ? GOLD : AMBER,
  };
}

export function finishScreen(state: State, bright: boolean): Screen {
  const label = `FINISH ${state.done}/${state.target}`;
  return {
    elements: [
      ...banner(state, `finish${state.done}_${bright ? 1 : 0}`, label, bright ? RED : BLACK, bright ? BLACK : RED),
      ...progressBar(state, "#450A0AFF", bright ? BLACK : RED),
    ],
    led: bright ? RED : ORANGE_RED,
  };
}

export function progressScreen(state: State, bright = true): Screen {
  const [r, g, b] = state.accent;
  const track: Rgb = [Math.floor(r / 4), Math.floor(g / 4), Math.floor(b / 4)];
  return {
    elements: [
      ...banner(state, `at${state.done}`, `${state.done}/${state.target}`, BLACK, hex(WHITE)),
      ...progressBar(state, hex(track), hex(state.accent)),
    ],
    led: bright ? hex(state.accent) : BLACK,
  };
}

export function doneScreen(state: State): Screen {
  const all = { ...state, done: state.target };
  return { elements: banner(all, "done", `DONE ${state.target}/${state.target}`, EMERALD, BLACK), led: EMERALD };
}

/** What a hold did: which snooze it was, or that there are no more. */
export function snoozeScreen(count: number): Screen {
  const section = count > MAX_SNOOZES ? 3 : count - 1;
  return { elements: [picture("banner", "notice", String(section), 0, 0, 1)], led: BLACK };
}

/** For setup and trouble, which the companion says in its log instead. */
export function messageScreen(message: string): Screen {
  return { elements: [scrolling("scroll", `${message}   --   `, GOLD)], led: BLACK };
}

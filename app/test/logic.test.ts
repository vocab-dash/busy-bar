import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import {
  caughtUpScreen, clock, countdownScreen, doneScreen, drawable, finishScreen, flashMs, messageScreen, moodAfter,
  parseState, parseTime, phrase, place, progressScreen, reviewScreen, snoozeScreen, soundMs, wordScreen, type Letters, type Screen, type View,
} from "../src/logic.ts";

const letters: Letters = JSON.parse(readFileSync(new URL("../src/letters.json", import.meta.url), "utf8"));
const NOW = Date.parse("2026-12-24T20:00:00Z");
const raw = (over: any = {}) => ({
  mode: "ambient",
  server_time: "2026-12-24T20:00:10.123456789Z",
  nudge: { target: 5, done: 0, due_count: 31, next_nudge_at: "2026-12-24T20:15:10.123456Z", ...over.nudge },
  config: { language: "ja", nudge_every_mins: 30, rotate_secs: 30, enabled: true, nudge_enabled: true, ...over.config },
  words: [{ spelling: "勉強", reading: "べんきょう", meaning: "study" }],
});
const state = parseState(raw(), NOW);
const show = (spelling: string, view: View = "word", meaning = "study"): Screen =>
  wordScreen(state, { spelling, reading: spelling, meaning }, view, letters, NOW);
const pictures = (s: Screen) => s.elements.filter((e) => e.type === "animation").length;

test("timestamps of any precision", () => {
  assert.equal(parseTime("2026-12-24T20:00:00.123456789Z"), NOW + 123);
  assert.equal(parseTime("2026-12-24T20:00:00Z"), NOW);
  assert.equal(parseTime(null), null);
});

test("the countdown runs on the bar's clock", () => {
  assert.equal(state.offset, 10_123);
  assert.equal(show("勉強").elements.find((e) => e.id === "barl")?.height, 8);
  assert.ok(countdownScreen(state, NOW));
  assert.deepEqual([59, 900, 3600, 5400].map(clock), ["00:59", "15:00", "1h00", "1h30"]);
});

test("an event keeps the words", () => {
  const { words, ...event } = raw({ nudge: { done: 3 } });
  const next = parseState(event, NOW, state.words);
  assert.deepEqual(next.words, state.words);
  assert.equal(next.done, 3);
  assert.equal(words.length, 1);
});

test("a new picture is read off the screen, then takes over from the old one", () => {
  // What the bar would have: what is sent, the rest moved off the screen.
  const bar: Record<string, any> = {};
  const show = (...pictures: [string, string][]) => {
    const { elements, loading } = place(pictures.map(([path, section]) =>
      ({ id: "x", type: "animation", path, section, y: 2 })), (id) => bar[id]);
    for (const e of loading) {
      assert.ok(e.y === 200 && (!bar[e.id] || bar[e.id].y === 200), "never over what is on the screen");
      // The bar reads a file again only when its path changes.
      assert.ok(!bar[e.id] || bar[e.id].path !== e.path);
    }
    for (const id in bar) bar[id] = { ...bar[id], y: 200 };
    for (const e of elements) bar[e.id] = e;
    const on = Object.values(bar).filter((e) => e.y === 2);
    assert.deepEqual(on.map((e) => [e.path.replace("//", "/"), e.section]), pictures);
    return loading.length;
  };
  assert.equal(show(["a/x.anim", "1"]), 1);
  assert.equal(show(["a/x.anim", "1"]), 0);
  assert.equal(show(["a/x.anim", "2"]), 1);
  assert.equal(show(["a/x.anim", "1"]), 0, "both of a flashing pair stay read");
  assert.equal(show(["a/x.anim", "3"]), 1);
  assert.equal(show(["a/x.anim", "4"]), 1);
  assert.equal(show(["a/y.anim", "4"]), 1);
});

test("no countdown with reminders off", () => {
  const off = parseState(raw({ config: { nudge_enabled: false } }), NOW);
  assert.equal(countdownScreen(off, NOW), null);
  assert.ok(!wordScreen(off, off.words[0], "word", letters, NOW).elements.some((e) => e.id === "barl"));
});

test("it gets upset by degrees", () => {
  assert.deepEqual([0, 29_999, 30_000, 89_999, 90_000].map(moodAfter), [0, 0, 1, 1, 2]);
  const heard = new Set<string>();
  for (const [mood, kinds] of [[0, /^bell/], [1, /^chirp/], [2, /^(beep|blip|whoop|buzz|clash)/]] as const) {
    const waits: number[] = [];
    for (let i = 0; i < 300; i++) {
      const notes = phrase(mood);
      assert.ok(notes.length > 0 && notes.every((n) => kinds.test(n.name) && soundMs(n.name) > 50));
      assert.ok(notes.every((n, j) => j === 0 || n.name !== notes[j - 1].name));
      waits.push(notes[notes.length - 1].rest);
      if (mood === 2) heard.add(notes.map((n) => n.name).join());
    }
    // An upset alarm hardly pauses.
    waits.sort((a, b) => a - b);
    assert.ok(mood === 2 ? waits[150] < 700 : waits[0] > 3_000);
  }
  assert.ok(heard.size > 150);
  // The bar's own blink takes half a second to go dark, too long for the fast ones.
  for (const screen of [reviewScreen, finishScreen, progressScreen]) {
    const s = parseState(raw({ nudge: { done: 1 } }), NOW);
    assert.equal(screen(s, false).led, "#000000FF");
    assert.notEqual(screen(s, true).led, "#000000FF");
  }
  // The less time is left the faster, up to three flashes a second.
  const flashes = [1, 0.75, 0.5, 0.25, 0, -1].map((left) => flashMs(left, 750));
  assert.deepEqual([flashes[0], flashes[4], flashes[5]], [750, 170, 170]);
  assert.ok(flashes.slice(1, 5).every((ms, i) => ms < flashes[i]));
});

test("words use the drawn letters, and others the bar's font", () => {
  // Five letters, and the dots of ず.
  assert.equal(pictures(show("恥ずかしい")), 6);
  // Longer ones are still up to the screen's width, then scroll.
  const long = (word: string) => show(word).elements.find((e) => e.type === "text");
  assert.equal(long("飛行機雲六字")?.scroll_rate, undefined);
  assert.ok(long("気になさらないで")?.scroll_rate);
  assert.equal(pictures(show("한국어")), 0);
  assert.equal(pictures(show("niño")), 4);
  assert.equal(pictures(show("x", "meaning", "study")), 5);
  assert.equal(pictures(show("x", "meaning", "study; work")), 0);
});

test("scripts the bar can't draw show the meaning", () => {
  assert.ok(!drawable("שלום") && !drawable("हिन्दी") && !drawable("తెలుగు"));
  assert.equal(pictures(show("שלום", "word", "peace")), 5);
});

test("every element is one the bar's API takes", () => {
  const some = parseState(raw({ nudge: { done: 2 } }), NOW);
  const many = parseState(raw({ nudge: { done: 40, target: 100 } }), NOW);
  const screens = [
    show("勉強"), show("ペット", "reading"), show("x", "meaning", "to go"), show("x", "meaning", "a much longer one"),
    countdownScreen(state, NOW)!, caughtUpScreen(state, letters, NOW), messageScreen("Add your token"), snoozeScreen(1), snoozeScreen(4),
    ...[some, many].flatMap((s) => [progressScreen(s), doneScreen(s), reviewScreen(s, true), finishScreen(s, false)]),
  ];
  for (const { elements, led } of screens) {
    assert.match(led, /^#[0-9A-F]{8}$/);
    assert.equal(new Set(elements.map((e) => e.id)).size, elements.length);
    for (const e of elements) {
      for (const c of [e.color, ...((e.fill_colors as string[]) || [])]) if (c) assert.match(String(c), /^#[0-9A-F]{8}$/);
      for (const v of [e.x, e.y, e.width, e.height]) if (v !== undefined) assert.ok(Number.isInteger(v), JSON.stringify(e));
    }
  }
});

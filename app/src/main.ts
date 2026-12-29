// Vocab Dash on the BUSY Bar itself: it asks the server for the account's state over Wi-Fi and
// draws it through the bar's own API. The server owns the schedule; logic.ts has the screens.
import manifest from "./appmeta/manifest.json";
import letters from "./letters.json";
import {
  caughtUpScreen, CELEBRATE_MS, countdownScreen, doneScreen, edgeBars, finishScreen, FLASH_MS, FLASH_REVIEWED_MS, flashMs, hide,
  MAX_SNOOZES, messageScreen, moodAfter, parseState, PATIENCE_MS, phrase, progressScreen, remaining, reviewScreen, SNOOZE_MINS, snoozeScreen, soundMs, staged,
  STALL_GIVE_UP_MS, STALL_MS, wordScreen, type Element, type Note, type Screen, type Staged, type State, type View, type Word,
} from "./logic.ts";

const APP = manifest.id;
const BAR = `http://${__BUSY_ADDR__}/api`;
/** From one reply to the next request; a request itself takes the bar a second or so. */
const POLL_MS = 10_000;
/** In a session, and for a while after anything changes: one request after another. */
const POLL_LIVELY_MS = 250;
/** Each request to the server keeps the bar busy, and the flashing uneven. */
const POLL_ALARM_MS = 1_000;
const LIVELY_MS = 120_000;
/** While the server tells of changes itself (`hold`), only the words are asked for. */
const POLL_WORDS_MS = 60_000;
/** After a change, for the words to catch up with it. */
const WORDS_AFTER_MS = 5_000;
/** The bar drops a request that has no answer 5 seconds after it was made, connecting included. */
const ANSWER_MS = 4_300;
const HOLD_MIN_MS = 1_000;
const HOLD_MAX_MS = 3_500;
/** From a reply's headers until its body is surely in. See `body`. */
const BODY_MS = 200;
/** For the bar to read pictures just sent, off the screen. */
const READ_MS = 50;
const CHECK_MS = 2_000;
const NOTICE_MS = 1_500;

let token = "";
let server = "";
let sound = true;

let state: State | null = null;
let problem: string | null = "Connecting to Vocab Dash";
let connected = false;
let failures = 0;
let nextPoll = 0;
let nextPower = 0;
let polling = false;
/** Until when reviews are likely, so the server is asked often. */
let livelyUntil = 0;
/** Whether the server can hold a request until something changes; an older one answers 404. */
let holds = true;
/** Requests it is holding, when the last was made, and how many have failed in a row. */
let held = 0;
let heldAt = 0;
let holdFailures = 0;
let holdAfter = 0;
/** Which state this has, in the server's words. */
let tag = "";
/** How long connecting takes, most of it spent on encryption. */
let connecting = 1_800;
/** Snooze pressed while a request was out; it goes next. */
let snoozeWaiting = false;
let dueAsked: number | null = null;

let wordIndex = 0;
let wordSince = 0;
let view: View = "word";
/** While the wheel is held. */
let peeking = false;
let bright = true;

let progressAt = 0;
let celebrateUntil = 0;
let snoozes = 0;
/** What the alarm plays next, and the timer that will. */
let notes: Note[] = [];
let singing: ReturnType<typeof setTimeout> | undefined;
let flashing = false;
let hushed: Promise<void> = Promise.resolve();

let stopped = false;
let drawing = false;
/** Something to draw came up while a draw was out. */
let redrawNeeded = false;
let drawnAt = 0;
/** The companion draws at 60, over this. Unplugged from it, what it left is drawn over in turn. */
let priority = 50;
/** Set to keep the screen from the companion too, which then leaves the bar to this. */
let stayOn = false;
/** Something else has the screen: the companion, most likely. This keeps quiet until it's gone. */
let covered = false;
let notice: { count: number; until: number } | null = null;
/** Something the screen can show. Working out what it's made of takes the bar's script engine most of
 * 50 ms, so `make` runs once, and `key` tells whether a stage already has it. */
interface Scene { key: string; make: () => Screen }

/** The bar holds several scenes at once, one on the screen and the rest below it with their pictures
 * read, so that going to one of them is a single request put together from ready strings. */
interface Stage extends Staged { id: string; key: string; led: string; bars: boolean; used: number; readAt: number }
const emptyStage = (id: string): Stage =>
  ({ id, key: "", on: "", off: "", files: {}, led: "", bars: false, used: 0, readAt: 0 });
/** For the word shown, three the wheel may bring, its other view and the count a review brings; or a
 * session's two flashes, the next count's two and a snooze. */
const STAGES = ["a.", "b.", "c.", "d.", "e.", "f.", "g."];
let stages = STAGES.map(emptyStage);
let onScreen: Stage | null = null;
/** A request failed or was refused, so what the bar has isn't known. */
let unsure = false;
let uses = 0;
/** The draining bars as the bar has them, by id. */
let bars: Record<string, { sent: string; element: Element }> = {};
let barsAt = 0;
/** Which way the wheel last turned. */
let turning = 1;

/** The back screen stays dark. */
const BACK = JSON.stringify({
  id: "back", type: "rectangle", display: "back", x: 0, y: 0, width: 160, height: 80, align: "top_left",
  radius: 0, fill: "solid", fill_colors: ["#000000FF"], border_width: 0,
});

const report = (what: string, err: unknown) =>
  console.error(`${APP}: ${what}: ${err instanceof Error ? err.message : String(err)}`);

/**
 * Reads a reply once all of it has come. Firmware up to 1.6.2 stops every app until the bar is restarted
 * ("JS fatal error") if one is closed from outside, by the switch or the web page, while a read is
 * waiting for data; waiting for a reply's headers or on a timer is safe. So nothing here holds a
 * stream open, and a body nobody needs isn't read.
 */
async function body(res: Response): Promise<string> {
  await new Promise<void>((done) => setTimeout(done, BODY_MS));
  return res.text();
}

/** Asks the bar for something to be done. */
async function bar(method: string, path: string, content?: unknown): Promise<Response> {
  const res = await fetch(`${BAR}/${path}`, {
    method,
    headers: { "Content-Type": "application/json" },
    body: content === undefined || typeof content === "string" ? content as string | undefined : JSON.stringify(content),
  });
  if (!res.ok) throw new Error(`${path}: HTTP ${res.status}`);
  return res;
}

/** Draws elements given as JSON. */
const draw = (elements: string[], led?: string) =>
  bar("POST", "display/draw", `{"application_name":"${APP}","priority":${priority},"elements":[${
    elements.filter((e) => e !== "").join()}]${led === undefined ? "" : `,"led_notification_color":"${led}"`}}`);

/** The bar has nothing of this any more: something else took the screen. */
function forget() {
  stages = STAGES.map(emptyStage);
  onScreen = null;
  unsure = false;
  bars = {};
  barsAt = 0;
}

const stageWith = (key: string) => stages.filter((stage) => stage.key === key)[0];

/** Puts a scene on the stage unused for longest, off the screen, and has the bar read its pictures. */
async function prepare(scene: Scene): Promise<Stage> {
  let stage = stages.filter((s) => s !== onScreen)[0];
  for (const s of stages) if (s !== onScreen && s.used < stage.used) stage = s;
  const { elements, led, bars } = scene.make();
  // Not found by its key until the bar has it.
  stage.key = "";
  Object.assign(stage, staged(stage.id, elements, stage.files), { led, bars: !!bars, used: ++uses });
  if (elements.some((e) => e.type === "animation")) {
    await draw([BACK, stage.off]);
    stage.readAt = Date.now() + READ_MS;
  }
  stage.key = scene.key;
  return stage;
}

/** The draining bars that differ from what the bar has, and what it has after. */
function barsNow(on: boolean, now: number): { changed: string[]; after: typeof bars; at: number } {
  if (on && now - barsAt < 1_000) return { changed: [], after: bars, at: barsAt };
  const after: typeof bars = {};
  const changed: string[] = [];
  for (const element of on && state ? edgeBars(state, now) : []) after[element.id] = { sent: JSON.stringify(element), element };
  for (const id in bars) {
    if (after[id]) continue;
    const element = hide(bars[id].element);
    after[id] = { sent: JSON.stringify(element), element };
  }
  for (const id in after) if (!bars[id] || bars[id].sent !== after[id].sent) changed.push(after[id].sent);
  return { changed, after, at: on ? now : 0 };
}

/** One request at a time: what comes up meanwhile is drawn as soon as it's back. */
async function show(scene: Scene) {
  if (stopped) return;
  if (drawing) {
    redrawNeeded = true;
    return;
  }
  let stage = stageWith(scene.key);
  const now = Date.now();
  if (stage && stage === onScreen && !unsure) {
    const { changed, at } = barsNow(stage.bars, now);
    if (changed.length === 0) barsAt = at;
    // Now and then all the same, to notice when something else takes the screen.
    if (changed.length === 0 && now - drawnAt < CHECK_MS) return void readAhead();
  }
  drawing = true;
  try {
    if (unsure) {
      // From nothing, then. It complains if it already is.
      await bar("DELETE", "display/draw", { application_name: APP }).catch(() => {});
      forget();
      stage = undefined!;
    }
    if (!stage) stage = await prepare(scene);
    const wait = stage.readAt - Date.now();
    if (wait > 0) await new Promise<void>((done) => setTimeout(done, wait));
    if (stopped) return;
    const { changed, after, at } = barsNow(stage.bars, Date.now());
    const elements = [BACK, ...changed];
    if (stage !== onScreen) elements.push(onScreen ? onScreen.off : "", stage.on);
    await draw(elements, stage.led);
    bars = after;
    barsAt = at;
    onScreen = stage;
    stage.used = ++uses;
    covered = false;
  } catch (err) {
    covered = String(err).indexOf("HTTP 409") >= 0;
    if (!covered) report("draw", err);
    unsure = true;
  }
  drawnAt = Date.now();
  drawing = false;
  if (redrawNeeded) {
    redrawNeeded = false;
    redraw();
  } else if (!covered) readAhead();
}

const noticeScene = (count: number): Scene => ({ key: `notice${count}`, make: () => snoozeScreen(count) });

/** What a review would bring, the wheel and a press; in a reminder, a hold. */
function scenesAhead(): Scene[] {
  const s = state;
  if (!s || !s.enabled || problem || peeking) return [];
  if (alarm(s, Date.now())) return [...afterReview(s), noticeScene(snoozes + 1)];
  if (s.mode === "nudging") return afterReview(s);
  if (s.words.length === 0) return afterReview(s);
  if (!onScreen || onScreen.key !== wordScene(s, s.words[wordIndex], view).key) return [];
  const at = (by: number) => s.words[(wordIndex + by + 2 * s.words.length) % s.words.length];
  return [
    wordScene(s, at(turning), "word"), wordScene(s, at(2 * turning), "word"), wordScene(s, at(-turning), "word"),
    wordScene(s, at(0), viewAfter(at(0), view)), ...afterReview(s),
  ];
}

/** Prepares those while nothing else is asked of the bar. */
async function readAhead() {
  if (unsure || drawing || stopped) return;
  const ahead = scenesAhead();
  const missing: Scene[] = [];
  for (const scene of ahead) {
    const stage = stageWith(scene.key);
    // So that none makes room for another.
    if (stage) stage.used = ++uses;
    else missing.push(scene);
  }
  for (const scene of missing) {
    if (stageWith(scene.key)) continue;
    drawing = true;
    try {
      await prepare(scene);
    } catch {
      // The next draw finds out why.
      unsure = true;
    }
    drawing = false;
    if (redrawNeeded) {
      redrawNeeded = false;
      return redraw();
    }
    if (unsure || stopped) return;
  }
}

/** Unplugged, goes over whatever the companion left on the screen; plugged in, makes way for it. */
async function checkPower() {
  try {
    const plugged = JSON.parse(await body(await bar("GET", "status/power"))).usb_voltage > 1000;
    const next = plugged && !stayOn ? 50 : 70;
    if (next === priority || stopped) return;
    // The bar takes a lower priority only from an app that isn't on the screen.
    if (next < priority && !covered) await bar("DELETE", "display/draw", { application_name: APP });
    priority = next;
    forget();
    redraw();
  } catch (err) {
    report("power", err);
  }
}

async function play(name: string) {
  if (!sound || covered) return;
  try {
    await hushed;
    await bar("POST", "audio/play", { application_name: APP, path: `sounds/${name}.snd` });
  } catch (err) {
    report("sound", err);
  }
}

/** Plays the alarm, one noise after another, for as long as it goes on. */
function sing() {
  singing = undefined;
  const now = Date.now();
  const due = state && !stopped && alarm(state, now);
  if (!due) return;
  if (notes.length === 0) notes = phrase(moodAfter(now - due.since));
  const note = notes.shift()!;
  play(note.name);
  singing = setTimeout(sing, soundMs(note.name) + note.rest);
}

/** Cuts the alarm off once it has been answered. */
function hush() {
  if (singing === undefined) return;
  clearTimeout(singing);
  singing = undefined;
  notes = [];
  // It complains when the sound is already over.
  if (!covered) hushed = bar("DELETE", "audio/play").then(() => {}, () => {});
}

/** Whether `next` is news, and not an older reply that arrives late. */
function apply(next: State): boolean {
  const before = state;
  if (before && next.at < before.at) return false;
  const now = Date.now();
  if (next.mode !== "nudging" || (before && before.done !== next.done)) hush();
  if (next.mode === "nudging" && (!before || before.mode !== "nudging" || before.done !== next.done)) {
    progressAt = now;
  }
  if (next.mode === "celebrating" && before && before.mode !== "celebrating") {
    celebrateUntil = now + CELEBRATE_MS;
    play("done");
  }
  // Used up snoozes come back with the next reminder, not only once a session is done.
  if (next.mode === "celebrating" || next.due === 0 || (next.mode === "ambient" && !next.snoozed)) snoozes = 0;
  // Stay on the word being shown when the list moves under it.
  const word = before && before.words[wordIndex];
  let at = -1;
  next.words.forEach((w, i) => {
    if (word && at < 0 && w.spelling === word.spelling && w.reading === word.reading) at = i;
  });
  wordIndex = at >= 0 ? at : next.words.length > 0 ? wordIndex % next.words.length : 0;
  if (before && (before.mode !== next.mode || before.done !== next.done || before.due !== next.due)) livelyUntil = now + LIVELY_MS;
  state = next;
  connected = true;
  problem = null;
  return true;
}

function refused() {
  state = null;
  connected = true;
  problem = "This token no longer works. Make a new one in Vocab Dash, Settings, BUSY Bar";
}

const holding = () => holds && holdFailures < 3 && !covered;

/**
 * Has the server answer once something changes, so that a review shows at once: connecting, which
 * takes the bar a second or two, is over by then. The answer is all in its headers, which are safe
 * to wait for (see `body`).
 */
async function hold() {
  const sent = Date.now();
  held++;
  heldAt = sent;
  try {
    const ms = Math.round(Math.min(HOLD_MAX_MS, Math.max(HOLD_MIN_MS, ANSWER_MS - connecting)));
    const res = await fetch(`${server}/api/v1/busybar/wait?have=${tag}&hold=${ms}`, { headers: { Authorization: `Bearer ${token}` } });
    if (res.status === 404) holds = false;
    else if (res.status === 401) refused();
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const now = Date.now();
    const took = now - sent - Number(res.headers.get("x-busybar-held"));
    // At once when it's slower, and little by little when it's faster.
    connecting = took > connecting ? took : connecting + (took - connecting) / 4;
    holdFailures = 0;
    const news = res.headers.get("x-busybar-state");
    if (news && state && !snoozeWaiting) {
      const { done, due, mode } = state;
      if (apply(parseState(JSON.parse(news), now, state.words))) {
        tag = res.headers.get("x-busybar-tag") || "";
        redraw();
        if (state.mode !== "nudging" && (state.done !== done || state.due !== due || state.mode !== mode)) {
          nextPoll = Math.min(nextPoll, now + WORDS_AFTER_MS);
        }
      }
    }
  } catch (err) {
    holdFailures++;
    holdAfter = Date.now() + (holdFailures < 3 ? 250 : POLL_MS * Math.min(holdFailures - 2, 30));
    // The words are no longer all there is to ask for.
    if (!holding()) nextPoll = Math.min(nextPoll, Date.now() + POLL_LIVELY_MS);
    if (holds) report("wait", err);
  }
  held--;
  keepHeld();
}

/** Keeps a request at the server; in a session two that take turns, so that one is always there
 * while the other connects. */
function keepHeld() {
  const now = Date.now();
  if (stopped || !holds || !state || covered || now < holdAfter) return;
  const wanted = now < livelyUntil && !alarm(state, now) ? 2 : 1;
  if (held >= wanted) return;
  const turn = held === 0 ? 0 : heldAt + ANSWER_MS / 2 - now;
  if (turn > 0) setTimeout(keepHeld, turn);
  else hold();
}

async function ask(method: string, path: string, content?: unknown) {
  if (polling || stopped) return;
  polling = true;
  try {
    const res = await fetch(`${server}/api/v1/busybar/${path}`, {
      method,
      headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
      body: content === undefined ? undefined : JSON.stringify(content),
    });
    if (res.status === 401) refused();
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const next = parseState(JSON.parse(await body(res)), Date.now());
    // Snoozed meanwhile, which the server is about to hear: its reminder is over here already.
    if (!snoozeWaiting) apply(next);
    failures = 0;
  } catch (err) {
    failures++;
    report(path, err);
    // Keep the last state up through a short outage; its countdown is still right.
    if (!connected || (state && failures >= 10)) problem = "Can't reach Vocab Dash. Trying again";
  }
  const lively = (state && state.mode === "nudging") || Date.now() < livelyUntil;
  const wait = failures > 0 ? POLL_MS : holding() ? POLL_WORDS_MS : !lively || covered ? POLL_MS : state && alarm(state, Date.now()) ? POLL_ALARM_MS : POLL_LIVELY_MS;
  nextPoll = Date.now() + Math.min(300_000, wait * Math.pow(2, Math.min(failures, 4)));
  polling = false;
  if (snoozeWaiting) {
    snoozeWaiting = false;
    sendSnooze();
  } else if (wait < POLL_MS) {
    // Not at the next tick, which may be most of a second away.
    setTimeout(poll, wait);
  }
}

/** Asks for the state when it's time to, and shows it as soon as it's here. */
function poll() {
  if (Date.now() >= nextPoll) ask("GET", "state").then(redraw);
}

/** Whether the reminder is flashing: nothing reviewed yet, or a session left half done. */
function alarm(s: State, now: number): { since: number; stalled: boolean } | null {
  if (s.mode !== "nudging") return null;
  if (s.done === 0) return { since: s.startedAt === null ? progressAt : s.startedAt - s.offset, stalled: false };
  const idle = now - progressAt;
  // Half done and abandoned: straight to upset, then let go.
  return idle >= STALL_MS && idle < STALL_GIVE_UP_MS ? { since: 0, stalled: true } : null;
}

const wordScene = (s: State, word: Word, v: View): Scene => ({
  key: `${v}|${word.spelling}|${word.reading}|${word.meaning}|${s.accent.join()}`,
  make: () => wordScreen(s, word, v, letters),
});

const progressScene = (s: State, lit: boolean): Scene =>
  ({ key: `at${s.done}/${s.target}|${lit}|${s.accent.join()}`, make: () => progressScreen(s, lit) });

const doneScene = (s: State): Scene => ({ key: `done${s.target}`, make: () => doneScreen(s) });

/** What the next review brings. */
function afterReview(s: State): Scene[] {
  const next = { ...s, done: s.done + 1 };
  if (next.done >= s.target) return [doneScene(s)];
  // Outside a session the light is on when one starts.
  return s.mode === "nudging" ? [progressScene(next, true), progressScene(next, false)] : [progressScene(next, true)];
}

function scene(s: State, now: number): Scene {
  if (!s.enabled) return { key: "off", make: () => ({ elements: [], led: "#000000FF" }) };
  const ringing = alarm(s, now);
  const at = `${s.done}/${s.target}|${bright}`;
  if (notice && now < notice.until) return noticeScene(notice.count);
  if (ringing) {
    return ringing.stalled ? { key: `finish${at}`, make: () => finishScreen(s, bright) } : { key: `review${at}`, make: () => reviewScreen(s, bright) };
  }
  if (s.mode === "nudging" && now - progressAt < STALL_GIVE_UP_MS) {
    return progressScene(s, bright);
  }
  if (now < celebrateUntil) return doneScene(s);
  if (peeking) {
    const countdown = countdownScreen(s, now);
    if (countdown) return { key: `count${remaining(s, now)}`, make: () => countdown };
    peeking = false;
  }
  if (s.words.length === 0) return { key: `caught|${s.accent.join()}`, make: () => caughtUpScreen(s, letters) };
  return wordScene(s, s.words[wordIndex], view);
}

function redraw() {
  // Asked again only every few seconds while something else has the screen.
  if (covered && Date.now() - drawnAt < CHECK_MS) return;
  if (problem) {
    const message = problem;
    show({ key: `message|${message}`, make: () => messageScreen(message) });
  } else if (state) show(scene(state, Date.now()));
}

/** How long until the light changes, less the less time is left; `null` when it doesn't flash. */
function flashNext(s: State, now: number): number | null {
  if (!s.enabled || s.mode !== "nudging") return null;
  const due = alarm(s, now);
  if (due) return flashMs(due.stalled ? 0 : 1 - (now - due.since) / PATIENCE_MS, FLASH_MS);
  const idle = now - progressAt;
  return idle < STALL_MS ? flashMs(1 - idle / STALL_MS, FLASH_REVIEWED_MS) : null;
}

/** Flashes the light, and in an alarm the screen, and sounds the alarm, for as long as it goes on. */
function flash() {
  const now = Date.now();
  const s = state;
  const next = s && !problem && !stopped ? flashNext(s, now) : null;
  flashing = next !== null;
  if (!s || next === null) {
    bright = true;
    return;
  }
  setTimeout(flash, next);
  if (!drawing) bright = !bright;
  if (singing === undefined && alarm(s, now)) sing();
  redraw();
}

function tick() {
  if (stopped) return;
  const now = Date.now();
  const s = state;
  if (s && s.mode === "ambient" && s.nextAt !== null && s.nextAt - s.offset <= now && dueAsked !== s.nextAt) {
    // The server starts the reminder when it's asked, so ask the moment the countdown ends.
    dueAsked = s.nextAt;
    nextPoll = 0;
  }
  poll();
  keepHeld();

  if (s && s.enabled && !problem) {
    if (!flashing) flash();
    if (alarm(s, now)) {
      // flash() has it.
    } else if (!peeking && now - wordSince >= s.rotateSecs * 1000) {
      step(1);
      return;
    }
  }
  redraw();
  if (now >= nextPower) {
    nextPower = now + CHECK_MS;
    checkPower();
  }
}

function step(by: number) {
  wordSince = Date.now();
  peeking = false;
  view = "word";
  if (by !== 0) turning = by > 0 ? 1 : -1;
  if (state && state.words.length > 0) wordIndex = (wordIndex + by + state.words.length) % state.words.length;
  redraw();
}

const viewAfter = (word: Word, from: View): View =>
  from === "word" && word.reading && word.reading !== word.spelling ? "reading" : from === "meaning" ? "word" : "meaning";

function cycleView() {
  const word = state && state.words[wordIndex];
  if (!word) return;
  peeking = false;
  view = viewAfter(word, view);
  wordSince = Date.now();
  redraw();
}

function snooze() {
  if (!state || snoozeWaiting) return;
  const now = Date.now();
  notice = { count: snoozes + 1, until: now + NOTICE_MS };
  setTimeout(redraw, NOTICE_MS + 20);
  if (snoozes >= MAX_SNOOZES) {
    return redraw();
  }
  snoozes++;
  hush();
  // It stops at once; the server, a second or two away, is told meanwhile. Whatever it said before
  // now is out of date.
  const at = now + state.offset;
  state = { ...state, mode: "ambient", nextAt: at + SNOOZE_MINS * 60_000, span: SNOOZE_MINS * 60, snoozed: true, at };
  redraw();
  if (polling) snoozeWaiting = true;
  else sendSnooze();
}

function sendSnooze() {
  if (stopped) return;
  ask("POST", "nudge/snooze", { minutes: SNOOZE_MINS }).then(() => {
    // Not told: the reminder is still on, and the next reply brings it back.
    if (failures > 0 && state) {
      state = { ...state, at: 0 };
      tag = "";
    }
    redraw();
  });
}

/** The companion's controls; only Start differs, as there are no recordings to play. */
function input(event: BusyInputEvent) {
  const s = state;
  if (!s || problem || covered) return;
  const { key, action } = event;
  const now = Date.now();
  if (now < celebrateUntil && (key === "encoder" || action === "short" || action === "long")) {
    celebrateUntil = 0;
    return step(event.key === "encoder" ? event.delta : 1);
  }
  const nudging = s.mode === "nudging" && now - progressAt < STALL_GIVE_UP_MS;
  if (event.key === "encoder") return step(event.delta);
  if (action === "long") {
    if (nudging) return snooze();
    if (key === "start") return cycleView();
    peeking = true;
    return redraw();
  }
  if (key === "ok" && action === "release" && peeking) {
    peeking = false;
    return redraw();
  }
  if (action !== "short") return;
  if (key === "ok") return cycleView();
  if (nudging) nextPoll = 0;
  else if (s.nextWordButton) step(1);
  else cycleView();
}

/** Leaves the screen at once; the app itself ends when its last request does. */
function quit() {
  hush();
  bar("DELETE", "display/draw", { application_name: APP }).catch((err) => report("clear", err));
}

async function start() {
  try {
    const { values } = JSON.parse(await body(await bar("GET", `apps/settings?app_id=${APP}`)));
    token = String(values.token || "").trim();
    server = String(values.server || "https://vocabdash.com").trim().replace(/\/+$/, "");
    sound = values.sound !== false;
    stayOn = values.stay_on === true;
    if (stayOn) priority = 70;
  } catch (err) {
    report("settings", err);
  }
  if (!token) problem = "Add your token in the bar's web page: Apps, Vocab Dash, Settings";
}

function main() {
  // Settings come first, so no request goes out without the token.
  nextPoll = Infinity;
  let timer: ReturnType<typeof setInterval> | undefined;
  start().then(() => {
    if (stopped) return;
    if (token) nextPoll = 0;
    wordSince = Date.now();
    tick();
    timer = setInterval(tick, FLASH_MS);
  });

  const unbind = listen("input", (event) => {
    if (stopped) return;
    if (event.key !== "back") return input(event);
    if (event.action !== "short") return;
    stopped = true;
    if (timer !== undefined) clearInterval(timer);
    quit();
    // Not from inside its own handler: with nothing else left, that would end the app mid-call.
    setTimeout(unbind, 0);
  });
}

main();

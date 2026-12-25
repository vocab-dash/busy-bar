// Vocab Dash on the BUSY Bar itself: it asks the server for the account's state over Wi-Fi and
// draws it through the bar's own API. The server owns the schedule; logic.ts has the screens.
import manifest from "./appmeta/manifest.json";
import letters from "./letters.json";
import {
  caughtUpScreen, CELEBRATE_MS, chime, countdownScreen, doneScreen, finishScreen, FLASH_MS, hide,
  MAX_SNOOZES, messageScreen, moodAfter, parseState, progressScreen, reviewScreen, SNOOZE_MINS,
  STALL_GIVE_UP_MS, STALL_MS, wordScreen, type Element, type Screen, type State, type View,
} from "./logic.ts";

const APP = manifest.id;
const BAR = `http://${__BUSY_ADDR__}/api`;
/** From one reply to the next request; a request itself takes the bar a second or two. */
const POLL_MS = 10_000;
const POLL_NUDGING_MS = 3_000;
/** While the server is telling us of changes, only in case one was missed. */
const POLL_LISTENING_MS = 30_000;
/** How long to go on polling alone when the server lets its stream go quiet, which the bar cuts off. */
const NO_STREAM_MS = 600_000;

let token = "";
let server = "";
let sound = true;

let state: State | null = null;
let problem: string | null = "Connecting to Vocab Dash";
let connected = false;
let failures = 0;
let nextPoll = 0;
let polling = false;
/** Something changed while a request was out, so its reply may be old. */
let changed = false;
/** The server's stream is open and staying open. */
let listening = false;
let streaming = false;
/** Names this run's event stream, to end it by. */
const STREAM = `bar-${Date.now().toString(36)}-${Math.floor(Math.random() * 1e9).toString(36)}`;
let nextListen = Infinity;
let listenFailures = 0;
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
let chimes = 0;
let nextChime = 0;

let stopped = false;
let drawing = false;
/** What the bar has: each element as sent, by id. */
let shown: Record<string, { sent: string; element: Element }> = {};
let shownLed = "";

/** The back screen stays dark. */
const BACK: Element = {
  id: "back", type: "rectangle", display: "back", x: 0, y: 0, width: 160, height: 80, align: "top_left",
  radius: 0, fill: "solid", fill_colors: ["#000000FF"], border_width: 0,
};

const report = (what: string, err: unknown) =>
  console.error(`${APP}: ${what}: ${err instanceof Error ? err.message : String(err)}`);

async function bar(method: string, path: string, body?: unknown) {
  const res = await fetch(`${BAR}/${path}`, {
    method,
    headers: { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const reply = await res.text();
  if (!res.ok) throw new Error(`${path}: HTTP ${res.status} ${reply}`);
  return reply;
}

/** Sends the elements that changed; sending an unchanged one again would restart its scrolling.
 * One request at a time; the next tick catches up. */
async function show(screen: Screen) {
  if (drawing || stopped) return;
  const next: typeof shown = {};
  for (const element of [BACK, ...screen.elements]) next[element.id] = { sent: JSON.stringify(element), element };
  for (const id in shown) {
    if (next[id]) continue;
    const element = hide(shown[id].element);
    next[id] = { sent: JSON.stringify(element), element };
  }
  const changed = Object.keys(next).filter((id) => !shown[id] || shown[id].sent !== next[id].sent);
  if (changed.length === 0 && screen.led === shownLed) return;
  drawing = true;
  try {
    await bar("POST", "display/draw", {
      application_name: APP,
      priority: 50,
      elements: (changed.length > 0 ? changed : ["back"]).map((id) => next[id].element),
      led_notification_color: screen.led,
    });
    shown = next;
    shownLed = screen.led;
  } catch (err) {
    report("draw", err);
    // Unknown what got through, so send it all next time.
    for (const id in shown) shown[id].sent = "";
  }
  drawing = false;
}

async function play(file: string) {
  if (!sound) return;
  try {
    await bar("POST", "audio/play", { application_name: APP, path: `sounds/${file}` });
  } catch (err) {
    report("sound", err);
  }
}

function apply(next: State) {
  const before = state;
  if (before && next.at < before.at) return;
  const now = Date.now();
  if (next.mode === "nudging" && (!before || before.mode !== "nudging" || before.done !== next.done)) {
    progressAt = now;
    chimes = 0;
    nextChime = 0;
  }
  if (next.mode === "celebrating" && before && before.mode !== "celebrating") {
    celebrateUntil = now + CELEBRATE_MS;
    play("done.snd");
  }
  if (next.mode === "celebrating" || next.due === 0) snoozes = 0;
  // Stay on the word being shown when the list moves under it.
  const word = before && before.words[wordIndex];
  let at = -1;
  next.words.forEach((w, i) => {
    if (word && at < 0 && w.spelling === word.spelling && w.reading === word.reading) at = i;
  });
  wordIndex = at >= 0 ? at : next.words.length > 0 ? wordIndex % next.words.length : 0;
  state = next;
  connected = true;
  problem = null;
}

async function ask(method: string, path: string, body?: unknown) {
  if (polling || stopped) return;
  polling = true;
  try {
    const res = await fetch(`${server}/api/v1/busybar/${path}`, {
      method,
      headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const reply = await res.text();
    if (res.status === 401) {
      state = null;
      connected = true;
      problem = "This token no longer works. Make a new one in Vocab Dash, Settings, BUSY Bar";
    }
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    apply(parseState(JSON.parse(reply), Date.now()));
    failures = 0;
  } catch (err) {
    failures++;
    report(path, err);
    // Keep the last state up through a short outage; its countdown is still right.
    if (!connected || (state && failures >= 10)) problem = "Can't reach Vocab Dash. Trying again";
  }
  const wait = listening ? POLL_LISTENING_MS : state && state.mode === "nudging" ? POLL_NUDGING_MS : POLL_MS;
  nextPoll = Date.now() + Math.min(300_000, wait * Math.pow(2, Math.min(failures, 4)));
  if (changed && failures === 0) nextPoll = 0;
  changed = false;
  polling = false;
  if (snoozeWaiting) {
    snoozeWaiting = false;
    sendSnooze();
  }
}

/** Asks for the state at once, or again as soon as the request that is out returns. */
function refresh() {
  if (polling) changed = true;
  else ask("GET", "state").then(redraw);
}

/** An event from the server. Ones about reviews carry the count, so it shows at once. */
function hear(text: string) {
  const line = text.split("\n").filter((l) => l.slice(0, 5) === "data:")[0];
  if (!line) return;
  const event = JSON.parse(line.slice(5));
  if (!state || !event.server_time) return refresh();
  apply(parseState(event, Date.now(), state.words));
  redraw();
  // Settings may have changed the words, which only the state has.
  if (event.kind !== "review" && event.kind !== "connected") refresh();
}

/** Holds the server's event stream open. */
async function listenToServer() {
  nextListen = Infinity;
  let heard = 0;
  let refused = false;
  try {
    const res = await fetch(`${server}/api/v1/busybar/events?stream=${STREAM}`, { headers: { Authorization: `Bearer ${token}` } });
    if (!res.ok || !res.body) {
      refused = true;
      throw new Error(`HTTP ${res.status}`);
    }
    // Nothing here ends a stream once it is being read, so the server is asked to.
    if (stopped) return void res.body.cancel();
    streaming = true;
    const reader = res.body.getReader();
    let text = "";
    while (!stopped) {
      const { done, value } = await reader.read();
      if (done || !value) break;
      for (let i = 0; i < value.length; i++) text += String.fromCharCode(value[i]);
      const parts = text.split("\n\n");
      text = parts.pop() || "";
      for (const part of parts) {
        if (part.charAt(0) !== ":") hear(part);
        else if (++heard === 1) {
          // Keep-alives come often enough for the bar.
          listening = true;
          listenFailures = 0;
        }
      }
    }
  } catch (err) {
    report("events", err);
  }
  streaming = false;
  if (stopped) return;
  if (listening) nextPoll = 0;
  listening = false;
  // Open but quiet is a server that sends keep-alives too rarely: polling does instead.
  const quiet = heard === 0 && !refused && failures === 0 && ++listenFailures >= 3;
  nextListen = Date.now() + (quiet || refused ? NO_STREAM_MS : 2_000 * Math.pow(2, Math.min(listenFailures, 5)));
}

/** Whether the reminder is flashing: nothing reviewed yet, or a session left half done. */
function alarm(s: State, now: number): { since: number; stalled: boolean } | null {
  if (s.mode !== "nudging") return null;
  if (s.done === 0) return { since: s.startedAt === null ? progressAt : s.startedAt - s.offset, stalled: false };
  const idle = now - progressAt;
  // Half done and abandoned: straight to upset, then let go.
  return idle >= STALL_MS && idle < STALL_GIVE_UP_MS ? { since: 0, stalled: true } : null;
}

function screen(s: State, now: number): Screen {
  if (!s.enabled) return { elements: [], led: "#000000FF" };
  const ringing = alarm(s, now);
  if (ringing) return ringing.stalled ? finishScreen(s, bright) : reviewScreen(s, bright);
  if (s.mode === "nudging" && now - progressAt < STALL_GIVE_UP_MS) return progressScreen(s);
  if (now < celebrateUntil) return doneScreen(s);
  if (peeking) {
    const countdown = countdownScreen(s, now);
    if (countdown) return countdown;
    peeking = false;
  }
  if (s.words.length === 0) return caughtUpScreen(s, letters, now);
  return wordScreen(s, s.words[wordIndex], view, letters, now);
}

function redraw() {
  if (problem) show(messageScreen(problem));
  else if (state) show(screen(state, Date.now()));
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
  if (now >= nextPoll) ask("GET", "state");
  if (now >= nextListen && connected && !problem) listenToServer();

  if (s && s.enabled && !problem) {
    const ringing = alarm(s, now);
    if (ringing) {
      if (!drawing) bright = !bright;
      if (now >= nextChime) {
        const next = chime(moodAfter(now - ringing.since), chimes++);
        nextChime = now + next.gap;
        play(next.file);
      }
    } else if (!peeking && now - wordSince >= s.rotateSecs * 1000) {
      step(1);
      return;
    }
  }
  redraw();
}

function step(by: number) {
  wordSince = Date.now();
  peeking = false;
  view = "word";
  if (state && state.words.length > 0) wordIndex = (wordIndex + by + state.words.length) % state.words.length;
  redraw();
}

function cycleView() {
  const word = state && state.words[wordIndex];
  if (!word) return;
  peeking = false;
  view = view === "word" && word.reading && word.reading !== word.spelling ? "reading" : view === "meaning" ? "word" : "meaning";
  wordSince = Date.now();
  redraw();
}

function snooze() {
  if (snoozes >= MAX_SNOOZES) return play("upset0.snd");
  if (snoozeWaiting) return;
  if (polling) snoozeWaiting = true;
  else sendSnooze();
}

function sendSnooze() {
  // The reply being waited for may have ended the reminder.
  if (stopped || !state || state.mode !== "nudging") return;
  snoozes++;
  ask("POST", "nudge/snooze", { minutes: SNOOZE_MINS }).then(redraw);
}

/** The companion's controls; only Start differs, as there are no recordings to play. */
function input(event: BusyInputEvent) {
  const s = state;
  if (!s || problem) return;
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
  bar("DELETE", "display/draw", { application_name: APP }).catch((err) => report("clear", err));
  if (!streaming) return;
  fetch(`${server}/api/v1/busybar/events/close?stream=${STREAM}`, {
    method: "POST",
    headers: { Authorization: `Bearer ${token}` },
  }).catch((err) => report("close", err));
}

async function start() {
  try {
    const { values } = JSON.parse(await bar("GET", `apps/settings?app_id=${APP}`));
    token = String(values.token || "").trim();
    server = String(values.server || "https://vocabdash.com").trim().replace(/\/+$/, "");
    sound = values.sound !== false;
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
    if (token) nextPoll = nextListen = 0;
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

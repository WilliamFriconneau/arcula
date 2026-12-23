// SPDX-License-Identifier: AGPL-3.0-only
// Turns what the pages say into one call at a time: "start", "still", "end". For now the messages only go to a
// journal in memory and, without their title, to this console. Sending them to the Mac app comes next.
"use strict";

const api = globalThis.browser || globalThis.chrome;
const BROWSER = /Chrome\//.test(navigator.userAgent) ? "chrome" : "safari";
// A page reloaded or rejoined within this delay is still the same call.
const GONE_GRACE = 5000;
// A page silent for this long is gone (hidden tabs may only speak once a minute).
const SILENT = 150000;

// The calls seen, by tab and frame, and the one that was announced.
const calls = new Map();
let announced = null;
let sweep = null;
globalThis.scribeJournal = [];

function tell(event, call) {
  const message = { version: 1, browser: BROWSER, service: call.service, event, title: call.title, call: call.id };
  globalThis.scribeJournal = [...globalThis.scribeJournal, message].slice(-50);
  // Never the title here: it can name a person.
  if (event !== "still") console.info(`Scribe: ${event} ${call.service}${call.title ? " (titre lu)" : ""}`);
}

// The call joined last is the one announced: not one left open in another tab.
function update(spoke) {
  const top = [...calls.values()].sort((a, b) => b.order - a.order)[0] || null;
  if (announced && announced.id !== top?.id) {
    tell("end", announced);
    announced = null;
  }
  if (top) {
    if (!announced) tell("start", top);
    else if (top === spoke) tell("still", top);
    announced = top;
  }
  if (calls.size && !sweep) sweep = setInterval(forget, 10000);
  if (!calls.size && sweep) sweep = clearInterval(sweep) || null;
}

function drop(key) {
  clearTimeout(calls.get(key)?.leaving);
  calls.delete(key);
}

function forget() {
  for (const [key, call] of calls) if (Date.now() - call.seen > SILENT) drop(key);
  update();
}

let order = 0;

api.runtime.onMessage.addListener((msg, sender) => {
  if (msg?.type !== "scribe-call" || !sender.tab) return;
  const key = `${sender.tab.id}:${sender.frameId}`;
  let call = calls.get(key);
  if (msg.state === "active") {
    if (!call || call.service !== msg.service) {
      drop(key);
      call = { id: crypto.getRandomValues(new Uint32Array(1))[0], service: msg.service, title: "", order: ++order };
      calls.set(key, call);
    }
    clearTimeout(call.leaving);
    call.title = String(msg.title || call.title).slice(0, 200);
    call.seen = Date.now();
    update(call);
  } else if (msg.state === "ended") {
    drop(key);
    update();
  } else if (msg.state === "gone" && call) {
    call.leaving = setTimeout(() => {
      drop(key);
      update();
    }, GONE_GRACE);
  }
});

// A closed tab is over at once.
api.tabs.onRemoved.addListener((tabId) => {
  for (const key of [...calls.keys()]) if (key.startsWith(`${tabId}:`)) drop(key);
  update();
});

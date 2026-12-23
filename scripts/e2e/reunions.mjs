// SPDX-License-Identifier: AGPL-3.0-only
// Détection des réunions par l'extension de navigateur, sur des pages fictives : début, fin, service, titre.
// Aucune vraie page n'est chargée : toute adresse https est servie d'ici.
//
//   node reunions.mjs        (REUNIONS_ENGINES=chromium pour se passer de WebKit)
import { readFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const require = createRequire(import.meta.url);
const playwright = require(process.env.PLAYWRIGHT_PATH || "playwright");
const extension = resolve(dirname(fileURLToPath(import.meta.url)), "../../apps/browser-extension");
const source = (name) => readFileSync(join(extension, name), "utf8");

// Text that a page shows and that must never leave it: participants, chat, captions.
const PRIVATE = "NE-PAS-LIRE";
const around = `<ul role="list"><li role="listitem" aria-label="${PRIVATE} participant">${PRIVATE} participant</li></ul>
  <div role="log">${PRIVATE} discussion</div><div role="region" aria-label="Sous-titres">${PRIVATE} sous-titre</div>`;
const page = (title, body) =>
  `<!doctype html><meta charset="utf-8"><title>${title}</title><body>${around}<div id="stage">${body}</div></body>`;

const sites = {
  meet: {
    url: "https://meet.google.com/abc-defg-hij",
    lobby: page("Meet", `<button aria-label="Activer le micro">micro</button><button>Participer</button>`),
    call: page("Meet - Point hebdo fictif", `<button aria-label="Quitter l'appel">x</button>`),
    after: `<h1>Vous avez quitté la réunion</h1><button>Rejoindre à nouveau</button>`,
    title: "Point hebdo fictif",
  },
  teams: {
    url: "https://teams.microsoft.com/v2/",
    lobby: page(`Chat | ${PRIVATE} contact | Microsoft Teams`, `<button aria-label="Quitter l'équipe">x</button>`),
    call: page(
      `Chat | ${PRIVATE} contact | Microsoft Teams`,
      `<span data-tid="call-title">Bilan fictif</span><button id="hangup-button">Quitter</button>`,
    ),
    after: `<h1>Chat</h1>`,
    title: "Bilan fictif",
  },
  zoom: {
    url: "https://app.zoom.us/wc/81234567890/join",
    lobby: page("Zoom Meeting", `<p>L’hôte va vous faire entrer</p><button>Quitter</button>`),
    call: page(
      "Zoom Meeting",
      `<div class="meeting-info-container__meeting-topic">Revue fictive</div>
       <div class="footer__leave-btn-container"><button class="footer__leave-btn">Quitter</button></div>`,
    ),
    after: `<p>La réunion est terminée</p>`,
    title: "Revue fictive",
  },
};

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(read, done, what, ms = 20000) {
  const end = Date.now() + ms;
  let seen;
  while (Date.now() < end) {
    seen = await read();
    if (done(seen)) return seen;
    await sleep(200);
  }
  assert.fail(`${what} : ${JSON.stringify(seen)}`);
}
const enterCall = (tab, html) =>
  tab.evaluate((h) => {
    const next = new DOMParser().parseFromString(h, "text/html");
    document.title = next.title;
    document.getElementById("stage").innerHTML = next.getElementById("stage").innerHTML;
  }, html);
const leaveCall = (tab, html) => tab.evaluate((h) => (document.getElementById("stage").innerHTML = h), html);
const serve = (context, pages, asked) =>
  context.route("**/*", (route) => {
    const url = route.request().url();
    if (pages.has(url)) return route.fulfill({ contentType: "text/html; charset=utf-8", body: pages.get(url) });
    asked.push(url);
    return route.abort();
  });

// 1. The page scripts alone, in Safari's engine (WebKit) and in Chrome's, with the browser stubbed.
async function pageScripts(engine) {
  const browser = await playwright[engine].launch();
  try {
    await Promise.all(
      Object.entries(sites).map(async ([service, site]) => {
        const context = await browser.newContext({ locale: "fr-FR" });
        const asked = [];
        await serve(context, new Map([[site.url, site.lobby]]), asked);
        const tab = await context.newPage();
        await tab.addInitScript(() => {
          window.sent = [];
          window.browser = { runtime: { sendMessage: (m) => (window.sent.push(m), Promise.resolve()) } };
        });
        await tab.goto(site.url);
        for (const content of ["detection.js", "content.js"]) await tab.addScriptTag({ content: source(content) });
        const sent = () => tab.evaluate(() => window.sent);
        await sleep(2000);
        assert.deepEqual(await sent(), [], `${engine} ${service} : rien avant l'appel (salle d'attente, discussion)`);

        await enterCall(tab, site.call);
        const started = await until(sent, (s) => s.length > 0, `${engine} ${service} : début`);
        assert.deepEqual(
          started[0],
          { type: "scribe-call", service, state: "active", title: site.title },
          `${engine} ${service} : service et titre`,
        );

        // The button flickers away for a moment (the page redraws): the call goes on.
        const stage = await tab.evaluate(() => document.getElementById("stage").innerHTML);
        await leaveCall(tab, "");
        await sleep(1500);
        await leaveCall(tab, stage);
        await sleep(1500);
        assert.ok((await sent()).every((m) => m.state === "active"), `${engine} ${service} : pas de fausse fin`);

        await leaveCall(tab, site.after);
        const all = await until(sent, (s) => s.at(-1)?.state === "ended", `${engine} ${service} : fin`);
        assert.equal(all.filter((m) => m.state === "ended").length, 1, `${engine} ${service} : une seule fin`);
        assert.ok(!JSON.stringify(all).includes(PRIVATE), `${engine} ${service} : rien d'autre que le titre`);
        assert.deepEqual(asked, [], `${engine} ${service} : aucune requête`);
        await context.close();
      }),
    );
    console.log(`ok scripts de page (${engine}) : Meet, Teams, Zoom`);
  } finally {
    await browser.close();
  }
}

// 2. Titles: what names a person, a meeting code or nothing is not a title.
async function titles() {
  const browser = await playwright.chromium.launch();
  try {
    const tab = await browser.newPage();
    await tab.addScriptTag({ content: source("detection.js") });
    const clean = (raw) => tab.evaluate((r) => ScribeDetection.cleanTitle(r), raw);
    for (const none of [
      "abc-defg-hij",
      "Meet",
      "Google Meet",
      "Microsoft Teams",
      "Zoom Meeting",
      "812 3456 7890",
      "https://meet.google.com/abc-defg-hij",
      "Réunion https://app.zoom.us/wc/81234567890",
      "personne@example.org",
      "Personne Fictive's Zoom Meeting",
      "Personne Fictive’s Personal Meeting Room",
      "Réunion Zoom de Personne Fictive",
      "Salle de réunion personnelle de Personne Fictive",
    ])
      assert.equal(await clean(none), "", `pas un titre : ${none}`);
    assert.equal(await clean("(2)  Point   hebdo fictif "), "Point hebdo fictif");
    assert.equal((await clean("a".repeat(500))).length, 200);
    console.log("ok titres");
  } finally {
    await browser.close();
  }
}

// 3. The whole extension, loaded in Chromium: what it would hand to the Mac app.
async function loaded() {
  const manifest = JSON.parse(source("manifest.json"));
  assert.deepEqual(Object.keys(manifest).filter((k) => /permission/.test(k)), [], "aucune autorisation demandée");
  assert.deepEqual(manifest.content_scripts.flatMap((c) => c.matches), [
    "https://meet.google.com/*",
    "https://teams.microsoft.com/*",
    "https://teams.live.com/*",
    "https://teams.cloud.microsoft/*",
    "https://app.zoom.us/wc/*",
  ]);

  const profile = mkdtempSync(join(tmpdir(), "scribe-reunions-"));
  const context = await playwright.chromium.launchPersistentContext(profile, {
    channel: "chromium",
    args: [`--disable-extensions-except=${extension}`, `--load-extension=${extension}`],
  });
  try {
    const { meet, teams } = sites;
    const second = "https://meet.google.com/klm-nopq-rst";
    const asked = [];
    await serve(context, new Map([[meet.url, meet.lobby], [teams.url, teams.lobby], [second, meet.lobby]]), asked);
    const worker = context.serviceWorkers()[0] || (await context.waitForEvent("serviceworker"));
    const journal = () => worker.evaluate(() => globalThis.scribeJournal || []);
    const next = async (n, what) => (await until(journal, (j) => j.length >= n, what)).slice(0, n);
    const is = (message, event, service, title, call) => {
      assert.deepEqual(Object.keys(message).sort(), ["browser", "call", "event", "service", "title", "version"]);
      assert.deepEqual(
        [message.version, message.browser, message.event, message.service, message.title],
        [1, "chrome", event, service, title],
      );
      if (call !== undefined) assert.equal(message.call, call, "le même appel garde son numéro");
      return message.call;
    };
    const events = async () => (await journal()).filter((m) => m.event !== "still");
    const change = async (n, what) => (await until(events, (j) => j.length >= n, what)).at(n - 1);

    const first = await context.newPage();
    await first.goto(meet.url);
    await sleep(1500);
    assert.deepEqual(await journal(), []);
    await enterCall(first, meet.call);
    const a = is((await next(1, "début Meet"))[0], "start", "meet", meet.title);

    // A second call opened later takes over, and the first one comes back when it closes.
    const other = await context.newPage();
    await other.goto(teams.url);
    await enterCall(other, teams.call);
    is(await change(2, "Meet cède la place"), "end", "meet", meet.title, a);
    const b = is(await change(3, "début Teams"), "start", "teams", teams.title);
    assert.notEqual(a, b);
    await other.close();
    is(await change(4, "onglet fermé"), "end", "teams", teams.title, b);
    is(await change(5, "retour à Meet"), "start", "meet", meet.title, a);

    // A title that changes during the call is the same call.
    await first.evaluate(() => (document.title = "Meet - Point renommé fictif"));
    await until(journal, (j) => j.at(-1)?.title === "Point renommé fictif", "titre mis à jour");
    assert.equal((await events()).length, 5);
    is((await journal()).at(-1), "still", "meet", "Point renommé fictif", a);
    // Still in the call: said again now and then.
    const before = (await journal()).length;
    await until(journal, (j) => j.length > before && j.at(-1).event === "still", "signal de présence", 15000);

    // Another meeting code in the same tab is another meeting.
    await first.evaluate(() => history.pushState({}, "", "/klm-nopq-rst"));
    is(await change(6, "autre réunion : fin"), "end", "meet", "Point renommé fictif", a);
    const c = is(await change(7, "autre réunion : début"), "start", "meet", "Point renommé fictif");
    assert.notEqual(a, c);

    // Reloaded and rejoined at once: not an end.
    await first.reload();
    await enterCall(first, meet.call);
    await sleep(7000);
    assert.equal((await events()).length, 7, "un rechargement suivi d'un retour ne coupe pas l'appel");
    is((await journal()).at(-1), "still", "meet", meet.title, c);

    // The page goes elsewhere for good: the call ends.
    await first.goto(meet.url);
    is(await change(8, "page quittée"), "end", "meet", meet.title, c);

    assert.ok(!JSON.stringify(await journal()).includes(PRIVATE));
    assert.deepEqual(asked.filter((u) => !/favicon/.test(u)), [], "aucune requête hors des pages ouvertes");
    console.log("ok extension chargée dans Chromium");
  } finally {
    await context.close();
    rmSync(profile, { recursive: true, force: true });
  }
}

for (const engine of (process.env.REUNIONS_ENGINES || "webkit,chromium").split(",")) await pageScripts(engine);
await titles();
await loaded();

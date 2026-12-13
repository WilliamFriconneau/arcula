// SPDX-License-Identifier: AGPL-3.0-only
// Bout en bout de la page d'un espace : l'en-tête et les onglets comptent les mêmes notes
// (versions remplacées et notes retirées exclues), le titre d'une note n'est jamais répété en
// tête de son texte ni de son extrait, et sur ordinateur la liste des espaces défilée ne coupe
// aucune ligne sous l'en-tête « Espaces », opaque en clair comme en sombre. Données inventées.
//
//   node espaces.mjs ../../target/debug/arcula      (SHOTS=dossier garde des captures)
import { spawn, execFileSync } from "node:child_process";
import { rmSync, mkdtempSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");
const binary = resolve(process.argv[2] || "../../target/debug/arcula");
const port = Number(process.env.E2E_PORT || 18796);
const url = `http://127.0.0.1:${port}`;
const shots = process.env.SHOTS;
const dir = mkdtempSync(join(tmpdir(), "arcula-espaces-"));
const env = { ...process.env, ARCULA_DB: join(dir, "arcula.db"), ARCULA_DATA_DIR: dir };
const cli = (...args) => execFileSync(binary, args, { env, encoding: "utf8" });
cli("init");
const server = spawn(binary, ["serve", "--bind", `127.0.0.1:${port}`], { env, stdio: ["ignore", "ignore", "inherit"] });
await new Promise((r) => setTimeout(r, 1500));

let key;
async function tool(name, args) {
  const response = await fetch(url + "/mcp", {
    method: "POST",
    headers: { authorization: `Bearer ${key}`, "content-type": "application/json" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }),
  });
  const { result } = await response.json();
  if (result.isError) throw new Error(`${name}: ${result.content[0].text}`);
  return JSON.parse(result.content[0].text);
}

// Compteurs de la page d'un espace : nombre de l'en-tête, nombre de chaque onglet.
const counters = () => {
  const main = document.querySelector(".mem-main");
  const header = Number(main.querySelector("p.meta").textContent.trim().split(" ")[0]);
  const tabs = [...main.querySelectorAll(".chips.filters a.chip")].map((a) => {
    const text = a.textContent.trim();
    return [text.slice(0, text.lastIndexOf(" ")), Number(text.slice(text.lastIndexOf(" ") + 1))];
  });
  return { header, tabs };
};

// Liste des espaces défilée : lignes coupées par le bord haut, fond et position de l'en-tête.
const treeGeometry = () => {
  const nav = document.querySelector("nav.tree");
  const head = document.querySelector(".tree-title");
  const top = nav.getBoundingClientRect().top;
  const cut = [...nav.querySelectorAll("li > a")]
    .map((a) => a.getBoundingClientRect())
    .filter((r) => r.top < top - 0.5 && r.bottom > top + 0.5).length;
  const bg = getComputedStyle(head).backgroundColor;
  const alpha = bg.startsWith("rgba") ? Number(bg.slice(bg.lastIndexOf(",") + 1, -1)) : bg.startsWith("rgb") ? 1 : 0;
  return {
    scrollTop: nav.scrollTop,
    scrollMax: nav.scrollHeight - nav.clientHeight,
    cut,
    headBackground: bg,
    headAlpha: alpha,
    headPosition: getComputedStyle(head).position,
    headCoversRows: head.getBoundingClientRect().bottom > top + 0.5,
  };
};

try {
  if (shots) mkdirSync(shots, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  const desktop = await browser.newContext({ viewport: { width: 1440, height: 900 }, locale: "fr-FR" });
  const page = await desktop.newPage();
  await page.goto(url + "/");
  await page.fill('form[action="/onboarding"] input[name="account"]', "essai");
  const accept = page.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await page.click('form[action="/onboarding"] button[type="submit"]');
  await page.waitForLoadState("networkidle");
  if (new URL(page.url()).pathname === "/setup" || (await page.goto(`${url}/app`), new URL(page.url()).pathname === "/setup")) {
    await page.check('form.setup-storage input[value="sqlite"]');
    await page.click('form.setup-storage button[type="submit"]');
    await page.waitForLoadState("networkidle");
  }
  key = cli("key", "create", "essai", "--label", "e2e").match(/\b[A-Za-z0-9_-]{32,}\b/)[0];

  // Assez d'espaces pour que la liste défile sur ordinateur, dont des sous-espaces.
  for (let i = 1; i <= 12; i++) {
    await tool("space_create", { name: `domaine-${i}`, label: `Domaine d'exemple ${i}` });
    for (let j = 1; j <= 3; j++) await tool("space_create", { name: `domaine-${i}-${j}`, label: `Sous-domaine ${i}.${j}`, parent: `domaine-${i}` });
  }

  // 1. Compteurs : notes, versions remplacées, une note retirée, todo épinglée, consigne.
  const space = "domaine-1";
  const ids = [];
  for (let i = 1; i <= 8; i++) ids.push((await tool("memory_write", { space, title: `Note d'exemple ${i}`, body: `Texte inventé ${i}.` })).note.id);
  for (const old of ids.slice(0, 3)) await tool("memory_write", { space, title: "Version revue", body: "Texte revu.", replaces: old });
  await tool("memory_retract", { space, note_id: ids[3] });
  const todo = await tool("memory_write", { space, title: "Todo", body: "# Todo\n\n- point inventé", tags: ["todo"], pinned: true });
  await tool("memory_write", { space, title: "Todo", body: "# Todo\n\n- point revu", tags: ["todo"], pinned: true, replaces: todo.note.id });
  await tool("memory_write", { space, title: "Consigne", body: "Règle inventée.", tags: ["instructions"] });
  const live = 8 - 1 + 1 + 1; // 8 notes (3 remplacées par 3 nouvelles), 1 retirée, la todo, la consigne

  // 2. Titres répétés en tête du texte : exact, avec « # », et titre automatique coupé.
  const line = "Relevé fictif des mesures du laboratoire pour le mois de janvier avec entrées et sorties détaillées, bilan final positif";
  const titled = [
    { title: "Note de veille", body: "# Note de veille\n\nPremier paragraphe inventé.", pinned: true },
    { title: "Liste de courses", body: "Liste de courses\nPain, lait, pommes inventés." },
    { title: [...line].slice(0, 80).join(""), body: `${line}\n\nSuite inventée.` },
  ];
  const written = [];
  for (const note of titled) written.push((await tool("memory_write", { space: "domaine-2", ...note })).note);

  const report = { counters: [], titles: [], tree: [] };
  // Le même écran sur ordinateur et téléphone, en clair et en sombre.
  const contexts = [];
  for (const scheme of ["light", "dark"]) {
    contexts.push(["ordinateur", scheme, await browser.newContext({ viewport: { width: 1440, height: 900 }, locale: "fr-FR", colorScheme: scheme, storageState: await desktop.storageState() })]);
    contexts.push(["telephone", scheme, await browser.newContext({ viewport: { width: 390, height: 844 }, locale: "fr-FR", colorScheme: scheme, deviceScaleFactor: 2, isMobile: true, hasTouch: true, storageState: await desktop.storageState() })]);
  }
  const shoot = async (p, name) => { if (shots) await p.screenshot({ path: join(shots, `${name}.png`) }); };

  for (const [device, scheme, context] of contexts) {
    const p = await context.newPage();
    const where = `${device} ${scheme}`;

    await p.goto(`${url}/app/space/${space}`);
    const c = await p.evaluate(counters);
    assert.equal(c.header, live, `${where} : en-tête ${JSON.stringify(c)}`);
    assert.deepEqual(c.tabs[0], ["Tout", live], `${where} : onglet Tout ${JSON.stringify(c)}`);
    assert.equal(c.tabs.slice(1).reduce((sum, [, n]) => sum + n, 0), live, `${where} : les onglets font le total ${JSON.stringify(c)}`);
    assert.deepEqual(c.tabs.slice(1, 4), [["Notes", 7], ["À faire", 1], ["Instructions", 1]], `${where} : ${JSON.stringify(c)}`);
    report.counters.push({ where, ...c });
    await shoot(p, `espace-${device}-${scheme}`);

    for (const note of written) {
      await p.goto(`${url}/app/note/domaine-2/${note.id}`);
      const shown = (await p.locator(".mem-main > h1").textContent()).trim();
      const start = (await p.locator(".note.md").innerText()).trim();
      const stem = shown.replace(/…$/, "").trim();
      assert.ok(!start.startsWith(stem), `${where} : titre répété en tête du texte (${shown} / ${start.slice(0, 60)})`);
      assert.ok(start.length > 0, `${where} : le texte reste affiché`);
      report.titles.push({ where, shown, start: start.slice(0, 50) });
    }
    await shoot(p, `note-${device}-${scheme}`);

    // Extraits : bloc des épinglées et résultats de recherche.
    for (const route of ["/app/space/domaine-2", "/app/search?q=fictif", "/app/search?q=courses", "/app/search?q=veille"]) {
      await p.goto(url + route);
      const rows = await p.evaluate(() =>
        [...document.querySelectorAll("ul.notes > li")].map((li) => ({
          title: li.querySelector(".nt").textContent.replace(/…$/, "").trim(),
          excerpts: [...li.querySelectorAll(".excerpt")].map((e) => e.textContent.trim()),
        })),
      );
      assert.ok(rows.length > 0, `${where} ${route} : au moins un résultat`);
      for (const row of rows) for (const text of row.excerpts) assert.ok(!text.startsWith(row.title), `${where} ${route} : extrait qui répète « ${row.title} »`);
    }
    await shoot(p, `recherche-${device}-${scheme}`);

    // 3. Liste des espaces défilée sur ordinateur : aucune ligne coupée sous l'en-tête opaque.
    if (device === "ordinateur") {
      await p.goto(`${url}/app`);
      const max = await p.evaluate(() => { const n = document.querySelector("nav.tree"); return n.scrollHeight - n.clientHeight; });
      assert.ok(max > 100, `${where} : la liste défile (${max})`);
      for (const target of [0, 37, 150, 333, Math.round(max / 2) + 7, max]) {
        await p.evaluate((y) => { document.querySelector("nav.tree").scrollTop = y; }, target);
        await p.waitForTimeout(300);
        const g = await p.evaluate(treeGeometry);
        assert.equal(g.cut, 0, `${where} : ligne coupée en haut après défilement de ${target} ${JSON.stringify(g)}`);
        assert.equal(g.headAlpha, 1, `${where} : en-tête opaque ${JSON.stringify(g)}`);
        assert.equal(g.headPosition, "sticky", `${where} : en-tête fixe ${JSON.stringify(g)}`);
        assert.equal(g.headCoversRows, false, `${where} : l'en-tête ne recouvre aucune ligne ${JSON.stringify(g)}`);
        report.tree.push({ where, target, ...g });
      }
      if (shots) await p.screenshot({ path: join(shots, `liste-espaces-defilee-${scheme}.png`), clip: { x: 0, y: 0, width: 520, height: 900 } });
    }
    await context.close();
  }
  await browser.close();
  console.log(JSON.stringify(report));
  console.log("ok : compteurs égaux, titres jamais répétés, liste des espaces sans ligne coupée en clair et en sombre");
} finally {
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

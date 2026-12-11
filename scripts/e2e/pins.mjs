// SPDX-License-Identifier: AGPL-3.0-only
// Bout en bout des notes épinglées d'un espace, ordinateur et téléphone, données inventées.
//
//   node pins.mjs ../../target/debug/arcula      (SHOTS=dossier garde des captures)
import { spawn, execFileSync } from "node:child_process";
import { rmSync, mkdtempSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");
const binary = resolve(process.argv[2] || "../../target/debug/arcula");
const port = Number(process.env.E2E_PORT || 18799);
const url = `http://127.0.0.1:${port}`;
const shots = process.env.SHOTS;
const dir = mkdtempSync(join(tmpdir(), "arcula-pins-"));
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

try {
  if (shots) mkdirSync(shots, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  const desktop = await browser.newContext({ viewport: { width: 1280, height: 800 }, locale: "fr-FR" });
  let page = await desktop.newPage();
  await page.goto(url + "/");
  await page.fill('form[action="/onboarding"] input[name="account"]', "essai");
  const accept = page.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await page.click('form[action="/onboarding"] button[type="submit"]');
  await page.waitForLoadState("networkidle");
  key = cli("key", "create", "essai", "--label", "e2e").match(/\b[A-Za-z0-9_-]{32,}\b/)[0];

  const todo = await tool("memory_write", { space: "maison", title: "À faire d'exemple", body: "acheter du pain\nappeler le plombier", tags: ["todo"], pinned: true });
  const todoId = todo.note.id;
  await tool("memory_write", { space: "maison", title: "Contrôles d'exemple", body: "tension, poids, glycémie", pinned: true });
  for (let i = 1; i <= 6; i++) await tool("memory_write", { space: "maison", title: `Note libre ${i}`, body: `contenu ${i}` });
  // Mettre à jour sans parler de l'épingle ne la retire pas.
  await tool("memory_write", { space: "maison", note_id: todoId, title: "À faire d'exemple", body: "acheter du pain\nappeler le plombier\nranger", tags: ["todo"] });

  // L'ordinateur reprend la session créée à l'accueil : on se connecte avec le même contexte.
  const shoot = async (p, name) => { if (shots) await p.screenshot({ path: join(shots, `${name}.png`), fullPage: true }); };
  await page.goto(`${url}/app/space/maison`);
  const block = page.locator("details#pinned");
  await block.waitFor();
  assert.equal(await block.locator("li").count(), 2);
  assert.ok((await block.innerText()).includes("ranger"), "l'aperçu montre la note à jour");
  const order = await page.evaluate(() => {
    const pins = document.querySelector("details#pinned").getBoundingClientRect().top;
    const feed = [...document.querySelectorAll("ul.notes")].pop().getBoundingClientRect().top;
    return pins < feed;
  });
  assert.ok(order, "le bloc est avant le fil");
  await shoot(page, "epinglees-ordinateur");

  // Replier : le choix est mémorisé au rechargement.
  await block.locator("summary").click();
  await page.waitForFunction(() => localStorage.getItem("arcula.pinned.open") === "0");
  await page.reload();
  assert.equal(await page.locator("details#pinned").evaluate((d) => d.open), false);
  await page.locator("details#pinned summary").click();
  assert.equal(await page.locator("details#pinned").evaluate((d) => d.open), true);
  await page.waitForFunction(() => localStorage.getItem("arcula.pinned.open") === "1");

  // Désépingler depuis le bloc, épingler depuis la note.
  await page.locator("details#pinned li", { hasText: "Contrôles" }).getByRole("button", { name: "Désépingler" }).click();
  await page.waitForURL(/\/app\/space\/maison/);
  assert.equal(await page.locator("details#pinned li").count(), 1);
  await page.getByRole("link", { name: "Contrôles d'exemple" }).click();
  await page.getByRole("button", { name: "Épingler" }).click();
  await page.waitForURL(/\/app\/note\//);
  await page.goto(`${url}/app/space/maison`);
  assert.equal(await page.locator("details#pinned li").count(), 2);

  // Téléphone : même rendu, même session.
  const phone = await browser.newContext({ viewport: { width: 390, height: 844 }, locale: "fr-FR", deviceScaleFactor: 2, hasTouch: true, storageState: await desktop.storageState() });
  const mobile = await phone.newPage();
  await mobile.goto(`${url}/app/space/maison`);
  await mobile.locator("details#pinned").waitFor();
  assert.equal(await mobile.locator("details#pinned li").count(), 2);
  const overflow = await mobile.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);
  if (overflow) console.log(await mobile.evaluate(() => [...document.querySelectorAll("body *")].filter((e) => e.getBoundingClientRect().right > window.innerWidth + 1).slice(0, 6).map((e) => e.tagName + "." + e.className + " " + Math.round(e.getBoundingClientRect().right))));
  assert.equal(overflow, false, "pas de défilement horizontal sur téléphone");
  await shoot(mobile, "epinglees-iphone");
  await browser.close();
  console.log("ok : épinglées (bloc, aperçu, repli mémorisé, épingler et désépingler, ordinateur et téléphone)");
} finally {
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

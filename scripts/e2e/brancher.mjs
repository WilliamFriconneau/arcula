// SPDX-License-Identifier: AGPL-3.0-only
// Bout en bout du tutoriel « Brancher Arcula à votre IA », ordinateur et téléphone, données inventées.
//
//   node brancher.mjs ../../target/debug/arcula      (SHOTS=dossier garde des captures)
import { spawn, execFileSync } from "node:child_process";
import { rmSync, mkdtempSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");
const binary = resolve(process.argv[2] || "../../target/debug/arcula");
const port = Number(process.env.E2E_PORT || 18797);
const url = `http://127.0.0.1:${port}`;
const shots = process.env.SHOTS;
const dir = mkdtempSync(join(tmpdir(), "arcula-brancher-"));
const env = { ...process.env, ARCULA_DB: join(dir, "arcula.db"), ARCULA_DATA_DIR: dir };
execFileSync(binary, ["init"], { env });
const server = spawn(binary, ["serve", "--bind", `127.0.0.1:${port}`], { env, stdio: ["ignore", "ignore", "inherit"] });
await new Promise((r) => setTimeout(r, 1500));
let browser;

try {
  if (shots) mkdirSync(shots, { recursive: true });
  browser = await chromium.launch({ headless: true });
  const owner = await browser.newContext({ locale: "fr-FR" });
  const first = await owner.newPage();
  await first.goto(url + "/");
  await first.fill('form[action="/onboarding"] input[name="account"]', "essai");
  const accept = first.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await first.click('form[action="/onboarding"] button[type="submit"]');
  await first.waitForLoadState("networkidle");
  assert.ok(await first.locator('a[href="/brancher"]').count(), "lien depuis la fin de la configuration");

  for (const [name, viewport] of [["ordinateur", { width: 1280, height: 800 }], ["telephone", { width: 390, height: 844 }]]) {
    // Sans session : la page se lit depuis l'accueil.
    const context = await browser.newContext({ viewport, locale: "fr-FR" });
    const page = await context.newPage();
    await page.goto(url + "/");
    await page.click('a[href="/brancher"]');
    await page.waitForLoadState("networkidle");
    assert.equal(await page.locator("h1").innerText(), "Brancher Arcula à votre IA");
    assert.ok((await page.locator("body").innerText()).includes(`${url}/mcp`), "adresse de l'instance");
    const images = await page.evaluate(async () => {
      const all = [...document.images].filter((i) => i.src.includes("/brancher/"));
      await Promise.all(all.map((i) => i.decode()));
      return all.length;
    });
    assert.equal(images, 2, "captures affichées");
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth), false, `débordement ${name}`);
    if (shots) await page.screenshot({ path: join(shots, `brancher-${name}.png`), fullPage: true });
    await context.close();
  }
  for (const path of ["/account", "/connexions"]) {
    await first.goto(url + path);
    assert.ok(await first.locator('a[href="/brancher"]').count(), `lien depuis ${path}`);
  }
  console.log("brancher : ordinateur et téléphone OK");
} finally {
  await browser?.close();
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

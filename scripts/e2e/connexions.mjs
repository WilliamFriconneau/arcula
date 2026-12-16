// SPDX-License-Identifier: AGPL-3.0-only
// Connexions : les tableaux des clés et de l'historique tiennent dans leur conteneur à 1280 px
// et en cartes à 390 px, sans bouton coupé. Données inventées, instance jetable.
//
//   node connexions.mjs ../../target/debug/arcula      (SHOTS=dossier garde des captures)
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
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
// AVANT=1 : mesure sans échouer, pour photographier une version sans le correctif.
const soft = process.env.AVANT ? (ok, message) => { if (!ok) console.log("constat :", message); } : assert.ok;
const dir = mkdtempSync(join(tmpdir(), "arcula-connexions-"));
const env = { ...process.env, ARCULA_DB: join(dir, "arcula.db"), ARCULA_DATA_DIR: dir };
execFileSync(binary, ["init"], { env });
const server = spawn(binary, ["serve", "--bind", `127.0.0.1:${port}`], { env, stdio: ["ignore", "ignore", "inherit"] });
await new Promise((r) => setTimeout(r, 1500));
let browser;

try {
  if (shots) mkdirSync(shots, { recursive: true });
  browser = await chromium.launch({ headless: true });
  const context = await browser.newContext({ locale: "fr-FR", viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  await page.goto(url + "/");
  await page.fill('form[action="/onboarding"] input[name="account"]', "essai");
  const accept = page.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await page.click('form[action="/onboarding"] button[type="submit"]');
  await page.waitForLoadState("networkidle");

  // Des clés de formes différentes, noms longs compris.
  await page.goto(url + "/connexions");
  const names = [
    "Assistant du bureau de la direction commerciale",
    "Téléphone de démonstration",
    "Clé ancienne à faire expirer",
    "Clé à révoquer",
  ];
  for (const name of names) {
    await page.goto(url + "/connexions");
    await page.click('#cles-api [data-open="nouvelle-cle"]');
    await page.fill('form[action="/account/keys"] input[name="name"]', name);
    await page.selectOption('form[action="/account/keys"] select[name="expiry"]', "90");
    await page.click('form[action="/account/keys"] button[type="submit"]');
    await page.waitForLoadState("networkidle");
  }
  // Une clé révoquée par le formulaire ; une clé expirée par la base de l'instance jetable.
  await page.goto(url + "/connexions");
  const revoke = page.locator('tr', { hasText: "Clé à révoquer" }).locator('form[action="/account/keys/revoke"] button');
  await revoke.click();
  await page.waitForLoadState("networkidle");
  execFileSync("python3", ["-I", "-c",
    "import sqlite3,sys,time; c=sqlite3.connect(sys.argv[1]); c.execute(\"update api_keys set expires_at=? where name=?\", (int(time.time())-86400, 'Clé ancienne à faire expirer')); c.commit()",
    join(dir, "arcula.db")]);

  for (const [name, viewport] of [["ordinateur", { width: 1280, height: 800 }], ["telephone", { width: 390, height: 844 }]]) {
    await page.setViewportSize(viewport);
    await page.goto(url + "/connexions");
    await page.evaluate(() => document.querySelectorAll("details").forEach((d) => (d.open = true)));
    if (shots) await page.screenshot({ path: join(shots, `connexions-${name}.png`), fullPage: true });
    const wraps = await page.evaluate(() =>
      [...document.querySelectorAll(".table-wrap")].map((w) => ({ label: w.getAttribute("aria-label"), scroll: w.scrollWidth, client: w.clientWidth })),
    );
    assert.ok(wraps.length >= 2, `tableaux des clés et de l'historique présents (${name})`);
    for (const w of wraps) soft(w.scroll <= w.client, `${name} : « ${w.label} » déborde (${w.scroll} > ${w.client})`);
    const page_overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth);
    soft(!page_overflow, `débordement de la page (${name})`);
    // Aucun bouton coupé : chaque bouton reste dans le cadre de son conteneur.
    const cut = await page.evaluate(() =>
      [...document.querySelectorAll(".table-wrap button")].filter((b) => {
        const wrap = b.closest(".table-wrap").getBoundingClientRect();
        const box = b.getBoundingClientRect();
        return box.right > wrap.right + 1 || box.left < wrap.left - 1;
      }).length,
    );
    soft(cut === 0, `boutons coupés (${name}) : ${cut}`);
  }
  // La clé expirée ne garde que « Renouveler la clé » ; les droits sont en français.
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(url + "/connexions");
  await page.evaluate(() => document.querySelectorAll("details").forEach((d) => (d.open = true)));
  const expired = page.locator("tr", { hasText: "Clé ancienne à faire expirer" });
  soft((await expired.locator('button:has-text("Révoquer")').count()) === 0, "clé expirée sans Révoquer");
  soft((await expired.locator('button:has-text("Renouveler la clé")').count()) === 1, "clé expirée : Renouveler");
  const revoked = page.locator("tr", { hasText: "Clé à révoquer" });
  soft((await revoked.locator("button").count()) === 0, "clé révoquée sans bouton");
  await page.goto(url + "/account");
  soft((await page.locator("nav, .side, aside").first().innerText().catch(() => "")).includes("Identifiants") || (await page.locator("body").innerText()).includes("Identifiants"), "menu du compte : Identifiants");
  await page.goto(url + "/connexions");
  await page.evaluate(() => document.querySelectorAll("details").forEach((d) => (d.open = true)));
  const text = await page.locator("body").innerText();
  for (const english of ["read write deposit", "health:health"]) soft(!text.includes(english), `texte anglais : ${english}`);
  console.log("connexions : 1280 px et 390 px OK");
} finally {
  await browser?.close();
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

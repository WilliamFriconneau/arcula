// SPDX-License-Identifier: AGPL-3.0-only
// Bout en bout des tableaux de bord dans un vrai navigateur, sur une instance jetable
// et des données inventées. Échoue sur un bloc en erreur, un texte anglais, un libellé
// brut, un titre coupé ou une saisie refusée.
//
//   cargo build && cd scripts/e2e && npm ci && npx playwright install chromium
//   node dashboards.mjs ../../target/debug/arcula
//
// SHOTS=dossier garde des captures (ordinateur et téléphone). NO_ASSERT=1 ne fait que les captures.
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import { dashboards, bases } from "./fixtures.mjs";

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");

const binary = resolve(process.argv[2] || "../../target/debug/arcula");
const port = Number(process.env.E2E_PORT || 18797);
const url = `http://127.0.0.1:${port}`;
const shots = process.env.SHOTS;
const strict = !process.env.NO_ASSERT;
const dir = mkdtempSync(join(tmpdir(), "arcula-e2e-"));
const env = { ...process.env, ARCULA_DB: join(dir, "arcula.db"), ARCULA_DATA_DIR: dir };
const failures = [];
const check = (ok, message) => { if (!ok && strict) failures.push(message); };

const cli = (...args) => execFileSync(binary, args, { env, encoding: "utf8" });
cli("init");
const server = spawn(binary, ["serve", "--bind", `127.0.0.1:${port}`], { env, stdio: ["ignore", "ignore", "inherit"] });

async function waitUp() {
  for (let i = 0; i < 100; i++) {
    try { await fetch(url + "/"); return; } catch { await new Promise((r) => setTimeout(r, 100)); }
  }
  throw new Error("serveur injoignable");
}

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

async function seed() {
  const ids = {};
  for (const space of new Set(dashboards.map((d) => d.space))) await tool("space_create", { name: space });
  for (const [name, base] of Object.entries(bases)) {
    ids[name] = (await tool("base_create", { space: base.space, name: base.name, columns: base.columns })).id;
    if (base.rows.length) await tool("base_add", { base: ids[name], rows: base.rows.map((values) => ({ values })) });
  }
  for (const dashboard of dashboards) {
    const manifest = { ...dashboard.manifest, cards: dashboard.manifest.cards.map((card) => ({ ...card, base: ids[card.base] })) };
    const stored = await tool("file_put", {
      space: dashboard.space, name: dashboard.file, mime: "application/json",
      base64: Buffer.from(JSON.stringify(manifest)).toString("base64"),
    });
    dashboard.id = stored.id;
  }
}

const ENGLISH = /\b(dashboards?|title|characters|required|invalid|unknown|needs|columns?|rows?|not found|error|null|undefined|true|false)\b/i;
// Mots qui trahissent un nom de colonne affiché tel quel (sans accent).
const RAW = /\b(duree|declencheur|seance|serie|series|sommeil h|intensite|categorie|etat|prevue|prevues|echauffement|frequence|energie|sante|recuperation)\b/i;

async function inspect(page, where) {
  const report = await page.evaluate(() => ({
    text: document.querySelector("main").innerText,
    labels: [...document.querySelectorAll("main th, main label, main .tl-k, main .kpi + p, main .legend li, main .dtile strong, main .dtile .when")].map((e) => e.textContent.trim()),
    errors: [...document.querySelectorAll("main .banner.err, main [data-type=error]")].map((e) => e.textContent.trim()),
    // Un mot coupé au milieu dans une cellule : plus de lignes à l'écran que de mots.
    crushed: [...document.querySelectorAll("main th, main td")].filter((cell) => {
      const range = document.createRange();
      range.selectNodeContents(cell);
      const lines = new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size;
      return lines > cell.textContent.trim().split(/\s+/).length;
    }).map((cell) => cell.textContent.trim()),
    tab: document.querySelector("nav.tabs a[aria-current=page]")?.textContent.trim() || "",
    overflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
  }));
  check(report.errors.length === 0, `${where} : bloc en erreur : ${report.errors.join(" | ")}`);
  check(!/ne peut pas être affiché|Bloc non pris en charge|illisible/.test(report.text), `${where} : message d'erreur affiché`);
  const english = report.text.match(ENGLISH);
  check(!english, `${where} : texte anglais « ${english?.[0]} »`);
  for (const label of report.labels) {
    check(!/_/.test(label) && !RAW.test(label) && !/^[a-zà-ÿ]/.test(label), `${where} : libellé brut « ${label} »`);
  }
  check(report.crushed.length === 0, `${where} : mots écrasés dans un tableau : ${report.crushed.slice(0, 3).join(", ")}`);
  check(report.tab === "Tableaux", `${where} : onglet actif « ${report.tab} »`);
  check(report.overflow <= 0, `${where} : la page déborde de ${report.overflow}px`);
  return report.text;
}

async function shoot(page, name) {
  if (shots) await page.screenshot({ path: join(shots, `${name}.png`), fullPage: true });
}

// Remplit tous les champs d'un formulaire avec une valeur du bon type.
async function fill(form) {
  for (const field of await form.locator("input:not([type=hidden]), select").all()) {
    const type = await field.evaluate((e) => (e.tagName === "SELECT" ? "select" : e.type));
    if (type === "select") await field.selectOption("1");
    else if (type === "date") await field.fill("2026-01-20");
    else if (type === "time") await field.fill("08:30");
    else if (type === "number") await field.fill("3");
    else await field.fill("essai");
  }
}

try {
  await waitUp();
  if (shots) mkdirSync(shots, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, locale: "fr-FR", colorScheme: "dark" });
  const page = await context.newPage();
  await page.goto(url + "/");
  await page.fill('form[action="/onboarding"] input[name="account"]', "essai");
  const accept = page.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await page.click('form[action="/onboarding"] button[type="submit"]');
  await page.waitForLoadState("networkidle");
  key = cli("key", "create", "essai", "--label", "e2e").match(/\b[A-Za-z0-9_-]{32,}\b/)[0];
  await seed();

  for (const [device, viewport] of [["ordinateur", { width: 1440, height: 900 }], ["telephone", { width: 390, height: 844 }]]) {
    await page.setViewportSize(viewport);
    await page.goto(url + "/app/dashboards");
    const home = await inspect(page, `accueil (${device})`);
    check((await page.locator(".dtile:not(.tasks)").count()) === dashboards.length, `accueil : ${dashboards.length} tuiles attendues`);
    check((await page.locator(".dtile.tasks").count()) > 0, "accueil : tableau des tâches d'un coffre attendu");
    for (const dashboard of dashboards) check(home.includes(dashboard.manifest.title), `accueil : titre « ${dashboard.manifest.title} » absent`);
    await shoot(page, `${device}-accueil`);
    for (const dashboard of dashboards) {
      const name = dashboard.file.replace(".dashboard.json", "");
      const where = `${name} (${device})`;
      const response = await page.goto(`${url}/app/dashboard/${dashboard.space}/${dashboard.id}`);
      check(response.status() === 200, `${where} : réponse ${response.status()}`);
      const text = await inspect(page, where);
      const crumbs = await page.locator(".crumbs").allInnerTexts();
      check(crumbs[0] === `Tableaux de bord › ${dashboard.manifest.title}`, `${where} : fil d'Ariane « ${crumbs[0]} »`);
      // Chaque titre est affiché en entier, coupé seulement en titre et sous-titre.
      for (const card of dashboard.manifest.cards) {
        const [head, ...rest] = card.title.split(" · ");
        check(text.includes(head) && text.includes(rest.join(" · ")), `${where} : titre incomplet « ${card.title.slice(0, 60)}… »`);
      }
      await shoot(page, `${device}-${name}`);
    }
  }

  await page.setViewportSize({ width: 390, height: 844 });
  for (const dashboard of strict ? dashboards : []) {
    const address = `${url}/app/dashboard/${dashboard.space}/${dashboard.id}`;
    const expected = dashboard.manifest.cards.filter((card) => card.type === "entry").length;
    await page.goto(address);
    check((await page.locator("form.entry-form").count()) === expected, `${dashboard.file} : ${expected} formulaires attendus`);
    for (let i = 0; i < expected; i++) {
      await page.goto(address);
      const details = page.locator("details:has(form.entry-form)").nth(i);
      if ((await details.getAttribute("open")) === null) await details.locator("summary").click();
      const form = details.locator("form.entry-form");
      await fill(form);
      await form.locator("button[type=submit]").click();
      await page.waitForLoadState("networkidle");
      check((await page.getByText("Ligne enregistrée.").count()) === 1, `${dashboard.file} : saisie ${i + 1} non enregistrée`);
      await inspect(page, `${dashboard.file} après saisie`);
    }
  }
  await browser.close();
} finally {
  server.kill();
  if (failures.length) console.error(failures.join("\n"));
  rmSync(dir, { recursive: true, force: true });
}

if (failures.length) {
  process.exit(1);
}
console.log(`ok : ${dashboards.length} tableaux de bord, accueil, saisies`);

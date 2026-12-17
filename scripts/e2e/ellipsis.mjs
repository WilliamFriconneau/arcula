// SPDX-License-Identifier: AGPL-3.0-only
// Bout en bout des titres longs : titres de notes et libellés d'espaces sur une ligne avec
// points de suspension, compteur aligné à droite, aucun défilement horizontal, police Geist,
// et création d'une note par le formulaire. Ordinateur et téléphone, données inventées.
//
//   node ellipsis.mjs ../../target/debug/arcula      (SHOTS=dossier garde des captures)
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
const dir = mkdtempSync(join(tmpdir(), "arcula-ellipsis-"));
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

const LONG_LABEL = "Outillage d'exemple (coffre, intégration continue, poste de développement, sauvegardes)";
const FIRST_LINE = "Compte rendu d'exemple : réunion du lundi sur le planning, les congés et la suite (semaine 12, 14 h 30)";
const AUTO_TITLE = [...FIRST_LINE].slice(0, 80).join("");

// Mesures au DOM : chaque titre de note et le libellé long tiennent sur une ligne avec ellipse.
const measure = (label) => {
  const cs = (el) => getComputedStyle(el);
  const titles = [...document.querySelectorAll("ul.notes .nt")].map((el) => ({
    text: el.textContent,
    textOverflow: cs(el).textOverflow,
    whiteSpace: cs(el).whiteSpace,
    overflow: cs(el).overflowX,
    lines: Math.round(el.getBoundingClientRect().height / parseFloat(cs(el).lineHeight)),
    scrollWidth: el.scrollWidth,
    clientWidth: el.clientWidth,
  }));
  const span = [...document.querySelectorAll(".tree .t")].find((el) => el.textContent === label);
  let tree = null;
  if (span && span.getBoundingClientRect().width > 0) {
    const li = span.closest("li");
    const count = li.querySelector(":scope > .count");
    const a = span.getBoundingClientRect(), c = count.getBoundingClientRect(), row = li.getBoundingClientRect();
    tree = {
      textOverflow: cs(span).textOverflow,
      whiteSpace: cs(span).whiteSpace,
      scrollWidth: span.scrollWidth,
      clientWidth: span.clientWidth,
      sameLine: Math.abs((a.top + a.bottom) / 2 - (c.top + c.bottom) / 2) < 4,
      countRightGap: Math.round(row.right - c.right),
      countAfterLabel: c.left >= a.right - 1,
    };
  }
  return {
    titles,
    tree,
    pageScrollWidth: document.documentElement.scrollWidth,
    pageClientWidth: document.documentElement.clientWidth,
    font: cs(document.body).fontFamily,
    geistLoaded: document.fonts.check('16px "Geist"'),
  };
};

const checkTitles = (m, where) => {
  assert.ok(m.titles.length > 0, `${where} : des titres de notes`);
  for (const t of m.titles) {
    assert.equal(t.textOverflow, "ellipsis", `${where} : ellipse sur « ${t.text} »`);
    assert.equal(t.whiteSpace, "nowrap", `${where} : une ligne pour « ${t.text} »`);
    assert.equal(t.overflow, "hidden", `${where} : débordement caché pour « ${t.text} »`);
    assert.equal(t.lines, 1, `${where} : « ${t.text} » sur une seule ligne`);
  }
  assert.ok(m.pageScrollWidth <= m.pageClientWidth, `${where} : pas de défilement horizontal (${m.pageScrollWidth} > ${m.pageClientWidth})`);
  assert.ok(/^"?Geist/.test(m.font), `${where} : police Geist (${m.font})`);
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

  await tool("space_create", { name: "projets", label: "Projets" });
  await tool("space_create", { name: "outillage", label: LONG_LABEL, parent: "projets" });
  for (let i = 1; i <= 17; i++) await tool("memory_write", { space: "outillage", title: `Note courte ${i}`, body: `contenu ${i}` });
  await tool("memory_write", { space: "outillage", title: AUTO_TITLE, body: `${FIRST_LINE}\nDétail inventé.` });
  const shoot = async (p, name) => { if (shots) await p.screenshot({ path: join(shots, `${name}.png`), scale: "css" }); };

  // Ordinateur : accueil, libellé long dans la barre des espaces.
  await page.goto(`${url}/app`);
  await page.evaluate(() => document.fonts.ready);
  let m = await page.evaluate(measure, LONG_LABEL);
  checkTitles(m, "accueil ordinateur");
  assert.ok(m.geistLoaded, "Geist chargée");
  const cut = m.titles.find((t) => t.text.startsWith("Compte rendu d'exemple"));
  assert.ok(cut.text.endsWith("…") && FIRST_LINE.startsWith(cut.text.slice(0, -1)), `titre coupé au mot avec « … » : ${cut.text}`);
  assert.ok(cut.scrollWidth <= cut.clientWidth || cut.textOverflow === "ellipsis");
  assert.ok(m.tree, "libellé long visible dans la barre des espaces");
  assert.equal(m.tree.textOverflow, "ellipsis");
  assert.equal(m.tree.whiteSpace, "nowrap");
  assert.ok(m.tree.scrollWidth > m.tree.clientWidth, "le libellé long est bien raccourci");
  assert.ok(m.tree.sameLine, "compteur sur la même ligne que le libellé");
  assert.ok(m.tree.countAfterLabel && m.tree.countRightGap <= 2, `compteur aligné à droite (écart ${m.tree.countRightGap})`);
  await shoot(page, "accueil-ordinateur");
  console.log("ordinateur", JSON.stringify({ titre: cut, espace: m.tree }));

  // Vue d'un espace et recherche : mêmes titres sur une ligne.
  await page.goto(`${url}/app/space/outillage`);
  checkTitles(await page.evaluate(measure, LONG_LABEL), "espace ordinateur");
  await page.goto(`${url}/app/search?q=exemple`);
  checkTitles(await page.evaluate(measure, LONG_LABEL), "recherche ordinateur");

  // Formulaire « Nouvelle note » sur cette base de test : la note est créée puis affichée.
  await page.goto(`${url}/app/new`);
  await page.selectOption("select#space", "outillage");
  await page.fill("input#title", "Note créée par le formulaire");
  await page.fill("textarea#body", "Texte inventé.");
  await page.click('form.note-form button[type="submit"]');
  await page.waitForURL(/\/app\/note\/outillage\//);
  assert.equal((await page.locator(".mem-main > h1").innerText()).trim(), "Note créée par le formulaire");

  // Téléphone : même session, accueil puis tiroir des espaces ouvert.
  const phone = await browser.newContext({ viewport: { width: 390, height: 844 }, locale: "fr-FR", deviceScaleFactor: 2, isMobile: true, hasTouch: true, storageState: await desktop.storageState() });
  const mobile = await phone.newPage();
  for (const path of ["/app", "/app/space/outillage", "/app/search?q=exemple"]) {
    await mobile.goto(url + path);
    checkTitles(await mobile.evaluate(measure, LONG_LABEL), `téléphone ${path}`);
  }
  for (const path of ["/app/new", (await page.url()).replace(url, "")]) {
    await mobile.goto(url + path);
    const width = await mobile.evaluate(() => [document.documentElement.scrollWidth, document.documentElement.clientWidth]);
    assert.ok(width[0] <= width[1], `téléphone ${path} : pas de défilement horizontal (${width})`);
  }
  await mobile.goto(`${url}/app`);
  const feed = mobile.getByRole("region", { name: "Fil des notes" });
  assert.match(await feed.locator(".note-day time").first().getAttribute("datetime"), /^\d{4}-\d{2}-\d{2}$/);
  const noteLinks = feed.locator("ul.notes li > a");
  const hrefs = () => noteLinks.evaluateAll(links => links.map(link => link.getAttribute("href")));
  const firstBatch = await hrefs();
  assert.equal(firstBatch.length, 15);
  const firstLink = await feed.locator("ul.notes li > a").first().boundingBox();
  assert.ok(firstLink.height >= 44 && firstLink.y + firstLink.height <= 844, "première note visible et accessible au toucher");
  await shoot(mobile, "accueil-telephone");

  // Un lien ordinaire fonctionne au clavier et place le focus au début de la suite.
  const older = feed.getByRole("link", { name: "Afficher les notes précédentes" });
  await older.scrollIntoViewIfNeeded();
  const nextBox = await older.boundingBox();
  assert.ok(nextBox.height >= 44, "lien de suite accessible au toucher");
  await older.focus();
  const batchResponse = mobile.waitForResponse(r => r.url().includes("fragment=1") && r.ok());
  await older.press("Enter");
  assert.doesNotMatch(await (await batchResponse).text(), /<html/);
  await feed.getByRole("status").filter({ hasText: "Notes précédentes affichées." }).waitFor();
  assert.equal(new URL(mobile.url()).pathname + new URL(mobile.url()).search, "/app");
  const allLinks = await hrefs();
  assert.equal(allLinks.length, 19);
  assert.equal(new Set(allLinks).size, allLinks.length);
  assert.deepEqual(allLinks.slice(0, firstBatch.length), firstBatch);
  const dateHeaders = await feed.locator(".note-day time").evaluateAll(nodes => nodes.map(n => n.dateTime));
  assert.equal(new Set(dateHeaders).size, dateHeaders.length);
  assert.equal(await mobile.evaluate(() => document.activeElement.querySelector("a").getAttribute("href")), allLinks[15]);
  const resumedId = await mobile.evaluate(() => document.activeElement.id);
  assert.match(resumedId, /^feed-note-/);
  await mobile.keyboard.press("Tab");
  assert.equal(await mobile.evaluate(() => document.activeElement.getAttribute("href")), allLinks[15]);
  assert.equal(await older.count(), 0);
  await mobile.keyboard.press("Enter");
  await mobile.waitForURL("**/app/note/**");
  await mobile.goBack();
  assert.ok(new URL(mobile.url()).searchParams.has("before"));
  assert.equal(new URL(mobile.url()).hash, "#" + resumedId);
  await mobile.waitForFunction(id => document.activeElement.id === id, resumedId);
  assert.equal(await mobile.evaluate(() => document.activeElement.querySelector("a").getAttribute("href")), allLinks[15]);

  const fallback = await browser.newContext({ javaScriptEnabled: false, locale: "fr-FR", storageState: await desktop.storageState() });
  const plain = await fallback.newPage();
  await plain.goto(url + "/app");
  await plain.getByRole("link", { name: "Afficher les notes précédentes" }).click();
  assert.equal(await plain.locator(".note-feed ul.notes li").count(), 4);
  await plain.getByRole("link", { name: "Revenir au début du fil" }).click();
  assert.equal(await plain.locator(".note-feed ul.notes li").count(), 15);
  await fallback.close();

  await mobile.locator(".tree-drawer summary").click();
  m = await mobile.evaluate(measure, LONG_LABEL);
  assert.ok(m.tree && m.tree.sameLine && m.tree.textOverflow === "ellipsis", `téléphone : libellé long sur une ligne (${JSON.stringify(m.tree)})`);

  // Cibles tactiles : recherche, bulle du compte, liens du menu et déconnexion d'au moins 44 px.
  const cible = await mobile.evaluate(() => {
    const r = (sel) => { const el = document.querySelector(sel); return el ? { w: Math.round(el.getBoundingClientRect().width), h: Math.round(el.getBoundingClientRect().height) } : null; };
    return { find: r(".find input"), bulle: r(".acct > summary") };
  });
  assert.ok(cible.find && cible.find.h >= 44, `téléphone : champ de recherche ≥ 44 px (${JSON.stringify(cible.find)})`);
  assert.ok(cible.bulle && cible.bulle.w >= 44 && cible.bulle.h >= 44, `téléphone : bulle du compte ≥ 44 × 44 px (${JSON.stringify(cible.bulle)})`);
  await mobile.locator(".acct > summary").click();
  const menu = await mobile.evaluate(() => {
    const liens = [...document.querySelectorAll(".acct-menu a")].map((a) => Math.round(a.getBoundingClientRect().height));
    const out = document.querySelector(".acct-out");
    return { liens, out: out ? Math.round(out.getBoundingClientRect().height) : null };
  });
  assert.ok(menu.liens.length >= 1 && menu.liens.every((h) => h >= 44), `téléphone : liens du menu du compte ≥ 44 px (${menu.liens})`);
  assert.ok(menu.out >= 44, `téléphone : déconnexion ≥ 44 px (${menu.out})`);
  await mobile.locator(".acct > summary").click();
  console.log("téléphone", JSON.stringify({ espace: m.tree }));
  await browser.close();
  console.log("ok : titres longs (notes, espaces), compteur à droite, pas de défilement, Geist, formulaire de note");
} finally {
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

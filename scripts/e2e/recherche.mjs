// SPDX-License-Identifier: AGPL-3.0-only
// Bout en bout de la recherche : le jeton anti-CSRF ne doit pas finir dans
// l'adresse (historique, référent, journaux), et les formulaires qui modifient
// quelque chose doivent continuer de le porter.
//
//   node recherche.mjs ../../target/debug/arcula      (SHOTS=dossier garde les captures)
import { spawn, execFileSync } from "node:child_process";
import { rmSync, mkdtempSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");
const binary = resolve(process.argv[2] || "../../target/debug/arcula");
const port = Number(process.env.E2E_PORT || 18807);
const url = `http://127.0.0.1:${port}`;
const shots = process.env.SHOTS;
const dir = mkdtempSync(join(tmpdir(), "arcula-recherche-"));
const env = { ...process.env, ARCULA_DB: join(dir, "arcula.db"), ARCULA_DATA_DIR: dir };
const cli = (...args) => execFileSync(binary, args, { env, encoding: "utf8" });
cli("init");
const server = spawn(binary, ["serve", "--bind", `127.0.0.1:${port}`], { env, stdio: ["ignore", "ignore", "inherit"] });
await new Promise((r) => setTimeout(r, 1500));

let key;
let browser;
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

// Combien de formulaires de la page portent le jeton, et combien n'en portent pas.
const forms = () => ({
  posts: [...document.querySelectorAll("form")].filter((f) => (f.getAttribute("method") || "").toLowerCase() !== "get").length,
  postsWithToken: [...document.querySelectorAll("form")]
    .filter((f) => (f.getAttribute("method") || "").toLowerCase() !== "get")
    .filter((f) => f.querySelector("input[name=csrf]")).length,
  getsWithToken: [...document.querySelectorAll("form")]
    .filter((f) => (f.getAttribute("method") || "").toLowerCase() === "get")
    .filter((f) => f.querySelector("input[name=csrf]")).length,
});

try {
  if (shots) mkdirSync(shots, { recursive: true });
  browser = await chromium.launch({ headless: true });
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, locale: "fr-FR" });
  const page = await context.newPage();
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

  await tool("space_create", { name: "atelier", label: "Atelier d'exemple" });
  await tool("memory_write", {
    space: "atelier",
    title: "Note de recherche d'exemple",
    body: "Le mot recherche apparaît dans cette note inventée.",
    tags: ["essai"],
  });

  // 1. La recherche depuis la barre ne laisse pas le jeton dans l'adresse.
  await page.goto(url + "/app");
  const before = await page.evaluate(forms);
  await page.fill('form.find input[name="q"]', "recherche");
  await page.press('form.find input[name="q"]', "Enter");
  await page.waitForLoadState("networkidle");
  const after = new URL(page.url());
  const keys = [...after.searchParams.keys()];
  if (shots) await page.screenshot({ path: join(shots, "recherche-apres.png") });

  // 2. Les formulaires qui écrivent portent toujours le jeton.
  const failures = [];
  if (before.getsWithToken) failures.push(`un formulaire GET porte déjà le jeton avant l'envoi (${before.getsWithToken})`);
  if (keys.includes("csrf")) failures.push(`l'adresse de recherche contient csrf : ${after.pathname}${after.search}`);
  if (after.pathname !== "/app/search") failures.push(`la recherche n'a pas ouvert /app/search (${after.pathname})`);
  if (after.searchParams.get("q") !== "recherche") failures.push(`la recherche a perdu son mot (${after.searchParams.get("q")})`);
  if (before.posts > 0 && before.postsWithToken !== before.posts) {
    failures.push(`${before.posts - before.postsWithToken} formulaire(s) qui écrivent sans jeton`);
  }
  const results = await page.locator("ul.notes li").count();
  if (results < 1) failures.push("aucun résultat affiché pour une note qui contient le mot");

  assert.deepEqual(failures, [], failures.join(" ; "));
  console.log("recherche sans jeton dans l'adresse : ok");
} finally {
  await browser?.close();
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

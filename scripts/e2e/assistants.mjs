// SPDX-License-Identifier: AGPL-3.0-only
// Connexions : la liste des assistants, leurs fenêtres, l'état « Connecté » et le retrait d'un
// accès, sur ordinateur et téléphone. Données inventées, instance jetable.
//
//   node assistants.mjs ../../target/debug/arcula      (SHOTS=dossier garde des captures,
//   E2E_BROWSER=webkit choisit le moteur, E2E_BROWSER_WS un navigateur déjà lancé,
//   E2E_PUBLIC_URL=http://127.0.0.1:PORT exerce l'avertissement d'adresse non publique)
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const require = createRequire(import.meta.url);
const playwright = require(process.env.PLAYWRIGHT_PATH || "playwright");
const engine = playwright[process.env.E2E_BROWSER || "chromium"];
const binary = resolve(process.argv[2] || "../../target/debug/arcula");
const port = Number(process.env.E2E_PORT || 18796);
const url = `http://127.0.0.1:${port}`;
const address = process.env.E2E_PUBLIC_URL || "https://memoire.example.org";
// « ne peut pas joindre » s'affiche quand l'adresse n'est pas joignable depuis internet (https public, sans port).
const warnExpected = !/^https:\/\/[a-z0-9-]+(\.[a-z0-9-]+)+(:443)?$/.test(address);
const shots = process.env.SHOTS;
const dir = mkdtempSync(join(tmpdir(), "arcula-assistants-"));
const env = { ...process.env, ARCULA_DB: join(dir, "arcula.db"), ARCULA_DATA_DIR: dir, ARCULA_PUBLIC_URL: address };
execFileSync(binary, ["init"], { env });
const server = spawn(binary, ["serve", "--bind", `127.0.0.1:${port}`], { env, stdio: ["ignore", "ignore", "inherit"] });
await new Promise((r) => setTimeout(r, 1500));
const connect = (name, redirect, scopes = "read write") =>
  execFileSync("python3", ["-I", "-c",
    `import sqlite3,sys,time,uuid
c=sqlite3.connect(sys.argv[1],timeout=10); n=int(time.time()); i="arcula_"+uuid.uuid4().hex
c.execute("insert into oauth_clients(client_id,name,redirect_uris,created_at) values(?,?,?,?)",(i,sys.argv[2],sys.argv[3],n))
c.execute("insert into oauth_tokens(token_hash,kind,client_id,account,scopes,created_at,expires_at,last_used_at) values(?,?,?,?,?,?,?,?)",(uuid.uuid4().hex,"access",i,"essai",sys.argv[4],n-5*86400,n+86400,n))
c.commit()`, join(dir, "arcula.db"), name, redirect, scopes]);
const ids = ["claude", "chatgpt", "claude-code", "codex", "mistral", "gemini", "vscode", "autre"];
let browser;

try {
  if (shots) mkdirSync(shots, { recursive: true });
  const remote = process.env.E2E_BROWSER_WS; // navigateur dans un conteneur, par exemple WebKit
  browser = remote ? await engine.connect(remote) : await engine.launch({ headless: true });
  const context = await browser.newContext({ locale: "fr-FR", viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  page.on("console", (message) => message.type() === "error" && errors.push(message.text()));
  await page.goto(url + "/");
  await page.fill('form[action="/onboarding"] input[name="account"]', "essai");
  const accept = page.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await page.click('form[action="/onboarding"] button[type="submit"]');
  await page.waitForLoadState("networkidle");

  const views = [
    ["ordinateur", 1280, 800, "light"], ["ordinateur", 1280, 800, "dark"],
    ["telephone", 390, 844, "light"], ["telephone", 390, 844, "dark"], ["etroit", 320, 640, "light"],
  ];
  const tour = async (state) => {
    for (const [device, width, height, colorScheme] of views) {
      const name = `${state}-${device}-${colorScheme}`;
      await page.setViewportSize({ width, height });
      await page.emulateMedia({ colorScheme });
      await page.goto(url + "/connexions");
      const shot = (what) => shots && page.screenshot({ path: join(shots, `${name}-${what}.png`) });
      await shot("liste");
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth), false, `débordement ${name}`);
      for (const id of [...ids, "nouvelle-cle"]) {
        const target = id === "nouvelle-cle" ? id : `connecter-${id}`;
        const button = page.locator(`:not(dialog *)[data-open="${target}"]`).first();
        await button.click();
        const dialog = page.locator(`#${target}`);
        assert.ok(await dialog.isVisible(), `${name} : fenêtre ${id}`);
        await dialog.locator("details").evaluateAll((all) => all.forEach((d) => (d.open = true)));
        const box = await dialog.boundingBox();
        assert.ok(box.x >= 0 && box.x + box.width <= width && box.y >= 0 && box.y + box.height <= height, `${name} : ${id} dans l'écran`);
        assert.equal(await dialog.evaluate((d) => d.scrollWidth > d.clientWidth), false, `${name} : ${id} déborde`);
        const small = await dialog.locator("button, a.btn").evaluateAll((all) => all.filter((b) => b.getBoundingClientRect().height < 44).map((b) => b.textContent));
        assert.deepEqual(small, [], `${name} : ${id}, boutons trop petits`);
        await shot(id);
        await page.keyboard.press("Escape");
        assert.equal(await dialog.isVisible(), false, `${name} : ${id} se ferme`);
        assert.ok(await button.evaluate((b) => b === document.activeElement), `${name} : ${id} rend le focus`);
      }
    }
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto(url + "/connexions");
  };

  await tour("vide");
  // Avec une adresse non publique, les cartes dont le web appelle depuis internet affichent l'avertissement.
  if (warnExpected) {
    for (const id of ["mistral", "gemini"]) {
      assert.ok((await page.locator(`#connecter-${id}`).textContent()).includes("ne peut pas joindre"), `${id} : avertissement adresse non publique`);
    }
  }
  if (!warnExpected) {
    const link = new URL(await page.locator("#connecter-claude a.btn").getAttribute("href"));
    assert.equal(link.origin + link.pathname, "https://claude.ai/customize/connectors");
    assert.equal(link.searchParams.get("modal"), "add-custom-connector");
    assert.equal(link.searchParams.get("connectorUrl"), `${address}/mcp`);
  }

  // La croix et le fond ferment ; « Nouvelle clé » depuis « Autre » remplace la fenêtre.
  await page.click('[data-open="connecter-claude"]');
  await page.click("#connecter-claude [data-close]");
  assert.equal(await page.locator("dialog[open]").count(), 0, "la croix ferme");
  await page.click('[data-open="connecter-claude"]');
  await page.mouse.click(5, 5);
  assert.equal(await page.locator("dialog[open]").count(), 0, "le fond ferme");
  await page.click('[data-open="connecter-claude"]');
  const frame = await page.locator("#connecter-claude").boundingBox();
  await page.mouse.click(frame.x + frame.width - 3, frame.y + frame.height / 2);
  assert.equal(await page.locator("dialog[open]").count(), 1, "le bord de la fenêtre ne ferme pas");
  await page.keyboard.press("Escape");
  await page.click('[data-open="connecter-autre"]');
  await page.click('#connecter-autre [data-open="nouvelle-cle"]');
  assert.deepEqual(await page.locator("dialog[open]").evaluateAll((all) => all.map((d) => d.id)), ["nouvelle-cle"]);
  await page.keyboard.press("Escape");

  // Au retour dans l'onglet, la ligne passe d'elle-même à « Connecté ».
  await page.click('[data-open="connecter-claude"]');
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await page.waitForTimeout(500);
  assert.ok(await page.locator("#connecter-claude").isVisible(), "rien de nouveau : la fenêtre reste ouverte");
  connect("Claude", "https://claude.ai/api/mcp/auth_callback");
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await page.locator('[data-assistant="claude"] .badge.on').waitFor({ timeout: 5000 });

  connect("ChatGPT", "https://chatgpt.com/connector/oauth/exemple");
  connect("ChatGPT", "https://chatgpt.com/connector/oauth/exemple2", "read");
  connect("Mistral Vibe", "https://chat.mistral.ai/connectors/oauth/exemple");
  connect("Gemini CLI MCP Client", "http://localhost:47823/oauth/callback");
  // L'adresse de retour de gemini.google.com n'est pas documentée : la connexion web reste dans « Autre ».
  connect("Gemini", "https://gemini.google.com/apps/oauth/exemple");
  connect("Carnet de terrain", "http://127.0.0.1:4100/callback");
  connect("Un outil au nom vraiment très long pour vérifier le retour à la ligne", "http://127.0.0.1:4200/callback", "read write deposit");
  await tour("branche");
  assert.equal(await page.locator('[data-assistant="chatgpt"] .badge').innerText(), "2 connexions");
  assert.equal(await page.locator('[data-assistant="autre"] .badge').innerText(), "3 connectées");
  assert.equal(await page.locator('[data-assistant="mistral"] .badge').innerText(), "Connecté");
  assert.equal(await page.locator('[data-assistant="gemini"] .badge').innerText(), "Connecté");
  assert.equal(await page.locator('[data-assistant="codex"] .badge').count(), 0);

  await page.click('[data-open="connecter-claude"]');
  await page.click('#connecter-claude form[action="/account/oauth/revoke"] button');
  await page.waitForLoadState("networkidle");
  assert.ok((await page.locator('[role="status"]').innerText()).includes("Accès retiré"));
  assert.equal(await page.locator('[data-assistant="claude"] .badge').count(), 0, "Claude n'est plus connecté");
  if (shots) await page.screenshot({ path: join(shots, "retire.png") });
  assert.deepEqual(errors, [], "erreurs du navigateur");
  console.log("assistants : liste, fenêtres, connexion et retrait OK");
} finally {
  await browser?.close();
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

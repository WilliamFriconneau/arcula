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

  const languages = {
    "en-GB": {
      code: "en",
      title: "Connect Arcula to your AI",
      steps: [
        "1. Set up an Arcula memory",
        "2. Add your data",
        "3. Connect your assistant",
        "4. What your AI can do and how to revoke access",
      ],
      instruction: "Sign in, check the application's name",
      imageNames: ["Arcula's Authorize access screen", "Window of a connected assistant"],
    },
    "fr-FR": {
      code: "fr",
      title: "Brancher Arcula à votre IA",
      steps: [
        "1. Avoir une mémoire Arcula",
        "2. Y faire entrer des données",
        "3. Brancher votre assistant",
        "4. Ce que l'IA peut faire, et comment l'arrêter",
      ],
      instruction: "Connectez-vous, vérifiez le nom de l'application",
      imageNames: ["Écran Arcula « Autoriser l'accès »", "Fenêtre d'un assistant connecté"],
    },
  };
  const views = [
    ...Object.keys(languages).flatMap((locale) =>
      [320, 390].flatMap((width) =>
        ["light", "dark"].map((colorScheme) => ({ locale, width, colorScheme })),
      ),
    ),
    { locale: "fr-FR", width: 1280, colorScheme: "light" },
  ];

  for (const { locale, width, colorScheme } of views) {
    const name = `${locale}-${width}-${colorScheme}`;
    const expected = languages[locale];
    // Sans session : la page se lit depuis l'accueil.
    const context = await browser.newContext({ viewport: { width, height: 844 }, locale, colorScheme });
    const page = await context.newPage();
    await page.goto(url + "/");
    const [response] = await Promise.all([
      page.waitForResponse(`${url}/brancher`),
      page.click('a[href="/brancher"]'),
    ]);
    assert.equal(response.status(), 200, name);
    assert.equal(await page.locator("h1").innerText(), expected.title, name);
    assert.equal(await page.title(), `${expected.title} — Loculus Scribe`, name);
    assert.equal(await page.locator("html").getAttribute("lang"), expected.code, name);
    const headers = await response.allHeaders();
    assert.equal(headers["content-language"], expected.code, name);
    assert.ok(headers.vary?.toLowerCase().split(/,\s*/).includes("accept-language"), name);
    assert.deepEqual(await page.locator("main h2").allTextContents(), expected.steps, name);
    assert.ok((await page.locator("main").innerText()).includes(expected.instruction), name);
    assert.ok((await page.locator("main").innerText()).includes(`${url}/mcp`), "adresse de l'instance");
    const images = page.locator('img[src^="/brancher/"]');
    assert.equal(await images.count(), 2, "captures affichées");
    for (const [index, altPrefix] of expected.imageNames.entries()) {
      const image = images.nth(index);
      assert.ok((await image.getAttribute("alt"))?.startsWith(altPrefix), name);
      await image.evaluate((img) => img.decode());
    }
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth), false, `débordement ${name}`);
    if (shots) await page.screenshot({ path: join(shots, `brancher-${name}.png`), fullPage: true });
    await context.close();
  }
  for (const path of ["/account", "/connexions"]) {
    await first.goto(url + path);
    assert.ok(await first.locator('a[href="/brancher"]').count(), `lien depuis ${path}`);
  }
  console.log("brancher : ordinateur et 8 configurations mobiles OK");
} finally {
  await browser?.close();
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

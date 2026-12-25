// SPDX-License-Identifier: AGPL-3.0-only
// Connexion OAuth d'une application vers Scribe avec Loculus (moteur d'identité simulé, données inventées) :
// session vierge puis session ouverte, état et PKCE conservés, adresse de retour non déclarée refusée.
//
//   node oauth.mjs ../../target/debug/arcula      (SHOTS=dossier garde les captures de chaque étape)
import { spawn, execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { rmSync, mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { createHash, randomBytes } from "node:crypto";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");
const binary = resolve(process.argv[2] || "../../target/debug/arcula");
const port = Number(process.env.E2E_PORT || 18797);
const mockPort = port + 1;
// Scribe et l identité simulée sont sur deux « sites » distincts (localhost et 127.0.0.1), comme en production : la navigation de retour est inter-sites.
const url = `http://localhost:${port}`;
const issuer = `http://127.0.0.1:${mockPort}`;
const shots = process.env.SHOTS;
if (shots) mkdirSync(shots, { recursive: true });
const dir = mkdtempSync(join(tmpdir(), "arcula-oauth-"));
for (const [name, value] of [["id", "client-invente"], ["secret", "secret-invente"], ["key", "cle-inventee"]]) writeFileSync(join(dir, name), value);
const env = {
  ...process.env, ARCULA_DB: join(dir, "arcula.db"), ARCULA_DATA_DIR: dir, ARCULA_PUBLIC_URL: url,
  ARCULA_LOCULUS_ISSUER: issuer, ARCULA_LOCULUS_BACKEND: issuer, ARCULA_LOCULUS_COMPTE_URL: issuer,
  ARCULA_LOCULUS_CLIENT_ID_FILE: join(dir, "id"), ARCULA_LOCULUS_CLIENT_SECRET_FILE: join(dir, "secret"), ARCULA_LOCULUS_COMPTE_KEY_FILE: join(dir, "key"),
};
execFileSync(binary, ["init"], { env });

// Moteur d'identité simulé : une page « Continuer », l'échange du code, un droit « nouvelle mémoire » consommé une fois.
const codes = new Map();
let hops = 0, consumed = false, lastHint = null;
const b64 = (o) => Buffer.from(JSON.stringify(o)).toString("base64url");
const mock = createServer((req, res) => {
  const u = new URL(req.url, issuer); if (process.env.DBG) console.error("MOCK", req.method, req.url);
  if (u.pathname === "/oauth/v2/authorize") {
    hops++; lastHint = u.searchParams.get("login_hint");
    const code = randomBytes(8).toString("hex");
    codes.set(code, u.searchParams.get("nonce"));
    const back = `${u.searchParams.get("redirect_uri")}?code=${code}&state=${encodeURIComponent(u.searchParams.get("state"))}`;
    res.setHeader("content-type", "text/html; charset=utf-8");
    return res.end(`<!doctype html><meta name="viewport" content="width=device-width"><body style="font:16px system-ui;max-width:30em;margin:2em auto"><h1>Loculus (simulé)</h1><p>Connexion unique : un seul compte pour tous vos services.</p><p><a href="${back}">Continuer</a></p>`);
  }
  if (u.pathname === "/oauth/v2/token") {
    let body = ""; req.on("data", (c) => (body += c)); req.on("end", () => {
      const code = new URLSearchParams(body).get("code");
      const claims = { iss: issuer, aud: "client-invente", exp: Math.floor(Date.now() / 1000) + 600, nonce: codes.get(code), sub: "sub-inventé-1", email: "membre@exemple.test", email_verified: true };
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify({ id_token: `${b64({ alg: "none" })}.${b64(claims)}.x` }));
    });
    return;
  }
  if (u.pathname.startsWith("/internal/entitlements/") && u.pathname.endsWith("/consume")) { consumed = true; res.end("{}"); return; }
  if (u.pathname.startsWith("/internal/entitlements/")) {
    res.setHeader("content-type", "application/json");
    return res.end(JSON.stringify({ entitlements: consumed ? [] : [{ id: 1, service: "arcula", kind: "new", target: "x", consumed: false }] }));
  }
  res.statusCode = 404; res.end();
});
await new Promise((ok) => mock.listen(mockPort, "127.0.0.1", ok));
const server = spawn(binary, ["serve", "--bind", `127.0.0.1:${port}`], { env, stdio: ["ignore", "ignore", "inherit"] });
for (let i = 0; i < 50; i++) { try { if ((await fetch(url + "/healthz")).ok) break; } catch {} await new Promise((r) => setTimeout(r, 200)); }

const verifier = randomBytes(32).toString("base64url");
const challenge = createHash("sha256").update(verifier).digest("base64url");
const redirect = "http://127.0.0.1:9/retour";
const register = async (name, uris) => (await (await fetch(url + "/register", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ client_name: name, redirect_uris: uris }) })).json()).client_id;
const clientId = await register("Application d'essai", [redirect]);
const otherId = await register("Autre application d'essai", [redirect]);
const hostileId = await register(`<b>"A&B"</b>`, [redirect]);
const authorize = (state, extra = {}) => `${url}/authorize?` + new URLSearchParams({ response_type: "code", client_id: clientId, redirect_uri: redirect, code_challenge: challenge, code_challenge_method: "S256", state, scope: "read write", ...extra });
const tokenWith = (code, v = verifier) => fetch(url + "/token", { method: "POST", headers: { "content-type": "application/x-www-form-urlencoded" }, body: new URLSearchParams({ grant_type: "authorization_code", code, redirect_uri: redirect, client_id: clientId, code_verifier: v }) });

const browser = await chromium.launch();
const context = await browser.newContext({ viewport: { width: 390, height: 844 }, locale: "fr-FR" });
await context.route("http://127.0.0.1:9/**", (route) => {
  const q = new URL(route.request().url()).searchParams;
  const nom = "Application d'essai";
  const message = q.get("error") === "access_denied"
    ? `<h1>${nom} (simulée)</h1><p><strong>Accès refusé.</strong> Vous avez refusé : rien n'a été partagé avec ${nom}. Vous pouvez réessayer quand vous voulez.</p>`
    : `<h1>${nom} (simulée)</h1><p><strong>Connexion à Scribe réussie.</strong> ${nom} a reçu votre autorisation.</p>`;
  route.fulfill({ contentType: "text/html; charset=utf-8", body: `<!doctype html><meta name="viewport" content="width=device-width"><body style="font:16px system-ui;max-width:30em;margin:2em auto">${message}` });
});
const hashes = new Map();
const shoot = async (page, name) => {
  const image = await page.screenshot({ fullPage: true });
  hashes.set(name, createHash("sha256").update(image).digest("hex"));
  if (shots) writeFileSync(join(shots, `${name}.png`), image);
};
const text = (page) => page.locator("body").innerText();
const back = (page) => page.waitForURL((u) => u.href.startsWith(redirect), { timeout: 15000 });

try {
  // 1. Session vierge : /authorize sans session va droit à Loculus (jamais le formulaire propre), puis revient à la page d'accord.
  const page = await context.newPage();
  const state1 = "état 1&a=b%c";
  await page.goto(authorize(state1));
  assert.ok(page.url().startsWith(issuer), "une demande sans session va directement à Loculus : " + page.url());
  assert.equal(lastHint, "app:Application d'essai", "Loculus reçoit le nom de l'application : " + lastHint);
  await shoot(page, "1-loculus");
  await page.getByRole("link", { name: "Continuer" }).click();
  // Compte Loculus sans mémoire : jamais de création en silence, une proposition claire et refusable.
  await page.waitForURL((u) => u.pathname === "/auth/loculus/callback", { timeout: 8000 });
  const offer = await text(page);
  assert.ok(offer.includes("Créer ma mémoire Loculus Scribe") && /mémoire personnelle/.test(offer), "la création de mémoire est proposée : " + offer.slice(0, 200));
  assert.ok(!offer.includes("Connexion impossible"), "plus de « Connexion impossible » pour un compte sans mémoire");
  assert.equal(consumed, false, "rien n'est créé ni consommé avant le clic");
  await shoot(page, "1b-creer-memoire");
  await page.getByRole("button", { name: "Pas maintenant" }).click();
  assert.ok((await text(page)).includes("Rien n'a été créé"), "la création est refusable");
  assert.equal(consumed, false, "refuser ne crée rien");
  // On recommence la même demande, puis on accepte.
  await page.goto(authorize(state1));
  await page.getByRole("link", { name: "Continuer" }).click();
  await page.getByRole("button", { name: "Créer ma mémoire Loculus Scribe" }).click();
  await page.waitForURL((u) => u.pathname === "/authorize", { timeout: 8000 }).catch(async () => { throw new Error("après Loculus on arrive sur " + page.url() + " : " + (await text(page)).slice(0, 160)); });
  const consent = await text(page);
  assert.ok(consent.includes("Autoriser l'accès") && consent.includes("Application d'essai"), "la page d'accord nomme l'application : " + consent.slice(0, 200));
  assert.ok(/Loculus/.test(consent) && /Loculus Scribe/.test(consent) && /mémoire/.test(consent), "la page d'accord explique Loculus et Loculus Scribe");
  assert.ok(!consent.includes("Mot de passe"), "aucun formulaire de mot de passe");
  assert.ok(!/membre-[0-9a-f]{8}/.test(consent) && consent.includes("membre@exemple.test"), "la personne est nommée par son adresse, jamais par un identifiant");
  assert.ok(consent.includes("L'accès sera envoyé à") && consent.includes("Une application sur cet appareil") && consent.includes("127.0.0.1"), "l'écran d'accord dit où part l'accès : " + consent);
  assert.ok(!consent.includes("127.0.0.1:9") && !consent.includes("/retour"), "ni le port ni le chemin de retour ne sont affichés : " + consent);
  assert.ok(consent.includes("est déclaré par l'application. Scribe ne l'a pas vérifié."), "le nom est dit non vérifié : " + consent);
  assert.ok(consent.includes("Sur toute votre mémoire, tous vos espaces compris."), "la portée dit toute la mémoire : " + consent);
  assert.ok(!/\((read|write|deposit)\)/.test(consent) && !consent.includes("sans les relire"), "pas de codes de droits ni de formule obscure");
  assert.ok(!consent.includes("Ajouter de nouvelles notes"), "le droit de dépôt n'est proposé qu'à qui le demande");
  assert.ok((await page.getByRole("button", { name: "Refuser" }).getAttribute("class")).includes("secondary"), "Refuser est un bouton secondaire");
  assert.ok(!(await page.getByRole("button", { name: "Autoriser" }).getAttribute("class")), "Autoriser est le bouton principal");
  await shoot(page, "2-accord");
  const consentReply = page.waitForResponse((r) => r.url().endsWith("/authorize/consent"));
  await page.getByRole("button", { name: "Autoriser" }).click();
  const returnPage = await (await consentReply).text();
  assert.ok(/C’est fait, retour dans Application d(&#39;|&#x27;|&apos;|')essai/.test(returnPage), "la page de retour nomme l'application : " + returnPage.slice(returnPage.indexOf("<main"), returnPage.indexOf("<main") + 400));
  assert.ok(returnPage.includes('http-equiv="refresh"') && returnPage.includes("<header") && returnPage.includes("retournez dans"), "retour automatique, habillage Scribe, lien de secours");
  await back(page);
  const hopsAfterLogin = hops;
  const got = new URL(page.url());
  assert.equal(got.searchParams.get("state"), state1, "l'état revient tel quel");
  assert.ok((await text(page)).includes("Connexion à Scribe réussie"));
  await shoot(page, "3-retour-application");
  const first = await tokenWith(got.searchParams.get("code"), "mauvais-" + verifier);
  assert.equal(first.status, 400, "un mauvais vérificateur PKCE est refusé");
  const second = await (await tokenWith((await (async () => { // nouvelle demande : le code ci-dessus est brûlé par la tentative refusée
    const p = await context.newPage(); await p.goto(authorize("etat-2")); await p.getByRole("button", { name: "Autoriser" }).click(); await back(p);
    const c = new URL(p.url()); assert.equal(c.searchParams.get("state"), "etat-2"); await p.close(); return c.searchParams.get("code");
  })()))).json();
  assert.ok(second.access_token, "le jeton est délivré avec le vérificateur PKCE d'origine");
  assert.equal(hops, hopsAfterLogin, "un seul aller-retour vers Loculus par connexion : les demandes suivantes utilisent la session ouverte");

  // 2. Session ouverte : la page d'accord s'affiche d'emblée (sans nouveau passage par Loculus).
  const page2 = await context.newPage();
  await page2.goto(authorize("etat-3", { client_id: otherId }));
  const open = await text(page2);
  assert.ok(page2.url().startsWith(url + "/authorize") && open.includes("Autre application d'essai") && open.includes("membre@exemple.test"));
  await shoot(page2, "4-session-ouverte-accord");
  await page2.getByRole("button", { name: "Refuser" }).click();
  await back(page2);
  const denied = new URL(page2.url());
  assert.equal(denied.searchParams.get("error"), "access_denied"); assert.equal(denied.searchParams.get("state"), "etat-3");
  assert.ok((await text(page2)).includes("Accès refusé"), "le refus est expliqué dans l'application");
  await shoot(page2, "5-session-ouverte-refus-retour");
  assert.equal(hops, hopsAfterLogin, "la session ouverte ne repasse pas par Loculus");
  assert.equal(new Set(hashes.values()).size, hashes.size, "toutes les captures sont distinctes");

  // Compte déjà doté d'une mémoire, session vierge : droit à la page d'accord, sans proposition de création.
  const again = await browser.newContext({ viewport: { width: 390, height: 844 }, locale: "fr-FR" });
  const pageAgain = await again.newPage();
  await pageAgain.goto(authorize("etat-5"));
  await pageAgain.getByRole("link", { name: "Continuer" }).click();
  await pageAgain.waitForURL((u) => u.pathname === "/authorize", { timeout: 8000 });
  const known = await text(pageAgain);
  assert.ok(known.includes("Autoriser l'accès") && !known.includes("Créer ma mémoire"), "un compte avec mémoire va droit à la page d'accord");
  await again.close();

  // Les noms de clients sont échappés (apostrophe conservée, balises neutralisées).
  const page3 = await context.newPage();
  await page3.goto(authorize("etat-4", { client_id: hostileId }));
  assert.ok((await text(page3)).includes(`<b>"A&B"</b>`), "le nom du client est affiché tel quel, sans balise interprétée");
  assert.equal(await page3.locator("main b, body b").count(), 0);
  await page3.close();

  // 3. Non-régression : adresse de retour non déclarée refusée sans redirection ; état et paramètres inchangés.
  const refused = async (extra) => { const r = await fetch(authorize("x", extra), { redirect: "manual" }); const t = await r.text(); return !r.headers.get("location") && !t.includes("Autoriser") && /non déclarée|inconnu/.test(t); };
  assert.ok(await refused({ redirect_uri: "http://127.0.0.1:9/autre" }), "adresse de retour non déclarée refusée, sans redirection");
  assert.ok(await refused({ client_id: "inconnu" }), "client inconnu refusé, sans redirection");
  // Le formulaire propre n'est plus offert par défaut (Loculus actif), mais reste joignable explicitement pour un compte local.
  const local = await (await fetch(authorize("x", { idp: "password" }), { redirect: "manual" })).text();
  assert.ok(local.includes('name="password"'), "le formulaire local reste joignable avec idp=password");
  console.log("ok : OAuth avec Loculus (session vierge, session ouverte, PKCE, état, refus)");
} finally {
  await browser.close(); mock.close(); server.kill(); rmSync(dir, { recursive: true, force: true });
}

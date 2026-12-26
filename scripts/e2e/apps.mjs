// SPDX-License-Identifier: AGPL-3.0-only
// Bout en bout des pages applicatives, au format téléphone, avec des données inventées :
// l'entraînement (progrès, séance, journal), les signes (feuille de saisie) et l'isolement d'une page.
//
//   node apps.mjs ../../target/debug/arcula      (SHOTS=dossier garde des captures)
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PLAYWRIGHT_PATH || "playwright");

const binary = resolve(process.argv[2] || "../../target/debug/arcula");
const port = Number(process.env.E2E_PORT || 18798);
const url = `http://127.0.0.1:${port}`;
const shots = process.env.SHOTS;
const dir = mkdtempSync(join(tmpdir(), "arcula-e2e-"));
const env = { ...process.env, ARCULA_DB: join(dir, "arcula.db"), ARCULA_DATA_DIR: dir, ARCULA_APP_ROUTES: "entrainement=health/entrainement.app.html" };
const cli = (...args) => execFileSync(binary, args, { env, encoding: "utf8" });
cli("init");
const server = spawn(binary, ["serve", "--bind", `127.0.0.1:${port}`], { env, stdio: ["ignore", "ignore", "inherit"] });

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
const col = (name, kind = "text", required = false) => ({ name, kind, required });
const put = (space, name, text, mime) => tool("file_put", { space, name, mime, base64: Buffer.from(text).toString("base64"), replace: true });
const now = new Date();
const today = [now.getFullYear(), now.getMonth() + 1, now.getDate()].map((n) => String(n).padStart(2, "0")).join("-");
const daysAgo = (n) => { const d = new Date(now); d.setDate(d.getDate() - n); return [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((x) => String(x).padStart(2, "0")).join("-"); };

const ids = {};
async function base(id, space, name, columns, rows) {
  ids[id] = (await tool("base_create", { space, name, columns })).id;
  if (rows.length) await tool("base_add", { base: ids[id], rows: rows.map((values) => ({ values })) });
}
const rowsOf = async (id) => (await tool("base_rows", { base: ids[id], limit: 200 })).items.map((r) => r.values);

async function seed() {
  for (const space of ["health", "ailleurs"]) await tool("space_create", { name: space });
  await base("carnet", "health", "Carnet", [
    col("date", "date", true), col("seance"), col("ordre", "integer"), col("exercice", "text", true), col("serie", "integer"),
    col("charge_prevue", "number"), col("reps_prevues", "integer"), col("rpe_prevu", "number"), col("charge", "number"), col("reps", "integer"), col("rpe", "number"),
    col("remarque"), col("type"), col("statut"), col("heure_debut"), col("heure_fin"), col("echauffement", "bool"), col("repos_s", "integer"), col("douleur", "integer"), col("douleur_zone"), col("source"),
    col("duree_min", "number"), col("charge_trimp", "number"), col("charge_srpe", "number"), col("methode_charge"),
  ], [
    { date: "2026-01-05", ordre: 1, exercice: "Presse d'exemple", serie: 1, charge: 40, reps: 10, statut: "fait" },
    // Nom saisi voisin de celui de la banque (« Curl d'exemple libre ») : doit compter pour le groupe Bras ; « Machine inventée » reste signalé.
    ...[1, 2, 3].map((serie) => ({ date: today, seance: "B", ordre: 9, exercice: "Curl d'exemple libre", serie, charge: 10, reps: 12, statut: "fait", type: "Musculation" })),
    { date: today, seance: "B", ordre: 10, exercice: "Machine inventée", serie: 1, charge: 20, reps: 10, statut: "fait", type: "Musculation" },
    // Activités importées (une ligne chacune, sans série) : deux dans les 7 jours, une plus ancienne qui ne compte pas dans la charge.
    { date: today, exercice: "Musculation", seance: "Activité", statut: "fait", type: "Musculation", duree_min: 50, charge_trimp: 40, methode_charge: "trimp", source: "sync" },
    { date: daysAgo(3), exercice: "Marche", seance: "Activité", statut: "fait", type: "Marche", duree_min: 30, charge_trimp: 30, methode_charge: "trimp", source: "sync" },
    { date: daysAgo(10), exercice: "Vélo", seance: "Activité", statut: "fait", type: "Cardio", duree_min: 60, charge_trimp: 99, methode_charge: "trimp", source: "sync" },
    ...["Presse d'exemple", "Tirage d'exemple"].flatMap((exercice, i) =>
      [1, 2].map((serie) => ({ date: today, seance: "A", ordre: i + 1, exercice, serie, charge_prevue: 40, reps_prevues: 10, rpe_prevu: 8, charge: 40, reps: 10, statut: "prévu", type: "Musculation" }))),
  ]);
  await base("banque", "health", "Banque", [
    col("exercice", "text", true), col("groupe"), col("materiel"), col("type"), col("increment_kg", "number"), col("repos_s", "integer"),
    col("reps_min", "integer"), col("variantes"), col("consigne"), col("precaution"), col("actif", "bool"),
  ], [
    { exercice: "Presse d'exemple", groupe: "Jambes", materiel: "Machine", increment_kg: 5, repos_s: 90, variantes: "Fente d'exemple / Squat d'exemple", consigne: "Mouvement régulier.", actif: true },
    { exercice: "Tirage d'exemple", groupe: "Dos", materiel: "Poulie", increment_kg: 2.5, repos_s: 60, actif: true },
    { exercice: "Curl d'exemple", groupe: "Bras", materiel: "Haltères", repos_s: 60, reps_min: 8, actif: true },
  ]);
  await base("programme", "health", "Programme", [col("seance", "text", true), col("exercice", "text", true), col("regle_arret"), col("variante_1"), col("variante_2"), col("consigne"), col("increment_kg", "number"), col("ordre", "integer"), col("series", "integer"), col("actif", "bool")], [
    { seance: "A", exercice: "Presse d'exemple", regle_arret: "S'arrêter avant l'échec.", variante_1: "Fente d'exemple" },
  ]);
  await base("objectifs", "health", "Objectifs", [col("date", "date", true), col("groupe", "text", true), col("objectif_series", "number")], [{ date: today, groupe: "Jambes", objectif_series: 6 }, { date: today, groupe: "Bras (priorité)", objectif_series: 6 }]);
  const before = (n) => { const d = new Date(now); d.setDate(d.getDate() - n); return [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((x) => String(x).padStart(2, "0")).join("-"); };
  await base("signes", "health", "Signes", [col("date", "date", true), col("heure"), col("signe", "text", true), col("nature"), col("intensite", "number"), col("zone"), col("duree"), col("contexte"), col("remarque"), col("fatigue", "number"), col("stress", "number"), col("humeur", "number"), col("energie_pct", "number"), col("sommeil_h", "number"), col("source")],
    Array.from({ length: 12 }, (_, i) => ({ date: before(i * 2 + 1), heure: "09:00", signe: ["Signe d'essai", "Autre essai"][i % 2], intensite: (i % 8) + 1, fatigue: (i % 5) + 3, humeur: 8 - (i % 4), sommeil_h: 6 + (i % 3) / 2 })));
  await base("secret", "ailleurs", "Autre", [col("exercice", "text", true)], [{ exercice: "Hors de portée" }]);
}

// Les polices diffèrent d'une machine à l'autre : le message nomme ce qui dépasse.
const noOverflow = async (frame) => assert.deepEqual(await frame.evaluate(() => {
  const root = document.documentElement;
  if (root.scrollWidth <= root.clientWidth) return [];
  return [...document.querySelectorAll("body *")].filter((e) => e.getBoundingClientRect().right > root.clientWidth + 0.5).slice(0, 6)
    .map((e) => `${e.tagName}.${e.className} ${Math.round(e.getBoundingClientRect().right)}/${root.clientWidth}`);
}), [], "la page déborde");

try {
  for (let i = 0; i < 100; i++) {
    try { await fetch(url + "/"); break; } catch { await new Promise((r) => setTimeout(r, 100)); }
  }
  if (shots) mkdirSync(shots, { recursive: true });
  const browser = await chromium.launch({ headless: true });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, locale: "fr-FR", colorScheme: "dark", deviceScaleFactor: 2, hasTouch: true });
  const page = await context.newPage();
  await page.goto(url + "/");
  await page.fill('form[action="/onboarding"] input[name="account"]', "essai");
  const accept = page.locator('form[action="/onboarding"] input[name="accept"]');
  if (await accept.count()) await accept.check();
  await page.click('form[action="/onboarding"] button[type="submit"]');
  await page.waitForLoadState("networkidle");
  key = cli("key", "create", "essai", "--label", "e2e").match(/\b[A-Za-z0-9_-]{32,}\b/)[0];
  await seed();
  const source = readFileSync(new URL("../../examples/apps/entrainement.app.html", import.meta.url), "utf8");
  await put("health", "entrainement.app.html", source, "text/html");
  await put("health", "signes.app.html", readFileSync(new URL("../../examples/apps/signes.app.html", import.meta.url), "utf8"), "text/html");
  // Fichier non-page : les pages applicatives sont masquées du dépôt, il sert de repère à la liste.
  await put("health", "plan-essai.csv", "date;groupe;objectif_series\n2026-03-01;Pectoraux;6\n", "text/csv");

  await page.goto(url + "/app/dashboards");
  await page.locator("a.dtile", { hasText: "Entraînement" }).click();
  const app = page.frameLocator("iframe.page-app");
  const shoot = async (name) => { if (shots) await page.screenshot({ path: join(shots, `${name}.png`) }); };
  const openToday = () => app.locator(`button[data-act="open"][data-d="${today}"]`).first().click();
  const activeExercise = (name) => app.locator(".ex-row.on .nm").getByText(name, { exact: true });
  const dragValue = async (dx, dy) => {
    const control = app.locator("#big");
    await control.scrollIntoViewIfNeeded();
    const { x, y, width, height } = await control.boundingBox();
    const startX = x + width / 2 - Math.max(dx, 0) / 2;
    const startY = y + height / 2 - Math.min(dy, 0) / 2;
    await page.mouse.move(startX, startY);
    await page.mouse.down();
    await page.waitForTimeout(300);
    await page.mouse.move(startX + dx, startY + dy);
    await page.mouse.up();
  };
  await activeExercise("Presse d'exemple").or(app.locator("button.go2.today")).waitFor();
  if (await app.locator("button.go2.today").isVisible()) await openToday();
  await activeExercise("Presse d'exemple").waitFor();
  await app.getByText("La dernière fois").waitFor();
  await noOverflow(page.frames()[1]);
  await shoot("seance-1-exercice");

  // Série 1 : une répétition de plus, un cran de charge, effort 8, signalement.
  await dragValue(0, -18);
  await dragValue(110, 0);
  await app.locator('button[data-act="rpe"][data-n="7"]').click();
  await app.locator('button[data-act="rpe"][data-n="8"]').click();
  await app.getByRole("button", { name: /Douleur/ }).click();
  await app.getByPlaceholder("Où ? (zone)").fill("zone d'essai");
  await app.locator('button[data-act="done"]').click();
  await app.getByRole("button", { name: "Ouvrir : Presse d'exemple" }).getByText("S1 ✓", { exact: true }).waitFor();
  await app.locator('button[data-act="skip"]').getByText(/Repos 1:/).waitFor();
  await shoot("seance-2-repos");
  await app.getByRole("button", { name: /Passer/ }).click();
  await app.locator('button[data-act="skip"]').waitFor({ state: "hidden" });
  let done = (await rowsOf("carnet")).find((v) => v.date === today && v.statut === "fait" && v.exercice === "Presse d'exemple");
  assert.deepEqual([done.reps, done.charge, done.rpe, done.douleur, done.douleur_zone, done.charge_prevue], [11, 45, 8, 5, "zone d'essai", 40]);
  assert.ok(done.heure_debut);

  // Machine prise : la série restante passe sur la variante, sans charge inventée.
  await app.getByRole("button", { name: "Ouvrir : Presse d'exemple" }).click();
  await app.locator(".ex-row.on").getByRole("button", { name: "Machine prise" }).click();
  await shoot("seance-3-variante");
  await app.getByRole("button", { name: "Fente d'exemple" }).click();
  await activeExercise("Fente d'exemple").waitFor();
  const swapped = (await rowsOf("carnet")).filter((v) => v.exercice === "Fente d'exemple");
  assert.equal(swapped.length, 1);
  assert.equal(swapped[0].charge, undefined);
  assert.match(swapped[0].remarque, /Machine prise : à la place de Presse/);

  await app.getByRole("button", { name: "Ajouter une série" }).click();
  await app.getByRole("button", { name: "Fente d'exemple série 3" }).waitFor();

  await app.getByRole("button", { name: "Ajouter un exercice" }).click();
  await app.getByRole("combobox", { name: "Groupe" }).selectOption("Bras");
  await shoot("seance-4-ajout");
  await app.getByRole("button", { name: "Curl d'exemple" }).click();
  await activeExercise("Curl d'exemple").waitFor();
  await app.locator('button[data-act="done"]').click();
  // « Terminer » tout de suite : l'appui attend la fin de l'envoi de la série au lieu d'être perdu.
  await app.getByRole("button", { name: "Terminer", exact: true }).click();
  await app.getByRole("heading", { name: "Séance terminée" }).waitFor();
  await shoot("seance-5-fin");
  const all = await rowsOf("carnet");
  assert.equal(all.filter((v) => v.statut === "fait" && v.date === today && v.seance !== "B" && v.seance !== "Activité").length, 2);
  assert.equal(all.filter((v) => v.heure_fin).length, 1);

  // Au rechargement, tout est retrouvé.
  await page.reload();
  await activeExercise("Fente d'exemple").or(app.locator("button.go2.today")).waitFor();
  if (await app.locator("button.go2.today").isVisible()) await openToday();
  await activeExercise("Fente d'exemple").waitFor();

  // Repos : un repos confirmé rend caduque la séance générée du jour, son annulation la rétablit.
  const tomorrow = daysAgo(-1);
  const sessionValues = {
    date: tomorrow, seance: "Du jour", ordre: 1, exercice: "Presse d'exemple", serie: 1,
    statut: "prévu", source: "application", type: "Musculation",
  };
  await tool("base_add", { base: ids.carnet, rows: [{ values: sessionValues }] });
  const restRow = (await tool("base_add", { base: ids.carnet, rows: [{ values: { date: tomorrow, type: "Repos", statut: "fait", exercice: "Repos" } }] }))[0].row.id;
  // Une ligne modifiée change d'identifiant : on la retrouve par son contenu.
  const daySession = async () => (await tool("base_rows", { base: ids.carnet, limit: 200 })).items
    .map((r) => r.values)
    .find((v) => v.date === tomorrow && v.seance === "Du jour" && v.exercice === "Presse d'exemple");
  const waitStatus = async (wanted) => {
    const end = Date.now() + 15000;
    while (Date.now() < end) {
      if ((await daySession())?.statut === wanted) return;
      await new Promise((r) => setTimeout(r, 250));
    }
    assert.fail(`séance du ${tomorrow} : statut ${(await daySession())?.statut}, attendu ${wanted}`);
  };
  await page.reload();
  await waitStatus("annulé");
  await tool("base_update", { row: restRow, values: { date: tomorrow, type: "Repos", statut: "annulé", exercice: "Repos" }, reason: "essai : repos annulé" });
  await page.reload();
  await waitStatus("prévu");

  // Un repos annulé avant la génération de la séance ne l’annule pas : la séance reste valable.
  const cancelledRestDay = daysAgo(-2);
  await tool("base_add", { base: ids.carnet, rows: [{ values: { date: cancelledRestDay, type: "Repos", statut: "annulé", exercice: "Repos" } }] });
  await tool("base_add", { base: ids.carnet, rows: [{ values: {
    date: cancelledRestDay, seance: "Du jour", ordre: 1, exercice: "Rameur d'exemple", serie: 1, statut: "prévu", source: "application", type: "Musculation",
  } }] });
  await page.reload();
  await app.locator("button.go2.today").or(activeExercise("Fente d'exemple")).waitFor();
  await new Promise((r) => setTimeout(r, 1500));
  const cancelledRestSession = (await rowsOf("carnet")).find((v) => v.date === cancelledRestDay && v.seance === "Du jour" && v.exercice === "Rameur d'exemple");
  assert.equal(cancelledRestSession?.statut, "prévu", "un repos annulé avant la génération ne doit pas annuler la séance");

  // Les signes : rien de saisi en permanence ; une feuille, des curseurs, une ligne par signe.
  await page.goto(url + "/app/dashboards");
  await page.locator("a.dtile", { hasText: "Suivi des signes" }).click();
  await app.getByRole("heading", { name: "Frise des signes" }).waitFor();
  assert.equal(await app.locator("input, textarea").filter({ visible: true }).count(), 0);
  await noOverflow(page.frames()[1]);
  await shoot("signes-1-accueil");
  await app.getByRole("button", { name: "+ Noter" }).click();
  await app.getByRole("textbox", { name: "Texte" }).fill("Ligne d'essai");
  await app.getByRole("button", { name: "Signe d'essai", exact: true }).click();
  await app.getByRole("slider", { name: "Intensité : Signe d'essai" }).fill("6");
  await app.getByRole("textbox", { name: "Autre signe" }).fill("Troisième essai");
  await app.getByRole("button", { name: "Ajouter", exact: true }).click();
  await app.getByRole("slider", { name: "Stress" }).fill("4");
  await shoot("signes-2-feuille");
  await app.getByRole("button", { name: "Enregistrer" }).click();
  await app.getByRole("dialog").waitFor({ state: "hidden" });
  let noted = (await rowsOf("signes")).filter((v) => v.date === today);
  assert.equal(noted.length, 2);
  const first = noted.find((v) => v.signe === "Signe d'essai");
  assert.deepEqual([first.intensite, first.stress, first.remarque, first.fatigue], [6, 4, "Ligne d'essai", undefined]);
  assert.equal(noted.find((v) => v.signe === "Troisième essai").intensite, undefined);
  await app.getByRole("button", { name: /Troisième essai/ }).first().click();
  await app.getByRole("button", { name: "Retirer cette entrée" }).click();
  await app.getByRole("dialog").waitFor({ state: "hidden" });
  await app.getByRole("button", { name: "✓ Rien à signaler" }).click();
  await app.getByRole("button", { name: /✓ Rien à signaler [0-9]/ }).waitFor();
  noted = (await rowsOf("signes")).filter((v) => v.date === today);
  assert.deepEqual(noted.map((v) => v.signe).sort(), ["Rien à signaler", "Signe d'essai"]);

  // Grand écran : les deux pages tiennent sans débordement.
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.waitForTimeout(300);
  await noOverflow(page.frames()[1]);
  await page.frames()[1].evaluate(() => window.scrollTo(0, 0));
  await shoot("signes-3-ordinateur");
  await page.goto(url + "/app/dashboards");
  await shoot("accueil-ordinateur");
  await page.locator("a.dtile", { hasText: "Entraînement" }).click();
  await app.getByRole("button", { name: "Records", exact: true }).click();
  await app.getByRole("heading", { name: "Charge par exercice" }).waitFor();
  await app.getByText(/\d+ \/ 6 séries/).first().waitFor();
  // Non-régression : un exercice saisi sous un nom voisin de la banque compte pour son groupe (3 séries saisies + 1 de la séance du jour) ; un exercice inconnu est signalé.
  await app.locator(".goal", { hasText: "Bras" }).getByText("4 / 6 séries").waitFor();
  await app.locator("#orphans", { hasText: "Machine inventée" }).waitFor();
  // Charge sur 7 jours calculée depuis le carnet : 40 + 30 (l'activité de 10 jours est exclue) ; les activités ne comptent pas comme séries.
  await app.locator(".card", { hasText: "charge sur 7 jours" }).getByText("70", { exact: true }).waitFor();
  await app.locator(".card", { hasText: "charge sur 7 jours" }).getByText(/2 activités/).waitFor();
  const sets = (await rowsOf("carnet")).filter((v) => v.statut === "fait" && !v.echauffement && v.date > daysAgo(7) && (v.serie != null || v.reps != null || v.charge != null)).length;
  await app.locator(".card", { hasText: /séries sur 7 jours/ }).first().getByText(String(sets), { exact: true }).waitFor();
  assert.ok(!(await app.locator("#orphans").innerText()).includes("Musculation"), "une activité importée n'est pas une série orpheline");
  await noOverflow(page.frames()[1]);
  await shoot("entrainement-ordinateur");
  await page.setViewportSize({ width: 390, height: 844 });
  await app.locator('nav button[data-go="today"]').click();
  await app.getByRole("button", { name: "Retour au calendrier" }).click();
  await app.getByRole("button", { name: "Journal", exact: true }).click();
  await app.getByRole("combobox", { name: "Filtrer par exercice" }).selectOption("Presse d'exemple");
  await page.waitForTimeout(600);
  await shoot("entrainement-journal-telephone");

  // Sur téléphone, un onglet à la fois : on revient à Progrès avant de lire la courbe.
  await app.getByRole("button", { name: "Records", exact: true }).click();
  await app.getByRole("heading", { name: "Dernières séries" }).waitFor();
  // Banque et programme : créer, désactiver, ajouter à une séance, réordonner, retirer.
  await app.locator('nav button[data-go="today"]').click();
  await app.getByRole("button", { name: "Dossier", exact: true }).click();
  await app.getByText("Banque d'exercices (3)").click();
  await app.getByRole("button", { name: "Créer un exercice" }).click();
  await app.getByRole("textbox", { name: "Nom" }).fill("Gainage d'exemple");
  await app.getByRole("spinbutton", { name: "Repos (secondes)" }).fill("45");
  await shoot("entrainement-fiche");
  await app.getByRole("button", { name: "Enregistrer la fiche" }).click();
  await app.getByText("Banque d'exercices (4)").waitFor();
  await app.getByRole("button", { name: "Fiche : Gainage d'exemple" }).click();
  await app.getByRole("button", { name: "Désactiver l'exercice" }).click();
  await app.getByText("Banque d'exercices (3)").waitFor();
  const card = (await rowsOf("banque")).find((v) => v.exercice === "Gainage d'exemple");
  assert.deepEqual([card.repos_s, card.actif], [45, false]);
  await app.getByText("Programme", { exact: true }).click();
  await app.getByRole("combobox", { name: "Ajouter à la séance A" }).selectOption("Curl d'exemple");
  await app.getByRole("button", { name: "Monter : Curl d'exemple" }).click();
  await app.getByRole("button", { name: "Descendre : Presse d'exemple" }).waitFor();
  await page.waitForTimeout(300);
  const order = async () => (await rowsOf("programme")).sort((a, b) => a.ordre - b.ordre).map((v) => v.exercice);
  assert.deepEqual(await order(), ["Curl d'exemple", "Presse d'exemple"]);
  await shoot("entrainement-programme");
  await app.getByRole("button", { name: "Retirer : Curl d'exemple" }).click();
  await app.getByRole("button", { name: "Retirer : Curl d'exemple" }).waitFor({ state: "detached" });
  assert.deepEqual(await order(), ["Presse d'exemple"]);
  await noOverflow(page.frames()[1]);

  // Isolement : ni réseau, ni cookie, ni données d'un autre espace.
  const probe = `<!doctype html><title>Essai d'isolement</title><body><pre id="out"></pre><script>(async()=>{
    const out={};
    try{await fetch('/healthz');out.network=true}catch{out.network=false}
    try{out.cookie=document.cookie}catch{out.cookie='bloqué'}
    for(const [k,op,args] of [['rows','rows',{base:'${ids.secret}'}],['add','add',{base:'${ids.secret}',values:{exercice:'x'}}],['tool','space_create',{name:'x'}]]){
      try{await arcula.call(op,args);out[k]=true}catch(e){out[k]=false}}
    out.bases=(await arcula.call('bases')).length;
    document.getElementById('out').textContent=JSON.stringify(out)})()</script>`;
  const stored = await put("health", "essai.app.html", probe, "text/html");
  await page.goto(`${url}/app/page/health/${stored.id}`);
  assert.match((await page.locator("iframe.page-app").getAttribute("sandbox")) ?? "", /allow-downloads/);
  assert.equal(await page.locator("iframe.page-app").getAttribute("allow"), "clipboard-write");
  await app.getByText('"bases"').waitFor();
  const seen = JSON.parse(await app.locator("#out").innerText());
  assert.deepEqual(seen, { network: false, cookie: "bloqué", rows: false, add: false, tool: false, bases: 5 });
  assert.equal((await rowsOf("secret")).length, 1);

  const content = await context.request.get(`${url}/app/page/health/${stored.id}/contenu`);
  assert.match(content.headers()["content-security-policy"], /^sandbox allow-scripts allow-forms allow-downloads; default-src 'none'/);
  const forged = await context.request.post(`${url}/app/page/health/${stored.id}/api`, { data: { csrf: "faux", op: "bases" } });
  assert.equal(forged.status(), 403);
  // Session sans cookie CSRF au départ : le pont relit le cookie posé par la première réponse, l'API répond 200 et la page n'affiche pas d'erreur.
  const session = (await context.cookies()).find((c) => c.name === "arcula_session");
  assert.ok(session, "cookie de session du compte");
  for (const [nom, cible, attendu] of [
    // Page applicative plein écran (/apps/{slug}) : le bouton de reprise de la séance s’affiche.
    ["application", `${url}/apps/entrainement/`, null],
    // Table via le pont de la vue tableur (host()).
    ["table", `${url}/app/base/health/${ids.carnet}`, null],
    // Fichiers via le pont du dépôt (host()).
    ["fichiers", `${url}/app/files/health`, "plan-essai.csv"],
  ]) {
    const froide = await browser.newContext({ viewport: { width: 390, height: 844 }, locale: "fr-FR" });
    await froide.addCookies([{ name: "arcula_session", value: session.value, url, sameSite: "Lax", httpOnly: true }]);
    assert.equal((await froide.cookies()).length, 1, `${nom} : jar chargé sans arcula_csrf`);
    const p = await froide.newPage();
    const apiStatus = [];
    p.on("response", (r) => { if (r.url().endsWith("/api")) apiStatus.push(r.status()); });
    await p.goto(cible, { waitUntil: "networkidle" });
    const cadre = p.frameLocator("iframe.page-app");
    if (nom === "application") await cadre.locator('button[data-act="done"]').waitFor({ timeout: 15000 });
    else if (attendu) await cadre.getByText(attendu).first().waitFor({ timeout: 15000 });
    else await cadre.locator("tbody").waitFor({ timeout: 15000 });
    assert.ok(apiStatus.length >= 1, `${nom} : au moins un appel api`);
    assert.ok(apiStatus.every((s) => s === 200), `${nom} : api ${apiStatus.join(",")} au lieu de 200`);
    assert.equal(await cadre.getByText("Session expirée").count(), 0, `${nom} : aucune erreur affichée`);
    await froide.close();
  }
  // Tables : liste, ajout, modification, collage, annulation, retrait, import et export.
  await page.goto(`${url}/app/bases`);
  await page.getByRole("link", { name: /^Objectifs\b/ }).click();
  const cell = (name) => app.getByRole("textbox", { name, exact: true });
  const status = (text) => app.getByRole("status").filter({ hasText: text }).waitFor();
  const goals = async () => (await rowsOf("objectifs")).map((v) => `${v.groupe}:${v.objectif_series ?? ""}`).sort();
  await app.locator('#new [data-col="date"]').fill(today);
  await app.locator('#new [data-col="groupe"]').fill("Dos");
  await app.locator('#new [data-col="objectif_series"]').fill("8,5");
  await app.getByRole("button", { name: "Ajouter", exact: true }).click();
  await status("1 ligne ajoutée");
  const dosRow = (await app.locator('tbody tr [data-col="groupe"]').evaluateAll((els) => els.findIndex((e) => (e.value ?? e.textContent).trim() === "Dos"))) + 1;
  await app.locator(`tbody tr:nth-child(${dosRow}) [data-col="objectif_series"]`).fill("9");
  await app.locator(`tbody tr:nth-child(${dosRow}) [data-col="groupe"]`).click();
  await status("Enregistré");
  assert.deepEqual(await goals(), ["Bras (priorité):6", "Dos:9", "Jambes:6"]);
  await app.locator('#new [data-col="groupe"]').evaluate((input) => {
    const data = new DataTransfer();
    data.setData("text/plain", "Bras\t4\nÉpaules\t5\n");
    input.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  });
  await status("Ligne 1");
  await app.locator('#new [data-col="date"]').evaluate((input) => {
    const data = new DataTransfer();
    data.setData("text/plain", "01/02/2026\tBras\t4\n02/02/2026\tPectoraux\t5\n");
    input.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  });
  await status("2 lignes ajoutées");
  assert.deepEqual(await goals(), ["Bras (priorité):6", "Bras:4", "Dos:9", "Jambes:6", "Pectoraux:5"]);
  await app.getByRole("button", { name: "Annuler", exact: true }).click();
  await status("Annulé");
  assert.deepEqual(await goals(), ["Bras (priorité):6", "Dos:9", "Jambes:6"]);
  await app.getByRole("checkbox", { name: `Sélectionner la ligne ${dosRow}` }).check();
  await app.getByRole("button", { name: "Retirer la sélection" }).click();
  await app.getByRole("button", { name: "Confirmer le retrait (1)" }).click();
  await status("retirée");
  assert.deepEqual(await goals(), ["Bras (priorité):6", "Jambes:6"]);
  await app.locator("#csv").setInputFiles({ name: "demo.csv", mimeType: "text/csv", buffer: Buffer.from("date;groupe;objectif_series\n2026-03-01;=Mollets;3\n") });
  await app.getByRole("button", { name: "Ajouter 1 ligne" }).click();
  await status("1 ligne ajoutée");
  const csv = await (await context.request.get(page.url() + "/export.csv")).text();
  assert.match(csv, /"date";"groupe";"objectif_series"/);
  assert.match(csv, /"'=Mollets";"3"/);
  await noOverflow(page);
  await shoot("table-telephone");
  await page.setViewportSize({ width: 1440, height: 900 });
  await shoot("table-ordinateur");
  await page.goto(`${url}/app/bases`);
  await shoot("tables-liste");
  // The embedded table and its controls use the same language as the host page.
  const english = await browser.newContext({ locale: "en-GB", storageState: await context.storageState() });
  try {
    const p = await english.newPage();
    await p.goto(`${url}/app/base/health/${ids.objectifs}`);
    const grid = p.frameLocator("iframe.page-app");
    const count = grid.getByRole("status");
    await count.getByText("3 rows", { exact: true }).waitFor();
    assert.equal(await p.locator("html").getAttribute("lang"), "en");
    assert.equal(await grid.locator("html").getAttribute("lang"), "en");
    const filter = grid.getByRole("searchbox", { name: "Filter Groupe" });
    await filter.fill("Jambes");
    await count.getByText("1 row", { exact: true }).waitFor();
    await grid.getByRole("checkbox", { name: "Select row 1" }).check();
    await grid.getByRole("button", { name: "Remove selected rows" }).click();
    await grid.getByRole("button", { name: "Confirm removal (1)" }).waitFor();
    await filter.fill("nothing matches");
    await count.getByText("0 rows", { exact: true }).waitFor();
    const [download] = await Promise.all([
      p.waitForEvent("download"),
      p.getByRole("link", { name: "Export CSV" }).click(),
    ]);
    assert.match(download.suggestedFilename(), /Objectifs.*\.csv$/);
    await grid.locator("#csv").setInputFiles({ name: "empty.csv", mimeType: "text/csv", buffer: Buffer.alloc(0) });
    await count.getByText("No rows to import.", { exact: true }).waitFor();

    await p.goto(`${url}/app/files`);
    await p.getByRole("heading", { name: "Files", exact: true }).waitFor({ timeout: 5000 });
    const space = p.getByRole("link", { name: "Ailleurs", exact: true });
    assert.match(await space.locator("..").innerText(), /0 files/);
    await space.click();
    const files = p.frameLocator("iframe.page-app");
    const fileStatus = files.getByRole("status");
    assert.equal(await files.locator("html").getAttribute("lang"), "en");
    await files.getByText("Add a file", { exact: true }).waitFor();
    await files.getByText(/Drag it here or tap to choose/).waitFor();
    await fileStatus.getByText("No files yet.", { exact: true }).waitFor();
    await files.locator("#pick").setInputFiles({
      name: "sample.csv", mimeType: "text/csv", buffer: Buffer.from("name,value\nExample,1\n"),
    });
    await fileStatus.getByText("1 file", { exact: true }).waitFor();
    await p.reload();
    await fileStatus.getByText("1 file", { exact: true }).waitFor();
    await files.getByRole("button", { name: "Preview: sample.csv" }).click();
    await files.getByRole("cell", { name: "Example" }).waitFor();
    await files.getByRole("button", { name: "Remove: sample.csv" }).click();
    await files.getByRole("button", { name: "Confirm removal: sample.csv" }).click();
    await fileStatus.getByText("No files yet.", { exact: true }).waitFor();
  } finally {
    await english.close();
  }
  // Fichiers : dépôt, aperçu, refus d'une page, téléchargement, import dans une table, retrait.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${url}/app/files/health`);
  const demo = { name: "releve-demo.csv", mimeType: "text/csv", buffer: Buffer.from("date;groupe;objectif_series\n2026-04-01;Trapèzes;2\n") };
  await app.locator("#pick").setInputFiles(demo);
  await app.getByText("releve-demo.csv", { exact: true }).waitFor();
  await app.getByRole("button", { name: "Aperçu : releve-demo.csv" }).click();
  await app.getByRole("cell", { name: "Trapèzes" }).waitFor();
  await noOverflow(page.frames()[1]);
  await shoot("fichiers-telephone");
  const download = page.waitForEvent("download");
  await app.getByRole("button", { name: "Télécharger : releve-demo.csv" }).click();
  assert.equal((await download).suggestedFilename(), "releve-demo.csv");
  await app.locator("#pick").setInputFiles({ name: "piege.app.html", mimeType: "text/html", buffer: Buffer.from("<script></script>") });
  await app.getByRole("status").filter({ hasText: "Ce type de fichier n'est pas accepté" }).waitFor();
  await page.goto(`${url}/app/bases`);
  await page.getByRole("link", { name: /^Objectifs\b/ }).click();
  await app.getByRole("combobox", { name: "Importer un fichier déposé" }).selectOption({ label: "releve-demo.csv" });
  await app.getByRole("button", { name: "Ajouter 1 ligne" }).click();
  await status("1 ligne ajoutée");
  assert.ok((await goals()).includes("Trapèzes:2"));
  await page.goto(`${url}/app/files/health`);
  await app.getByRole("button", { name: "Retirer : releve-demo.csv" }).click();
  await app.getByRole("button", { name: "Confirmer le retrait : releve-demo.csv" }).click();
  await app.getByText("releve-demo.csv", { exact: true }).waitFor({ state: "detached" });
  // Finances : trajectoire simulée, saisie rapide, import d'un relevé sans perdre le sens des montants.
  await tool("space_create", { name: "finances" });
  const later = (n) => { const d = new Date(now.getFullYear(), now.getMonth() + n, 1); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`; };
  const ago = (n) => { const d = new Date(now); d.setDate(d.getDate() - n); return [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((x) => String(x).padStart(2, "0")).join("-"); };
  await base("operations", "finances", "Opérations", [col("date", "date", true), col("libelle", "text", true), col("categorie"), col("montant_eur", "number")], [
    { date: ago(40), libelle: "Courses d'essai", categorie: "Alimentation", montant_eur: -300 },
    { date: ago(20), libelle: "Sortie d'essai", categorie: "Loisirs", montant_eur: -120 },
    { date: ago(5), libelle: "Veste d'essai", categorie: "Vêtements", montant_eur: -60 },
  ]);
  await base("soldes", "finances", "Soldes", [col("date", "date", true), col("compte", "text", true), col("solde_eur", "number")], [{ date: today, compte: "Compte d'essai", solde_eur: 1200 }, { date: today, compte: "Livret d'essai", solde_eur: 5000 }]);
  await base("trajectoire", "finances", "Trajectoire", [col("mois", "text", true), col("objectif"), col("trajectoire_eur", "number")], [0, 1, 2].flatMap((n) => [{ mois: later(n), objectif: "Coussin d'essai", trajectoire_eur: 1000 + 100 * n }, { mois: later(n), objectif: "Autre but d'essai", trajectoire_eur: -500 + 10 * n }]));
  await base("reglages", "finances", "Réglages", [col("reglage", "text", true), col("valeur", "number", true)], []);
  await tool("file_put", { space: "finances", name: "banque-essai.csv", mime: "text/csv", base64: Buffer.from(`Date;Libellé;Débit;Crédit\n${today};Achat d'essai;12,50;\n${today};Rentrée d'essai;;300,00\n`).toString("base64") });
  await tool("file_put", { space: "finances", name: "rapport-essai.md", mime: "text/markdown", base64: Buffer.from("Rapport d'essai\nLe budget est tenu.").toString("base64") });
  const money = await put("finances", "finances.app.html", readFileSync(new URL("../../examples/apps/finances.app.html", import.meta.url), "utf8"), "text/html");
  await page.goto(`${url}/app/page/finances/${money.id}`);
  // Carte de paie : montant la veille de la prochaine paie, deux courbes, hypothèse, jour de paie réglable, dernier rapport.
  await app.getByText("Solde la veille de la prochaine paie").waitFor();
  const expectedEve = (payday) => {
    const t = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 12);
    let pay;
    for (let off = 0; off < 3 && !pay; off++) {
      const last = new Date(t.getFullYear(), t.getMonth() + off + 1, 0).getDate();
      const c = new Date(t.getFullYear(), t.getMonth() + off, Math.min(payday, last), 12);
      if (c > t) pay = c;
    }
    const eve = new Date(pay.getFullYear(), pay.getMonth(), pay.getDate() - 1, 12);
    const days = Math.round((eve - t) / 86400000);
    return { days, label: `${String(eve.getDate()).padStart(2, "0")}/${String(eve.getMonth() + 1).padStart(2, "0")}` };
  };
  const eve28 = expectedEve(28);
  const rest = Math.round(1200 - (300 / 41) * eve28.days);
  const phrase = await app.locator("#paie .phrase").innerText();
  assert.match(phrase.replace(/[\u00a0\u202f]/g, " "), new RegExp(`^Il te (restera|manquera) .* le ${eve28.label.replace("/", "\\/")}\\.$`));
  assert.equal(Number((await app.locator("#paie .amount").innerText()).replace(/[^0-9-]/g, "").replace(/^-?/, (m) => (rest < 0 ? "-" : ""))), rest);
  await app.getByText("Épargne non comptée : 5").waitFor();
  await app.getByText(/Solde au \d\d\/\d\d\./).waitFor();
  await app.getByText("Hypothèse :").waitFor();
  await app.getByText("Probable (avec imprévus)").waitFor();
  await app.getByRole("img", { name: /Solde prévu et solde probable/ }).waitFor();
  assert.equal(await app.locator("#paie .paycfg strong").innerText(), "28");
  await app.getByRole("button", { name: "Jour de paie, un jour plus tard" }).click();
  assert.equal(await app.locator("#paie .paycfg strong").innerText(), "29");
  // Le réglage survit au rechargement de la page (stocké dans l'espace, pas dans le navigateur).
  await page.waitForTimeout(1500);
  assert.deepEqual(await rowsOf("reglages"), [{ reglage: "jour_de_paie", valeur: 29 }]);
  await page.goto(`${url}/app/page/finances/${money.id}`);
  await app.getByText("Solde la veille de la prochaine paie").waitFor();
  assert.equal(await app.locator("#paie .paycfg strong").innerText(), "29");
  await app.getByRole("button", { name: "Jour de paie, un jour plus tôt" }).click();
  assert.equal(await app.locator("#paie .paycfg strong").innerText(), "28");
  await page.waitForTimeout(1500);
  await page.goto(`${url}/app/page/finances/${money.id}`);
  await app.getByText("Solde la veille de la prochaine paie").waitFor();
  assert.equal(await app.locator("#paie .paycfg strong").innerText(), "28");
  // Changée par un assistant, la donnée s'affiche dans la page.
  const [setting] = (await tool("base_rows", { base: ids.reglages })).items;
  await tool("base_update", { row: setting.id, values: { reglage: "jour_de_paie", valeur: 12 }, reason: "essai" });
  await page.goto(`${url}/app/page/finances/${money.id}`);
  await app.getByText("Solde la veille de la prochaine paie").waitFor();
  assert.equal(await app.locator("#paie .paycfg strong").innerText(), "12");
  await tool("base_update", { row: (await tool("base_rows", { base: ids.reglages })).items[0].id, values: { reglage: "jour_de_paie", valeur: 28 }, reason: "essai" });
  await page.goto(`${url}/app/page/finances/${money.id}`);
  await app.getByText("Solde la veille de la prochaine paie").waitFor();
  await app.getByRole("heading", { name: "rapport-essai.md" }).waitFor();
  await app.getByRole("button", { name: "Lire" }).click();
  await app.getByText("Le budget est tenu.").waitFor();
  await noOverflow(page.frames()[1]);
  await shoot("finances-paie-telephone");
  await page.setViewportSize({ width: 1440, height: 900 });
  await shoot("finances-paie-ordinateur");
  await page.setViewportSize({ width: 390, height: 844 });
  await app.getByRole("button", { name: "Trajectoire", exact: true }).click();
  await app.getByRole("button", { name: "Autre but d'essai" }).click();
  await app.getByRole("heading", { name: "Autre but d'essai" }).waitFor();
  await app.getByRole("button", { name: "Coussin d'essai" }).click();
  await app.getByRole("button", { name: "Plus 50 euros par mois" }).click();
  await app.getByText("d'écart").waitFor();
  await shoot("finances-trajectoire");
  await app.getByRole("button", { name: "Dépenses", exact: true }).click();
  await app.locator("#spend").getByRole("button", { name: "+ Dépense" }).click();
  await app.getByRole("textbox", { name: "Montant" }).fill("4,20");
  await app.getByRole("textbox", { name: "Libellé" }).fill("Café d'essai");
  await app.getByRole("button", { name: "Enregistrer" }).click();
  await app.locator("#spend").getByText("Café d'essai").waitFor();
  await app.getByRole("button", { name: "Import", exact: true }).click();
  await app.getByRole("button", { name: "banque-essai.csv" }).click();
  await app.getByRole("cell", { name: "Rentrée d'essai" }).waitFor();
  await shoot("finances-import");
  await app.getByRole("button", { name: "Importer les lignes cochées" }).click();
  await app.getByRole("heading", { name: "Importer un relevé" }).waitFor();
  assert.equal(await app.getByRole("dialog").filter({ visible: true }).count(), 0);
  assert.deepEqual((await rowsOf("operations")).map((v) => v.montant_eur).sort((a, b) => a - b), [-300, -120, -60, -12.5, -4.2, 300]);
  await app.getByRole("button", { name: "Aperçu", exact: true }).click();
  await noOverflow(page.frames()[1]);
  await shoot("finances-apercu-telephone");
  await page.setViewportSize({ width: 1440, height: 900 });
  await shoot("finances-apercu-ordinateur");
  await page.setViewportSize({ width: 390, height: 844 });
  // Relevé d'avant la dernière paie : aucune projection, le dernier solde connu avec sa date et une consigne.
  const soldeRows = await tool("base_rows", { base: ids.soldes, limit: 10 });
  const old = ago(60);
  for (const r of soldeRows.items) await tool("base_update", { row: r.id, values: { ...r.values, date: old }, reason: "essai : relevé périmé" });
  await page.goto(`${url}/app/page/finances/${money.id}`);
  await app.getByText("Dernier solde connu").waitFor();
  const oldLabel = `${old.slice(8, 10)}/${old.slice(5, 7)}`;
  await app.getByText(`Relevé du ${oldLabel}, d’avant ta dernière paie : dépose un relevé récent pour voir la suite.`).waitFor();
  assert.equal(await app.getByText(/Il te (restera|manquera)/).count(), 0);
  assert.equal(await app.getByText("Hypothèse").count(), 0);
  assert.equal(await app.getByRole("img", { name: /Solde prévu et solde probable/ }).count(), 0);
  await noOverflow(page.frames()[1]);
  await shoot("finances-releve-perime");
  for (const r of (await tool("base_rows", { base: ids.soldes, limit: 10 })).items) await tool("base_update", { row: r.id, values: { ...r.values, date: today }, reason: "essai : retour au relevé du jour" });
  await page.goto(`${url}/app/page/finances/${money.id}`);
  await app.getByText(/Il te (restera|manquera)/).waitFor();
  assert.equal(await app.getByText("Dernier solde connu").count(), 0);
  // Mois en cours vide : on affiche le dernier mois avec des données, avec un sélecteur de mois.
  const oldDay = ago(75), MOIS = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];
  const oldMonth = `${MOIS[+oldDay.slice(5, 7) - 1]} ${oldDay.slice(0, 4)}`;
  for (const r of (await tool("base_rows", { base: ids.operations, limit: 50 })).items) await tool("base_update", { row: r.id, values: { ...r.values, date: oldDay }, reason: "essai : mois en cours vide" });
  await page.goto(`${url}/app/page/finances/${money.id}`);
  await app.getByRole("button", { name: "Dépenses", exact: true }).click();
  await app.locator("#spend").getByText(new RegExp(`n’a pas encore d’opération : on affiche ${oldMonth}`)).waitFor();
  assert.equal(await app.locator("#monthsel").first().inputValue(), oldDay.slice(0, 7));
  assert.notEqual(await app.locator("#spend .tile strong").innerText(), "0 €");
  await noOverflow(page.frames()[1]);
  await shoot("finances-depenses-mois-precedent");
  await app.getByRole("button", { name: "Aperçu", exact: true }).click();
  await app.locator("#overview").getByText(`Flux de ${oldMonth}`).waitFor();
  await app.locator("#overview").getByText(`Dépenses de ${oldMonth}`).waitFor();
  await app.getByRole("button", { name: "Dépenses", exact: true }).click();
  await app.locator("#spend #monthsel").selectOption(today.slice(0, 7));
  await app.locator("#spend").getByText("aucune dépense dans ce mois").waitFor();
  await app.locator("#spend #monthsel").selectOption(oldDay.slice(0, 7));
  assert.equal(await app.locator("#spend .tile .k").innerText(), oldMonth);
  // Tableau générique : cartes d'un manifeste, ajout, modification et retrait.
  const board = { cards: [{ type: "kpi", title: "Groupes suivis", base: ids.objectifs, aggregate: "count" }, { type: "table", title: "Objectifs", base: ids.objectifs, columns: ["groupe", "objectif_series"], sort: "groupe" }] };
  const template = readFileSync(new URL("../../examples/apps/cartes.app.html", import.meta.url), "utf8");
  assert.ok(template.includes("const BOARD=null;"));
  const cartes = await put("health", "cartes.app.html", template.replace("const BOARD=null;", () => `const BOARD=${JSON.stringify(board)};`), "text/html");
  await page.goto(`${url}/app/page/health/${cartes.id}`);
  await app.getByText("Groupes suivis").waitFor();
  await app.getByRole("button", { name: "Ajouter : Objectifs" }).click();
  await app.getByLabel("Date").fill(today);
  await app.getByLabel("Groupe").fill("Avant-bras");
  await app.getByLabel("Objectif series").fill("7");
  await app.getByRole("button", { name: "Enregistrer" }).click();
  await app.getByRole("button", { name: "Avant-bras" }).click();
  await app.getByLabel("Objectif series").fill("2");
  await app.getByRole("button", { name: "Enregistrer" }).click();
  await status("Enregistré");
  assert.ok((await goals()).includes("Avant-bras:2"));
  await noOverflow(page.frames()[1]);
  await shoot("cartes-telephone");
  await app.getByRole("button", { name: "Avant-bras" }).click();
  await app.getByRole("button", { name: "Retirer" }).click();
  await app.getByRole("button", { name: "Confirmer le retrait" }).click();
  await app.getByRole("button", { name: "Avant-bras" }).waitFor({ state: "detached" });
  assert.ok(!(await goals()).includes("Avant-bras:2"));
  await tool("space_create", { name: "sport" });
  // Catalogue : importer dans une instance jetable et laisser la banque d'origine intacte.
  const raw = process.env.ROBUSTUS_CATALOGUE_SNAPSHOTS;
  const legacyNames = raw ? ["2 Handed Kettlebell Swing", "Ab Roller"] : ["Flexion repère"];
  const legacyRows = Array.from({ length: 20 }, (_, i) => ({
    exercice: legacyNames[i] ?? `Mouvement fictif ${i}`,
    repos_s: 45 + i,
    consigne: `Consigne fictive ${i}`,
    actif: i !== 19,
  }));
  const legacyCols = [col("exercice", "text", true), col("repos_s", "integer"), col("consigne"), col("variantes"), col("actif", "bool")];
  await base("legacy", "sport", "Banque d'exercices", legacyCols, legacyRows);
  await base("w2-log", "sport", "Carnet", [
    col("date", "date", true), col("exercice", "text", true), col("serie", "integer"),
    col("charge_prevue", "number"), col("statut"),
  ], []);
  const fakeWger = [1, 2, 3].map((id) => ({
    id, license: 2, license_author: "Crédit d’essai", variation_group: id < 3 ? 100 : null,
    muscles: [{ name: "Quads" }], equipment: [{ name: "Dumbbell" }],
    translations: [{
      language: 12, name: ["Flexion repère", "Élévation fictive", "Ligne sans crédit"][id - 1],
      description_source: "Description de recette.", license: 2, license_author: id === 3 ? "" : "Crédit d’essai",
    }],
  }));
  const fakeFree = [{
    id: "demonstration", name: "Tirage fictif à la poulie", primaryMuscles: ["lats"],
    secondaryMuscles: ["biceps"], equipment: "cable", category: "strength",
    instructions: ["Description de recette."], level: "beginner",
  }, {
    id: "doublon", name: "Elevation fictive", primaryMuscles: ["quadriceps"],
    equipment: "dumbbell", instructions: [],
  }];
  const wgerPath = raw ? join(raw, "wger.json") : join(dir, "wger.json");
  const freePath = raw ? join(raw, "free-exercise-db.json") : join(dir, "free-exercise-db.json");
  if (!raw) {
    writeFileSync(wgerPath, JSON.stringify(fakeWger));
    writeFileSync(freePath, JSON.stringify(fakeFree));
  }
  const legacy = join(dir, "banque-originale.json");
  writeFileSync(legacy, JSON.stringify({ columns: legacyCols, rows: (await tool("base_rows", { base: ids.legacy })).items }));
  const keyFile = join(dir, "cle-recette");
  writeFileSync(keyFile, key, { mode: 0o600 });
  const prepared = join(dir, "catalogue.json");
  const importer = fileURLToPath(new URL("../import/catalogue_exercices.py", import.meta.url));
  const command = [importer, "--ancien", legacy, "--wger", wgerPath, "--free-exercise-db", freePath,
    "--sortie", prepared, "--nom", "Banque d'exercices (avec crédits)",
    "--charger", url + "/mcp", "--espace", "sport", "--cle-fichier", keyFile];
  execFileSync("python3", command);
  execFileSync("python3", command); // Un second chargement doit être sans doublon.
  const catalogue = JSON.parse(readFileSync(prepared, "utf8"));
  if (shots) writeFileSync(join(shots, "robustus-migration.json"), JSON.stringify(catalogue.report, null, 2));
  const newBank = (await tool("base_list", { space: "sport" })).find(b => b.name === catalogue.name);
  const oldBank = (await tool("base_list", { space: "sport" })).find(b => b.id === ids.legacy);
  assert.equal(newBank.rows, catalogue.rows.length);
  assert.equal(oldBank.rows, 20);
  assert.ok(catalogue.rows.some(row => row.values.source === "wger" && row.values.auteur));
  assert.ok(catalogue.rows.some(row => row.values.source === "free-exercise-db" && row.values.licence === "Unlicense"));
  for (const before of legacyRows) {
    const saved = await tool("base_rows", { base: newBank.id, filters: { exercice: before.exercice } });
    assert.equal(saved.items.length, 1);
    const after = saved.items[0].values;
    for (const [field, value] of Object.entries(before)) assert.equal(after[field], value);
  }
  if (!raw) {
    assert.equal(catalogue.report.rapprochements, 1);
    assert.equal(catalogue.report.wger_sans_texte_credite, 1);
    assert.equal(catalogue.report.doublons_free, 1);
    assert.equal(catalogue.rows.length, 22);
  } else {
    assert.equal(catalogue.rows.find(row => row.values.exercice === legacyNames[0]).values.source, "wger");
    assert.equal(catalogue.rows.find(row => row.values.exercice === legacyNames[1]).values.source, "free-exercise-db");
  }
  if (!raw) {
    // Une liste de crédits assez longue pour exercer deux chargements au clavier.
    const credited = catalogue.rows.find(row => row.values.source === "free-exercise-db").values;
    await tool("base_add", {
      base: newBank.id,
      rows: Array.from({ length: 82 }, (_, i) => ({
        values: { ...credited, exercice: `Crédit fictif ${String(i + 1).padStart(2, "0")}` },
      })),
    });
  }
  await base("w2-plan", "sport", "Programme", [
    col("seance", "text", true), col("exercice", "text", true), col("regle_arret"),
    col("series", "integer"), col("reps_min", "integer"), col("reps_max", "integer"),
  ], [{ seance: "Séance d’essai", exercice: legacyNames[0], series: 3, reps_min: 8, reps_max: 10 }]);
  const sport = await put("sport", "entrainement.app.html", source, "text/html");
  await page.goto(`${url}/app/page/sport/${sport.id}`);
  await app.getByRole("button", { name: "Dossier", exact: true }).click();
  await app.locator("#dbank summary").click();
  const search = app.getByRole("searchbox", { name: "Rechercher un exercice" });
  const imported = catalogue.rows.find(row => row.values.source === "wger" && row.values.groupe && row.values.materiel).values;
  const choice = app.getByRole("button", { name: "Fiche : " + imported.exercice, exact: true });
  await search.fill(imported.exercice.normalize("NFD").replace(/\p{M}/gu, ""));
  await app.locator('[data-bank-filter="muscle"]').selectOption(imported.groupe.split(" / ")[0]);
  await app.locator('[data-bank-filter="equipment"]').selectOption(imported.materiel.split(" / ")[0]);
  await choice.waitFor();
  await noOverflow(page.frames()[1]);
  if (shots) await page.screenshot({ path: join(shots, "robustus-banque-390x844.png"), scale: "css" });
  await search.fill("aucunexercicefictifnecorrespond");
  await app.getByText("Aucun exercice ne correspond.").waitFor();
  await search.fill(imported.exercice);
  await choice.click();
  await app.getByText(new RegExp("Source : wger")).waitFor();
  if (shots) await page.screenshot({ path: join(shots, "robustus-fiche-390x844.png"), scale: "css" });
  await app.getByRole("button", { name: "Annuler", exact: true }).click();
  await app.getByRole("button", { name: "Crédits", exact: true }).click();
  await app.getByRole("heading", { name: "Crédits" }).waitFor();
  await noOverflow(page.frames()[1]);
  if (shots) await page.screenshot({ path: join(shots, "robustus-credits-390x844.png"), scale: "css" });
  if (!raw) {
    const credits = app.locator("#manage ul > li");
    const moreCredits = app.getByRole("button", { name: "Afficher plus de crédits" });
    assert.equal(await credits.count(), 40);

    await moreCredits.press("Enter");
    assert.equal(await credits.count(), 80);
    assert.ok(await credits.nth(40).evaluate(item => item === item.ownerDocument.activeElement),
      "Le focus rejoint le premier nouveau crédit.");
    await page.keyboard.press("Tab");
    assert.ok(await moreCredits.evaluate(button => button === button.ownerDocument.activeElement),
      "Tab atteint le bouton de chargement suivant.");

    await page.keyboard.press("Enter");
    assert.ok(await credits.count() > 80);
    assert.ok(await credits.nth(80).evaluate(item => item === item.ownerDocument.activeElement),
      "Le focus rejoint le premier crédit du dernier lot.");
    assert.equal(await moreCredits.count(), 0);
  }
  await app.getByRole("button", { name: "Retour au dossier" }).click();
  await app.locator("#dplan summary").click();
  await app.getByRole("button", { name: "Nouveau programme" }).click();
  await app.locator('[data-act="pg-ai"]').click();
  await app.getByRole("button", { name: "Haltères et banc" }).click();
  await app.getByRole("button", { name: "Préparer le texte pour l’IA" }).click();
  const suggestions = (await app.getByRole("textbox", { name: "Texte à copier" }).inputValue())
    .split("Exercices déjà présents dans l'application\n")[1];
  assert.ok(suggestions.split("\n").length <= 60);
  if (!raw) {
    assert.match(suggestions, /Élévation fictive/);
    assert.doesNotMatch(suggestions, /Tirage fictif à la poulie/);
  }
  console.log(`ok : catalogue (${newBank.rows} lignes), rechargement idempotent, 20 lignes préservées, filtres, crédits, texte IA`);
  await browser.close();
  console.log("ok : entraînement, séance, journal, signes, finances, isolement");
} finally {
  server.kill();
  rmSync(dir, { recursive: true, force: true });
}

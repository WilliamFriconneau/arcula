import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
const html = readFileSync(process.argv[2], "utf8");
const block = html.match(/\/\/ <groupe-musculaire>([\s\S]*?)\/\/ <\/groupe-musculaire>/)[1];
const plain = (g) => String(g || "").toLowerCase().replace(/\(.*?\)/g, "").trim();
const bank = [
  { exercice: "Triceps corde poulie haute", groupe: "Triceps" },
  { exercice: "Rowing d'essai", groupe: "Dos", groupe_secondaire: "Biceps" },
  { exercice: "Curl incliné haltères", groupe: "Biceps" },
  { exercice: "Curl poulie", groupe: "Biceps" },
  { exercice: "Tirage horizontal calé", groupe: "Dos" },
  { exercice: "Tirage vertical", groupe: "Dos" },
  { exercice: "Développé incliné", groupe: "Pectoraux" },
  { exercice: "Leg extension", groupe: "Quadriceps" },
  { exercice: "Squat", groupe: "Quadriceps" },
  { exercice: "Leg curl assis", groupe: "Ischios / fessiers" },
  { exercice: "Soulevé de terre", groupe: "Ischios / fessiers" },
];
const f = new Function("bank", "plain", block + "; return {groupOf, groupTokens, weight};")(bank, plain);
const cases = {
  "Triceps corde poulie": "Triceps", "Biceps haltères": "Biceps", "Hammer curl": "Biceps",
  "Développé poitrine incliné": "Pectoraux", "Tirage vertical": "Dos", "Leg extension": "Quadriceps",
  "Leg curl assis": "Ischios / fessiers", "Soulevé de terre roumain": "Ischios / fessiers",
  "Développé militaire": "Épaules", "Machine inventée": null, "Vélo": null, "": null,
};
for (const [name, group] of Object.entries(cases)) assert.equal(f.groupOf(name), group, name);
// L'objectif « Ischios / fessiers » reconnaît le groupe composé de la banque.
assert.ok(f.groupTokens(f.groupOf("Leg curl assis")).some((p) => f.groupTokens("Ischios / fessiers").includes(p)));
assert.equal(f.weight("Rowing d'essai", ["biceps"]), 0.5);
assert.equal(f.weight("Rowing d'essai", ["dos"]), 1);
assert.equal(f.weight("Hammer curl", ["triceps"]), 0);
console.log("décompte par muscle : ok (" + Object.keys(cases).length + " cas)");

// Charge sur 7 jours depuis le carnet.
const blk = html.match(/\/\/ <charge-activite>([\s\S]*?)\/\/ <\/charge-activite>/)[1];
const c = new Function(blk + "; return {isSet, loadOf, weekLoad};")();
const act = (date, extra) => ({ date, statut: "fait", exercice: "Activité", ...extra });
const vals = [
  act("2026-12-10", { charge_trimp: 40.4 }), act("2026-12-07", { charge_trimp: 30 }), act("2026-12-03", { charge_trimp: 99 }),
  act("2026-12-09", { charge_trimp: 50, statut: "prévu" }), act("2026-12-08", { duree_min: 25 }),
  { date: "2026-12-10", statut: "fait", exercice: "Squat", serie: 1, charge: 60, reps: 8 },
];
const w = c.weekLoad(vals, "2026-12-03", "2026-12-10");
assert.equal(w.total, 70.4); assert.equal(w.count, 2); assert.equal(w.kind, "trimp"); assert.equal(w.last, "2026-12-10");
assert.equal(c.weekLoad([act("2026-12-10", { duree_min: 25 })], "2026-12-03", "2026-12-10"), null);
assert.equal(c.weekLoad([act("2026-12-10", { charge_srpe: 120 })], "2026-12-03", "2026-12-10").kind, "srpe");
assert.equal(c.weekLoad([act("2026-12-10", { charge_srpe: 120 }), act("2026-12-09", { charge_trimp: 10 })], "2026-12-03", "2026-12-10").kind, "mixte");
assert.equal(c.isSet(act("2026-12-10", { charge_trimp: 40 })), false); assert.equal(c.isSet(vals[5]), true);
console.log("charge sur 7 jours depuis le carnet : ok");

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
const c = new Function(blk + "; return {isSet, weekLoad};")();
const set = (date, extra) => ({ date, statut: "fait", exercice: "Squat", serie: 1, charge: 60, reps: 8, ...extra });
const act = (date, extra) => ({ date, statut: "fait", exercice: "Activité", duree_min: 40, ...extra });
const vals = [
  set("2026-12-10"), set("2026-12-09", { serie: 2, charge: 62.5, reps: 6 }), set("2026-12-04", { charge: 100 }),
  set("2026-12-09", { echauffement: true, charge: 20 }), set("2026-12-08", { statut: "prévu" }),
  act("2026-12-10"), act("2026-12-08", { charge_trimp: 50 }),
];
const w = c.weekLoad(vals, "2026-12-03", "2026-12-10");
assert.equal(w.total, 60 * 8 + 62.5 * 6 + 100 * 8); assert.equal(w.count, 3);
const w7 = c.weekLoad(vals, "2026-12-04", "2026-12-10");
assert.equal(w7.total, 60 * 8 + 62.5 * 6); assert.equal(w7.count, 2);
assert.deepEqual(c.weekLoad([act("2026-12-10")], "2026-12-03", "2026-12-10"), { total: 0, count: 0 });
assert.equal(c.isSet(vals[5]), false); assert.equal(c.isSet(vals[0]), true);
console.log("charge sur 7 jours depuis les séries du carnet : ok");

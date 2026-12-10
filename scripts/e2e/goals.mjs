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

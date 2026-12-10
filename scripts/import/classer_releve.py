#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Prépare l'import d'un relevé bancaire dans la page Finances.

Lit un export .xlsx (feuilles « Date, Valeur, Libellé, Débit, Crédit ») ou un CSV « Date;Libellé;Montant »,
écarte les transferts internes (épargne, entre comptes : ce ne sont pas des dépenses), classe le reste par
catégorie avec regles-categories.json (+ des règles personnelles facultatives hors dépôt) et écrit un CSV
« Date;Libellé;Montant » par catégorie, prêt pour l'import de la page (une catégorie par passage).

  classer_releve.py releve.xlsx sortie/ [--feuilles texte,texte] [--regles-perso perso.json]
"""
import argparse, collections, csv, datetime, json, os, re, sys, zipfile
import xml.etree.ElementTree as ET

NS = {"m": "http://schemas.openxmlformats.org/spreadsheetml/2006/main", "r": "http://schemas.openxmlformats.org/officeDocument/2006/relationships"}
Q = "{%s}" % NS["m"]


def _col(ref):
    n = 0
    for c in re.match(r"[A-Z]+", ref).group():
        n = n * 26 + ord(c) - 64
    return n - 1


def lire_xlsx(chemin, feuilles=None):
    """Retourne [(nom de feuille, lignes)] ; une ligne = liste de textes."""
    z = zipfile.ZipFile(chemin)
    ss = [("".join(t.text or "" for t in si.iter(Q + "t"))) for si in ET.fromstring(z.read("xl/sharedStrings.xml")).findall("m:si", NS)] if "xl/sharedStrings.xml" in z.namelist() else []
    rels = {r.get("Id"): r.get("Target") for r in ET.fromstring(z.read("xl/_rels/workbook.xml.rels"))}
    out = []
    for s in ET.fromstring(z.read("xl/workbook.xml")).find("m:sheets", NS):
        nom = s.get("name")
        if feuilles and not any(f in nom for f in feuilles):
            continue
        cible = rels[s.get("{%s}id" % NS["r"])].lstrip("/")
        cible = cible if cible.startswith("xl/") else "xl/" + cible
        lignes = []
        for r in ET.fromstring(z.read(cible)).iter(Q + "row"):
            d = {}
            for c in r.findall("m:c", NS):
                v = c.find("m:v", NS)
                t = c.get("t")
                if t == "inlineStr":
                    d[_col(c.get("r"))] = "".join(x.text or "" for x in c.iter(Q + "t"))
                elif v is not None:
                    d[_col(c.get("r"))] = ss[int(v.text)] if t == "s" else v.text
            if d:
                lignes.append([d.get(i, "") for i in range(max(d) + 1)])
        out.append((nom, lignes))
    return out


def mouvements_xlsx(chemin, feuilles=None):
    base = datetime.date(1899, 12, 30)
    res = []
    for nom, lignes in lire_xlsx(chemin, feuilles):
        entete = next((i for i, x in enumerate(lignes) if x[:3] == ["Date", "Valeur", "Libellé"]), None)
        if entete is None:
            continue
        for x in lignes[entete + 1:]:
            if not x or not re.fullmatch(r"\d+(\.\d+)?", x[0] or ""):
                continue
            x = x + [""] * (5 - len(x))
            montant = (float(x[3]) if x[3] else 0.0) + (float(x[4]) if x[4] else 0.0)
            res.append({"date": (base + datetime.timedelta(int(float(x[0])))).isoformat(), "libelle": x[2].strip(), "montant": round(montant, 2)})
    return res


def mouvements_csv(chemin):
    with open(chemin, encoding="utf-8-sig", newline="") as f:
        lignes = list(csv.reader(f, delimiter=";"))
    return [{"date": r[0], "libelle": r[1].strip(), "montant": round(float(r[2].replace(",", ".")), 2)} for r in lignes[1:] if len(r) >= 3 and r[2]]


def charger_regles(perso=None):
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "regles-categories.json"), encoding="utf-8") as f:
        r = json.load(f)
    interne = list(r["interne"])
    cats = [[n, list(p)] for n, p in r["categories"]]
    if perso:
        with open(perso, encoding="utf-8") as f:
            p = json.load(f)
        interne = p.get("interne", []) + interne
        for nom, motifs in p.get("categories", []):
            for c in cats:
                if c[0] == nom:
                    c[1] = motifs + c[1]
                    break
            else:
                cats.append([nom, list(motifs)])
    return {"interne": [re.compile(m, re.I) for m in interne], "categories": [(n, [re.compile(m, re.I) for m in p]) for n, p in cats], "defaut": r.get("defaut", "Divers")}


def classer(libelle, regles):
    """Retourne « INTERNE » ou le nom de la catégorie."""
    if any(rx.search(libelle) for rx in regles["interne"]):
        return "INTERNE"
    for nom, motifs in regles["categories"]:
        if any(rx.search(libelle) for rx in motifs):
            return nom
    return regles["defaut"]


def ecrire(mouvements, regles, dossier):
    os.makedirs(dossier, mode=0o700, exist_ok=True)
    par = collections.defaultdict(list)
    for m in mouvements:
        par[classer(m["libelle"], regles)].append(m)
    resume = {}
    for cat, lignes in par.items():
        resume[cat] = len(lignes)
        if cat == "INTERNE":
            continue
        lignes.sort(key=lambda m: m["date"])
        with open(os.path.join(dossier, cat + ".csv"), "w", encoding="utf-8", newline="") as f:
            w = csv.writer(f, delimiter=";")
            w.writerow(["Date", "Libellé", "Montant"])
            for m in lignes:
                w.writerow([m["date"], m["libelle"], "%.2f" % m["montant"]])
    return resume


if __name__ == "__main__":
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("entree")
    a.add_argument("sortie")
    a.add_argument("--feuilles", help="morceaux de noms de feuilles à garder, séparés par des virgules")
    a.add_argument("--regles-perso")
    o = a.parse_args()
    mv = mouvements_csv(o.entree) if o.entree.lower().endswith(".csv") else mouvements_xlsx(o.entree, o.feuilles.split(",") if o.feuilles else None)
    r = ecrire(mv, charger_regles(o.regles_perso), o.sortie)
    print(json.dumps({"lues": len(mv), "a_importer": sum(v for k, v in r.items() if k != "INTERNE"), "internes_ecartees": r.get("INTERNE", 0), "par_categorie": {k: v for k, v in r.items() if k != "INTERNE"}}, ensure_ascii=False))

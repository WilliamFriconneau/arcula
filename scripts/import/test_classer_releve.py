# SPDX-License-Identifier: AGPL-3.0-only
import json, os, tempfile, unittest
import classer_releve as c

R = c.charger_regles()


class Classement(unittest.TestCase):
    def test_categories(self):
        for lib, cat in [("CARTE LIDL VILLE-EXEMPLE 03/05", "Alimentation"), ("PRLV SEPA FOURNISSEUR EDF CLIENT", "Logement"),
                         ("PH VILLE-EXEMPLE 02/05 CARTE", "Soins"), ("PRLV SEPA OPERATEUR ORANGE", "Abonnements"),
                         ("PRLV SEPA AMAZON PAYMENTS", "Loisirs"), ("CARTE AU MOULIN 04/05", "Divers"), ("CARTE TOTALEMENT BIO", "Divers"), ("CARTE ORANGERIE DU PARC", "Divers"), ("PRLV FREEBOX", "Abonnements"), ("CARTE OPTIQUE", "Soins"), ("PEAGE AUTOROUTE 04/05", "Transport")]:
            self.assertEqual(c.classer(lib, R), cat, lib)

    def test_transferts_internes_ecartes(self):
        for lib in ["VIR LIVRET EXEMPLE VERS COURANT", "VIR EPARGNE ENFANT", "PLAN ASSUR VIE X1", "DEBLOCAGE PRET 12", "DECOUVERT"]:
            self.assertEqual(c.classer(lib, R), "INTERNE", lib)

    def test_regles_perso_passent_avant(self):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "perso.json")
            json.dump({"interne": ["^VIR DE MME EXEMPLE"], "categories": [["Alimentation", ["BOUCHERIE DU COIN"]]]}, open(p, "w"))
            r = c.charger_regles(p)
            self.assertEqual(c.classer("VIR DE MME EXEMPLE", r), "INTERNE")
            self.assertEqual(c.classer("BOUCHERIE DU COIN 01/02", r), "Alimentation")
            self.assertEqual(c.classer("BOUCHERIE DU COIN 01/02", R), "Divers")

    def test_ecriture_un_csv_par_categorie(self):
        mv = [{"date": "2026-01-02", "libelle": "CARTE LIDL X", "montant": -12.5}, {"date": "2026-01-03", "libelle": "VIR LIVRET EXEMPLE", "montant": -50.0},
              {"date": "2026-01-04", "libelle": "VIR PAIE EXEMPLE", "montant": 2000.0}]
        with tempfile.TemporaryDirectory() as d:
            res = c.ecrire(mv, R, d)
            self.assertEqual(res, {"Alimentation": 1, "INTERNE": 1, "Divers": 1})
            self.assertEqual(sorted(os.listdir(d)), ["Alimentation.csv", "Divers.csv"])
            self.assertIn("2026-01-02;CARTE LIDL X;-12.50", open(os.path.join(d, "Alimentation.csv"), encoding="utf-8").read())


if __name__ == "__main__":
    unittest.main()

// SPDX-License-Identifier: AGPL-3.0-only
// The app without a server: a folder is chosen, an audio becomes a note in
// it, and the note is still listed at the next launch. `essai.sh` then checks
// the files themselves.

import XCTest

final class SansServeur: Essai {
    func testUnAudioDevientUneNoteDuDossier() throws {
        try lancer()
        let dossier = bouton("Utiliser un dossier sur ce Mac…", "")
        attendre(dossier)
        dossier.click()
        désigner(try variable("SCRIBE_FOLDER"))

        // An empty folder says what to do.
        let choisir = bouton("Choisir un fichier…", "")
        attendre(choisir)
        capture("d1-dossier-vide")
        choisir.click()
        désigner(try variable("SCRIBE_AUDIO"))
        attendre(texte("reunion"))
        capture("d2-note-du-dossier")

        app.typeKey(",", modifierFlags: .command)
        let connecter = bouton("Se connecter…", "")
        attendre(connecter)
        capture("d3-reglages-dossier", connecter)

        // Nothing was remembered but the folder: the list comes back from it.
        app.terminate()
        app.launch()
        attendre(texte("reunion"))

        // To a server: the first screen comes back.
        app.typeKey(",", modifierFlags: .command)
        attendre(connecter)
        connecter.click()
        let continuer = bouton("Continuer", "")
        attendre(continuer)
        continuer.click()
        attendre(bouton("Se connecter", ""))
    }
}

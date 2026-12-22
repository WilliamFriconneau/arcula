// SPDX-License-Identifier: AGPL-3.0-only
// The app without a server: a folder is chosen, an audio becomes a note in
// it, and the note is still listed at the next launch. `essai.sh` then checks
// the files themselves.

import XCTest

final class SansServeur: Essai {
    func testUnAudioDevientUneNoteDuDossier() throws {
        try lancer()
        let dossier = bouton("Choisir un dossier…", "")
        attendre(dossier)
        cliquer(dossier)
        désigner(try variable("SCRIBE_FOLDER"))

        // An empty folder says what to do.
        let choisir = bouton("Choisir un fichier…", "")
        attendre(choisir)
        capture("d1-dossier-vide")
        cliquer(choisir)
        désigner(try variable("SCRIBE_AUDIO"))
        attendre(texte("reunion"))
        capture("d2-note-du-dossier")

        réglages("Serveur", "")
        let choisirUnServeur = bouton("Choisir un serveur…", "")
        attendre(choisirUnServeur)
        capture("d3-reglages-sans-serveur", choisirUnServeur)
        cliquer(choisirUnServeur)
        let connecter = bouton("Se connecter", "")
        attendre(connecter)
        capture("d4-reglages-dossier", connecter)

        // Nothing was remembered but the folder: the list comes back from it.
        app.terminate()
        app.launch()
        attendre(texte("reunion"))

        // To a server, from the settings: the window follows, and the folder
        // is one button away.
        réglages("Stockage", "")
        try entrerAvecLaClé()
        attendre(bouton("Choisir un dossier…", ""))
    }
}

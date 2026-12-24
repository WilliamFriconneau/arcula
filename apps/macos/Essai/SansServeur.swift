// SPDX-License-Identifier: AGPL-3.0-only
// The app without a server: a folder is chosen, an audio becomes a note in
// it, and the note is still listed at the next launch. `essai.sh` then checks
// the files themselves.

import XCTest

final class SansServeur: Essai {
    func testFrançaisClair() throws { try parcours(jusquAuServeur: true) }
    func testFrançaisSombre() throws { try parcours(sombre: true) }
    func testAnglaisClair() throws { try parcours(anglais: true) }
    func testAnglaisSombre() throws { try parcours(anglais: true, sombre: true) }

    private func parcours(anglais: Bool = false, sombre: Bool = false, jusquAuServeur: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)
        let dossier = bouton("Choisir un dossier…", "Choose Folder…")
        attendre(dossier)
        cliquer(dossier)
        // One folder per trial: `essai.sh` looks into each.
        désigner(try variable("SCRIBE_FOLDERS") + "/\(suffixe)/Mes notes")

        // An empty folder says what to do.
        let choisir = bouton("Choisir un fichier…", "Choose File…")
        attendre(choisir)
        capture("d1-dossier-vide")
        cliquer(choisir)
        désigner(try variable("SCRIBE_AUDIO"))
        attendre(texte("reunion"))
        capture("d2-note-du-dossier")

        réglages("Serveur", "Server")
        let choisirUnServeur = bouton("Choisir un serveur…", "Choose Server…")
        attendre(choisirUnServeur)
        capture("d3-reglages-sans-serveur", choisirUnServeur)
        cliquer(choisirUnServeur)
        let connecter = bouton("Se connecter", "Sign In")
        attendre(connecter)
        capture("d4-reglages-dossier", connecter)

        // Nothing was remembered but the folder: the list comes back from it.
        app.terminate()
        app.launch()
        attendre(texte("reunion"))

        // A new install pointed at a folder that already holds notes lists them.
        app.terminate()
        try lancer(anglais: anglais, sombre: sombre)
        attendre(dossier)
        cliquer(dossier)
        désigner(try variable("SCRIBE_FOLDERS") + "/\(suffixe)/Mes notes")
        let note = texte("reunion")
        attendre(note)
        // In the tree is not enough: the person must see it.
        XCTAssertTrue(note.isHittable, "the note is not on screen")
        capture("d5-dossier-deja-rempli", note)

        guard jusquAuServeur else { return }
        // To a server, from the settings: the window follows, and the folder
        // is one button away.
        réglages("Stockage", "Storage")
        try entrerAvecLaClé()
        attendre(bouton("Choisir un dossier…", "Choose Folder…"))
    }
}

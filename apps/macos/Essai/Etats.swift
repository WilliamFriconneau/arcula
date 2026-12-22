// SPDX-License-Identifier: AGPL-3.0-only
// What a healthy server never shows: files that fail or wait, an access that
// ended, a folder that is gone. And the window closed while a file leaves.

import XCTest

final class États: Essai {
    func testÉtatsFrançaisClair() throws { try états() }
    func testÉtatsAnglaisSombre() throws { try états(anglais: true, sombre: true) }

    private func états(anglais: Bool = false, sombre: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)
        try entrerAvecLaClé()

        relancer(montrer: Self.fichiers)
        attendre(texte(mot("aucune parole", "no speech")))
        attendre(texte(mot("le serveur ne répond pas", "the server is not answering")))
        XCTAssertTrue(app.windows.links[mot("Changer le droit de la clé", "Change the Key’s Rights")].exists)
        capture("e1-echecs-et-attentes")

        // A waiting file is asked about before it goes.
        let supprimer = app.windows.buttons[mot("Supprimer l'envoi de trop-long.wav", "Delete the upload of trop-long.wav")].firstMatch
        attendre(supprimer)
        supprimer.click()
        let annuler = bouton("Annuler", "Cancel")
        attendre(annuler)
        capture("e2-supprimer", annuler, seul: app.sheets.firstMatch)
        annuler.click()

        // Everything was set, and the access is gone.
        relancer(["-comme-neuve", "-réglages-faits", "YES"])
        attendre(bouton("Se reconnecter", "Sign In Again"))
        attendre(bouton("Autre serveur ou clé…", "Another Server or Key…"))
        capture("e3-connexion-expiree")

        relancer(["-réglages-faits", "YES", "-mode-dossier-seul", "YES", "-dossier-markdown", "/introuvable"])
        attendre(texte(mot("Dossier introuvable", "Folder Not Found")))
        capture("e4-dossier-introuvable")
    }

    func testFermerPendantUnEnvoi() throws {
        try lancer()
        try entrerAvecLaClé()
        bouton("Choisir un fichier…", "").click()
        désigner(try variable("SCRIBE_AUDIO"))
        attendre(texte("Envoi en cours"))
        app.typeKey("w", modifierFlags: .command)
        XCTAssertTrue(app.windows.firstMatch.waitForNonExistence(timeout: 5))
        sleep(2)
        XCTAssertNotEqual(app.state, .notRunning, "l'app s'est arrêtée pendant l'envoi")

        // The window comes back, with the note.
        app.activate()
        if !app.windows.firstMatch.waitForExistence(timeout: 5) {
            app.menuBars.menuBarItems["Fenêtre"].click()
            app.menuBars.menuItems["Loculus Scribe"].firstMatch.click()
        }
        attendre(app.windows.buttons["ouvrir-la-note"].firstMatch, 90)
    }

    func testRenoncerÀLaConnexion() throws {
        try lancer()
        let connecter = bouton("Se connecter", "")
        attendre(connecter)
        connecter.click()
        let renoncer = bouton("Annuler", "")
        attendre(renoncer)
        // The system's question may have the front: the keyboard reaches the app.
        app.activate()
        renoncer.click()
        attendre(connecter)
        // Another way in still works after that.
        try entrerAvecLaClé()
    }

    private static let fichiers = """
    [
      {"id":"1","title":"reunion","source_name":"reunion.wav","state":"ready","reason":"","detail":"","progress":1,"sent_at":0,"note":"n1"},
      {"id":"2","title":"silence","source_name":"silence.m4a","state":"failed","reason":"no_speech","detail":"","progress":1,"sent_at":0,"note":null},
      {"id":"3","title":"long","source_name":"Compte rendu de la réunion mensuelle du comité de quartier, première partie.m4a","state":"waiting","reason":"unreachable","detail":"","progress":0,"sent_at":0,"note":null},
      {"id":"4","title":"droit","source_name":"idee.m4a","state":"refused","reason":"dictation_only","detail":"","progress":0,"sent_at":0,"note":null},
      {"id":"5","title":"trop-long","source_name":"trop-long.wav","state":"refused","reason":"too_large","detail":"","progress":0,"sent_at":0,"note":null}
    ]
    """
}

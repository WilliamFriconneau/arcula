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

        // Signed in elsewhere than the service: that place is the one in use,
        // and going to the other says what becomes of the notes.
        relancer(service: true)
        réglages("Stockage", "Storage")
        let service = bouton("Se connecter", "Sign In")
        attendre(service)
        capture("e0-autre-serveur", service)
        cliquer(service)
        let garder = bouton("Annuler", "Cancel")
        attendre(garder)
        capture("e0a-changer-de-serveur", garder, seul: app.sheets.firstMatch)
        cliquer(garder)

        relancer(montrer: Self.fichiers)
        attendre(texte(mot("aucune parole", "no speech")))
        attendre(texte(mot("le serveur ne répond pas", "the server is not answering")))
        XCTAssertTrue(app.windows.buttons[mot("Modifier les droits de la clé", "Change the Key’s Rights")].exists)
        XCTAssertTrue(app.windows.buttons[mot("Retirer silence.m4a de la liste", "Remove silence.m4a from the list")].exists)
        capture("e1-echecs-et-attentes")

        // A waiting file is asked about before it goes.
        let supprimer = app.windows.buttons[mot("Supprimer l’envoi de trop-long.wav", "Delete the upload of trop-long.wav")].firstMatch
        attendre(supprimer)
        cliquer(supprimer)
        let annuler = bouton("Annuler", "Cancel")
        attendre(annuler)
        capture("e2-supprimer", annuler, seul: app.sheets.firstMatch)
        cliquer(annuler)

        // Everything was set, and the access is gone.
        relancer(["-comme-neuve", "YES", "-acces-perdu", "YES"])
        attendre(bouton("Se reconnecter", "Sign In Again"))
        attendre(bouton("Un autre serveur…", "Another Server…"))
        capture("e3-connexion-expiree")

        relancer(["-réglages-faits", "YES", "-mode-dossier-seul", "YES", "-dossier-markdown", "/introuvable"])
        attendre(texte(mot("Dossier introuvable", "Folder Not Found")))
        capture("e4-dossier-introuvable")

        // The service at its own address, as anyone gets it.
        relancer(["-comme-neuve", "YES"], service: true)
        attendre(texte("scribe.loculus.dev"))
        XCTAssertFalse(texte("Arcula").exists || texte("arcula").exists)
        capture("e5-premier-lancement-du-service")

        // Signed in before the service moved: still in, at the new address.
        relancer(["-comme-neuve", "YES", "-acces-ancien", "YES"], service: true)
        attendre(bouton("Choisir un fichier…", "Choose File…"))
        réglages("Stockage", "Storage")
        attendre(bouton("Choisir un dossier…", "Choose Folder…"))
        XCTAssertFalse(bouton("Se connecter", "Sign In").exists)
        XCTAssertFalse(texte("Arcula").exists || texte("arcula").exists)
        capture("e6-adresse-suivie", bouton("Choisir un dossier…", "Choose Folder…"))
    }

    func testFermerPendantUnEnvoi() async throws {
        try lancer()
        try entrerAvecLaClé()
        // Without its icon in the menu bar, the app goes with its window.
        relancer(["-icone-barre-des-menus", "NO"])
        attendre(bouton("Choisir un fichier…", ""))
        let avant = try await arrivés()
        cliquer(bouton("Choisir un fichier…", ""))
        désigner(try variable("SCRIBE_AUDIO"))
        attendre(texte("Envoi en cours"))
        app.typeKey("w", modifierFlags: .command)

        // The app quits by itself, and not before the server has the file.
        XCTAssertTrue(app.wait(for: .notRunning, timeout: 60))
        let après = try await arrivés()
        XCTAssertEqual(après, avant + 1)
        app.launch()
        attendre(app.windows.buttons["ouvrir-la-note"].firstMatch, 90)
    }

    /// The files the server has whole.
    private func arrivés() async throws -> Int {
        let base = try variable("SCRIBE_BASE")
        let clé = try variable("SCRIBE_KEY")
        var demande = URLRequest(url: try XCTUnwrap(URL(string: base + "/voice/tasks")))
        demande.setValue("Bearer " + clé, forHTTPHeaderField: "Authorization")
        let (corps, _) = try await URLSession.shared.data(for: demande)
        let réponse = try XCTUnwrap(JSONSerialization.jsonObject(with: corps) as? [String: Any])
        let tâches = try XCTUnwrap(réponse["tasks"] as? [[String: Any]])
        return tâches.filter { $0["status"] as? String != "uploading" }.count
    }

    func testRenoncerÀLaConnexion() throws {
        try lancer()
        let connecter = bouton("Se connecter", "")
        attendre(connecter)
        cliquer(connecter)
        let renoncer = bouton("Annuler", "")
        attendre(renoncer)
        // The system's question may have the front: the keyboard reaches the app.
        app.activate()
        cliquer(renoncer)
        attendre(connecter)
        // The system's question goes with it, even when it was still to come.
        sleep(8)
        let système = XCUIApplication(bundleIdentifier: "com.apple.UserNotificationCenter")
        XCTAssertFalse(système.windows.buttons.firstMatch.exists, "la question du système est restée")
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

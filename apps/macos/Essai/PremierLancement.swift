// SPDX-License-Identifier: AGPL-3.0-only
// The app as anyone meets it: first launch, signing in, one audio followed
// to its note, the settings, and out again. It talks to a Scribe server that
// runs on the same machine (crates/bridge/examples/banc.rs); `essai.sh`
// starts it, then checks that the note is there.

import XCTest

final class PremierLancement: Essai {
    func testFrançaisClair() throws { try parcours(parNavigateur: true) }
    func testFrançaisSombre() throws { try parcours(sombre: true) }
    func testAnglaisClair() throws { try parcours(anglais: true) }
    func testAnglaisSombre() throws { try parcours(anglais: true, sombre: true) }

    private func parcours(anglais: Bool = false, sombre: Bool = false, parNavigateur: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)

        // First launch: what it is for, and one thing to do.
        let connecter = bouton("Se connecter", "Sign In")
        attendre(connecter)
        capture("1-premier-lancement")

        // A wrong key is said, and does not open the app.
        let clé = try ouvrirUnAutreServeur()
        capture("1a-un-autre-serveur", clé, seul: app.sheets.firstMatch)
        écrire(clé, "mauvaise")
        app.typeKey(.return, modifierFlags: [])
        attendre(texte(mot("n'est pas reconnue", "is not recognized")))
        capture("2-connexion-refusee")

        if parNavigateur {
            cliquer(bouton("Annuler", "Cancel"))
            attendre(connecter)
            cliquer(connecter)
            let renoncer = bouton("Annuler", "Cancel")
            attendre(renoncer)
            capture("2a-connexion-en-cours")
            try autoriserDansSafari()
        } else {
            écrire(clé, try variable("SCRIBE_KEY"))
            app.typeKey(.return, modifierFlags: [])
        }
        // The main screen takes its place at once, without a restart.
        let choisir = bouton("Choisir un fichier…", "Choose File…")
        if parNavigateur, !choisir.waitForExistence(timeout: 30) {
            garderÉcran("retour-du-navigateur", XCUIApplication(bundleIdentifier: "com.apple.Safari"))
        }
        attendre(choisir)
        capture("4-ecran-principal")

        // The audio leaves on its own, and is followed to its note.
        cliquer(choisir)
        désigner(try variable("SCRIBE_AUDIO"))
        attendre(texte(mot("Envoi en cours", "Sending")))
        capture("5-envoi-en-cours")
        attendre(texte(mot("Transcription en cours", "Transcribing")), 60)
        capture("6-transcription-en-cours")
        attendre(app.windows.buttons["ouvrir-la-note"].firstMatch, 60)
        XCTAssertTrue(texte("reunion.wav").exists)
        capture("7-note-prete")

        // The settings show the same three places, then what the server says.
        réglages("Stockage", "Storage")
        let ailleurs = bouton("Choisir un dossier…", "Choose Folder…")
        attendre(ailleurs)
        XCTAssertTrue(texte(mot("Utilisé", "In Use")).exists)
        capture("8-reglages-stockage", ailleurs)
        réglages("Serveur", "Server")
        let quitter = bouton("Se déconnecter…", "Sign Out…")
        attendre(quitter)
        attendre(texte(try variable("SCRIBE_LOGIN")))
        XCTAssertTrue(app.windows.buttons[mot("Ouvrir Scribe dans le navigateur", "Open Scribe in Browser")].exists)
        capture("8a-reglages-serveur", quitter)

        // The next launch opens on the main screen, with its list.
        app.terminate()
        app.launch()
        attendre(texte("reunion.wav"))

        // Out: the first screen comes back.
        réglages("Serveur", "Server")
        attendre(quitter)
        cliquer(quitter)
        let confirmer = bouton("Se déconnecter", "Sign Out")
        attendre(confirmer)
        capture("9-se-deconnecter", confirmer, seul: app.sheets.firstMatch)
        cliquer(confirmer)
        attendre(connecter)
    }

    /// The server's own page, in the window the system opens for it.
    private func autoriserDansSafari() throws {
        // The system asks first, in its own process and its own language.
        let système = XCUIApplication(bundleIdentifier: "com.apple.UserNotificationCenter")
        let accepter = système.buttons.matching(NSPredicate(format: "title IN %@ OR label IN %@", ["Continuer", "Continue"], ["Continuer", "Continue"])).firstMatch
        if !accepter.waitForExistence(timeout: 30) {
            garderÉcran("systeme-demande", système)
            XCTFail("le système n'a pas demandé l'accord")
        }
        accepter.click()

        let safari = XCUIApplication(bundleIdentifier: "com.apple.Safari")
        let page = safari.webViews.firstMatch
        let motDePasse = page.secureTextFields.firstMatch
        if !motDePasse.waitForExistence(timeout: 60) {
            garderÉcran("safari-connexion", safari)
            XCTFail("la page de connexion ne s'est pas ouverte")
        }
        // The field is known before the page is drawn.
        sleep(2)
        let connexion = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        connexion.name = "2b-navigateur"
        connexion.lifetime = .keepAlways
        add(connexion)
        let compte = page.textFields.firstMatch
        compte.click()
        compte.typeText(try variable("SCRIBE_LOGIN"))
        motDePasse.click()
        motDePasse.typeText(try variable("SCRIBE_PASSWORD"))
        motDePasse.typeKey(.return, modifierFlags: [])
        // Safari may offer to keep the password.
        let refuser = safari.windows.buttons.matching(NSPredicate(format: "title IN %@", ["Not Now", "Never for This Website", "Plus tard"])).firstMatch
        if refuser.waitForExistence(timeout: 5) { refuser.click() }
        let autoriser = page.buttons.matching(NSPredicate(format: "label IN %@ OR title IN %@", ["Autoriser", "Allow"], ["Autoriser", "Allow"])).firstMatch
        if !autoriser.waitForExistence(timeout: 30) {
            garderÉcran("safari-autorisation", safari)
            XCTFail("la page d'autorisation ne s'est pas ouverte")
        }
        garderÉcran("safari-autorisation-ouverte", safari)
        autoriser.click()
    }

    private func garderÉcran(_ nom: String, _ programme: XCUIApplication) {
        let image = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        image.name = nom
        image.lifetime = .keepAlways
        add(image)
        let arbre = XCTAttachment(string: programme.debugDescription)
        arbre.name = nom + "-arbre"
        arbre.lifetime = .keepAlways
        add(arbre)
    }
}

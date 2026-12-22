// SPDX-License-Identifier: AGPL-3.0-only
// The app as anyone meets it: first launch, settings, one audio deposited.
// It talks to a Scribe server that runs on the same machine
// (crates/bridge/examples/banc.rs); `essai.sh` starts it, then checks that
// the note is there.

import XCTest

final class PremierLancement: XCTestCase {
    func testUnAudioPartDèsLePremierLancement() throws {
        continueAfterFailure = false
        let monde = ProcessInfo.processInfo.environment
        let base = try XCTUnwrap(monde["SCRIBE_BASE"])
        let clé = try XCTUnwrap(monde["SCRIBE_KEY"])
        let audio = try XCTUnwrap(monde["SCRIBE_AUDIO"])

        let app = XCUIApplication()
        app.launch()

        // First launch: nothing is set, so nothing can be finished yet.
        let réglé = app.buttons["C'est réglé"]
        XCTAssertTrue(réglé.waitForExistence(timeout: 20))
        XCTAssertFalse(réglé.isEnabled)
        capture(app, "1-premier-lancement")

        // A wrong key is said, and still does not open the app.
        écrire(app.textFields.firstMatch, base)
        écrire(app.secureTextFields.firstMatch, "mauvaise")
        app.buttons["Connexion"].click()
        XCTAssertTrue(texte(app, "refusée").waitForExistence(timeout: 20))
        XCTAssertFalse(réglé.isEnabled)

        écrire(app.secureTextFields.firstMatch, clé)
        app.buttons["Connexion"].click()
        XCTAssertTrue(texte(app, "Connecté").waitForExistence(timeout: 20))
        capture(app, "2-connecte")

        // The main screen takes its place at once, without a restart.
        réglé.click()
        let déposer = app.buttons["Déposer un fichier audio…"]
        XCTAssertTrue(déposer.waitForExistence(timeout: 10))
        capture(app, "3-ecran-principal")

        // The deposit leaves on its own.
        déposer.click()
        XCTAssertTrue(app.dialogs.firstMatch.waitForExistence(timeout: 10))
        app.typeKey("g", modifierFlags: [.command, .shift])
        sleep(2)
        app.typeText(audio)
        sleep(1)
        app.typeKey(.return, modifierFlags: [])
        sleep(2)
        app.typeKey(.return, modifierFlags: [])
        XCTAssertTrue(texte(app, "Tout est parti").waitForExistence(timeout: 30))
        XCTAssertTrue(texte(app, "1 envoyé").exists)
        capture(app, "4-audio-parti")

        // The settings stay within reach afterwards.
        app.typeKey(",", modifierFlags: .command)
        XCTAssertTrue(app.buttons["Connexion"].waitForExistence(timeout: 10))
        // The system's own words follow the app's language.
        XCTAssertTrue(app.windows.matching(NSPredicate(format: "title CONTAINS %@", "Réglages")).firstMatch.exists)
        capture(app, "5-reglages")

        // The next launch opens on the main screen.
        app.terminate()
        app.launch()
        XCTAssertTrue(déposer.waitForExistence(timeout: 20))
    }

    private func écrire(_ champ: XCUIElement, _ valeur: String) {
        champ.click()
        champ.typeKey("a", modifierFlags: .command)
        champ.typeText(valeur)
    }

    private func texte(_ app: XCUIApplication, _ morceau: String) -> XCUIElement {
        app.staticTexts.matching(
            NSPredicate(format: "value CONTAINS %@ OR label CONTAINS %@", morceau, morceau)
        ).firstMatch
    }

    private func capture(_ app: XCUIApplication, _ nom: String) {
        let image = XCTAttachment(screenshot: app.windows.firstMatch.screenshot())
        image.name = nom
        image.lifetime = .keepAlways
        add(image)
    }
}

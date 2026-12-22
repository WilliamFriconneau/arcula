// SPDX-License-Identifier: AGPL-3.0-only
// The app without a server: a folder is chosen, an audio becomes a note in
// it, and the note is still listed at the next launch. `essai.sh` then checks
// the files themselves.

import XCTest

final class SansServeur: XCTestCase {
    func testUnAudioDevientUneNoteDuDossier() throws {
        continueAfterFailure = false
        let monde = ProcessInfo.processInfo.environment
        let dossier = try XCTUnwrap(monde["SCRIBE_FOLDER"])
        let audio = try XCTUnwrap(monde["SCRIBE_AUDIO"])

        let app = XCUIApplication()
        app.launch()

        // The settings: on their own at first launch, by their window after.
        let réglé = app.buttons["C'est réglé"]
        let premier = réglé.waitForExistence(timeout: 5)
        if !premier { app.typeKey(",", modifierFlags: .command) }
        let mode = app.windows.popUpButtons.firstMatch
        XCTAssertTrue(mode.waitForExistence(timeout: 10))
        mode.click()
        app.menuItems["Dossier Markdown"].click()
        let choisir = app.buttons["Choisir…"]
        XCTAssertTrue(choisir.waitForExistence(timeout: 10))
        choisir.click()
        désigner(app, dossier)
        XCTAssertTrue(texte(app, "Mes notes").waitForExistence(timeout: 10))
        capture(app, "6-reglages-dossier")
        if premier { réglé.click() } else { app.typeKey("w", modifierFlags: .command) }

        // An empty folder says what to do.
        let déposer = app.buttons["Déposer un fichier audio…"].firstMatch
        XCTAssertTrue(déposer.waitForExistence(timeout: 10))
        capture(app, "7-dossier-vide")
        déposer.click()
        désigner(app, audio)
        XCTAssertTrue(texte(app, "reunion").waitForExistence(timeout: 20))
        capture(app, "8-note-du-dossier")

        // Nothing was remembered but the folder: the list comes back from it.
        app.terminate()
        app.launch()
        XCTAssertTrue(texte(app, "reunion").waitForExistence(timeout: 20))
    }

    /// The system's own panel, by the keyboard: go to a path, then accept.
    private func désigner(_ app: XCUIApplication, _ chemin: String) {
        XCTAssertTrue(app.dialogs.firstMatch.waitForExistence(timeout: 10))
        app.typeKey("g", modifierFlags: [.command, .shift])
        sleep(2)
        app.typeText(chemin)
        sleep(1)
        app.typeKey(.return, modifierFlags: [])
        sleep(2)
        app.typeKey(.return, modifierFlags: [])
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

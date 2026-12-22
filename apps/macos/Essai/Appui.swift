// SPDX-License-Identifier: AGPL-3.0-only
// What the trials share: the app in a language and an appearance, the words
// on its buttons, the system's panels, and the screens to keep.

import XCTest

@MainActor
class Essai: XCTestCase {
    private(set) var app: XCUIApplication!
    private var anglais = false
    private var suffixe = ""

    override func setUp() async throws {
        continueAfterFailure = false
    }

    func variable(_ nom: String) throws -> String {
        try XCTUnwrap(ProcessInfo.processInfo.environment[nom])
    }

    func lancer(anglais: Bool = false, sombre: Bool = false) throws {
        self.anglais = anglais
        suffixe = (anglais ? "en" : "fr") + (sombre ? "-sombre" : "-clair")
        app = XCUIApplication()
        app.launchArguments = [
            "-AppleLanguages", anglais ? "(en)" : "(fr)",
            "-AppleLocale", anglais ? "en_US" : "fr_FR",
            "-apparence", sombre ? "sombre" : "clair",
            "-serveur-par-defaut", try variable("SCRIBE_BASE"),
        ]
        // The next launches of the same trial keep what this one leaves.
        let habituels = app.launchArguments
        app.launchArguments.append("-comme-neuve")
        app.launch()
        app.launchArguments = habituels
    }

    /// Signs in with the key, up to the main screen.
    func entrerAvecLaClé() throws {
        let autre = lien("Autre serveur ou clé…", "Another Server or Key…")
        attendre(autre)
        autre.click()
        let clé = app.secureTextFields.firstMatch
        attendre(clé)
        écrire(clé, try variable("SCRIBE_KEY"))
        app.typeKey(.return, modifierFlags: [])
        let continuer = bouton("Continuer", "Continue")
        attendre(continuer)
        continuer.click()
        attendre(bouton("Choisir un fichier…", "Choose File…"))
    }

    /// The app again, with something added for this launch only.
    func relancer(_ arguments: [String] = [], montrer fichiers: String? = nil) {
        app.terminate()
        let habituels = app.launchArguments
        app.launchArguments += arguments
        app.launchEnvironment["SCRIBE_FICHIERS_MONTRES"] = fichiers
        app.launch()
        app.launchArguments = habituels
        app.launchEnvironment["SCRIBE_FICHIERS_MONTRES"] = nil
    }

    func mot(_ français: String, _ anglaisMot: String) -> String {
        anglais ? anglaisMot : français
    }

    /// In a window or its sheets: the Touch Bar repeats some buttons, and those
    /// cannot be clicked.
    func bouton(_ français: String, _ anglaisMot: String) -> XCUIElement {
        app.windows.buttons[mot(français, anglaisMot)].firstMatch
    }

    /// A button drawn as a link is a link for the system.
    func lien(_ français: String, _ anglaisMot: String) -> XCUIElement {
        app.links[mot(français, anglaisMot)].firstMatch
    }

    func attendre(_ élément: XCUIElement, _ secondes: TimeInterval = 20, _ ligne: UInt = #line) {
        if !élément.waitForExistence(timeout: secondes) {
            capture("echec")
            XCTFail("absent : \(élément)", line: ligne)
        }
    }

    func texte(_ morceau: String) -> XCUIElement {
        app.staticTexts.matching(
            NSPredicate(format: "value CONTAINS %@ OR label CONTAINS %@", morceau, morceau)
        ).firstMatch
    }

    func écrire(_ champ: XCUIElement, _ valeur: String) {
        champ.click()
        champ.typeKey("a", modifierFlags: .command)
        champ.typeText(valeur)
    }

    /// The system's own panel, by the keyboard: go to a path, then accept.
    func désigner(_ chemin: String) {
        attendre(app.dialogs.firstMatch, 10)
        app.typeKey("g", modifierFlags: [.command, .shift])
        sleep(2)
        app.typeText(chemin)
        sleep(1)
        app.typeKey(.return, modifierFlags: [])
        sleep(2)
        app.typeKey(.return, modifierFlags: [])
    }

    /// The window that shows `élément`, or the front one; `seul` for a sheet
    /// larger than its window.
    func capture(_ nom: String, _ élément: XCUIElement? = nil, seul: XCUIElement? = nil) {
        var fenêtre = app.windows.firstMatch
        if let élément {
            for candidate in app.windows.allElementsBoundByIndex
            where candidate.frame.contains(CGPoint(x: élément.frame.midX, y: élément.frame.midY)) {
                fenêtre = candidate
                break
            }
        }
        if let seul, seul.exists { fenêtre = seul }
        // A window that just came has not finished to appear.
        usleep(600_000)
        let image = XCTAttachment(screenshot: fenêtre.exists ? fenêtre.screenshot() : XCUIScreen.main.screenshot())
        image.name = "\(suffixe)-\(nom)"
        image.lifetime = .keepAlways
        add(image)
    }
}

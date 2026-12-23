// SPDX-License-Identifier: AGPL-3.0-only
// The meetings, without a microphone nor a call: a written source plays both,
// and the trial says which app holds the microphone. What it cannot show is
// the real microphone, the real sound of a call, and the system's questions.

import XCTest

final class Enregistrements: Essai {
    private static let zoom = "us.zoom.xos"

    private func enregistrer() -> XCUIElement { bouton("Enregistrer une réunion", "Record Meeting") }
    private func arrêter() -> XCUIElement { bouton("Arrêter l’enregistrement", "Stop Recording") }

    /// The page of the meetings, kept from one launch to the next.
    private func réunions() {
        cliquer(app.windows.outlines.staticTexts[mot("Réunions", "Meetings")].firstMatch)
    }

    func testRéunionFrançaisClair() throws { try réunion() }
    func testRéunionAnglaisSombre() throws { try réunion(anglais: true, sombre: true) }

    /// By hand from the window, then with a call; to a server.
    private func réunion(anglais: Bool = false, sombre: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)
        try entrerAvecLaClé()
        réunions()
        factice()
        relancer()
        attendre(enregistrer())
        capture("m1-pret")
        cliquer(enregistrer())
        attendre(arrêter())
        sleep(4)
        XCTAssertEqual(app.windows.buttons.matching(NSPredicate(format: "label == %@", mot("Arrêter l’enregistrement", "Stop Recording"))).count, 1)
        capture("m2-en-cours")
        cliquer(arrêter())
        attendre(texte(mot("Réunion du", "Meeting,")))
        capture("m3-prise")
        attendre(app.windows.buttons["ouvrir-la-note"].firstMatch, 90)
        capture("m4-note-prete")

        // A call starts: offered, never recorded by itself.
        tient(Self.zoom)
        attendre(texte(mot("Appel Zoom en cours", "Zoom call in progress")))
        XCTAssertFalse(arrêter().exists)
        capture("m5-appel-propose")
        cliquer(bouton("Enregistrer", "Record"))
        attendre(texte(mot("Réunion Zoom", "Zoom meeting")))
        sleep(3)
        capture("m6-appel-enregistre")
        // The call ends, and the recording with it.
        tient(nil)
        attendre(texte(mot("Réunion Zoom du", "Zoom meeting,")), 40)
        XCTAssertFalse(arrêter().exists)

        // All that is chosen about meetings sits on their page.
        attendre(app.windows.staticTexts[mot("Apps surveillées", "Watched apps")].firstMatch)
        capture("m7-page-reunions")
    }

    func testDepuisLaBarreDesMenus() throws {
        try lancer()
        try entrerAvecLaClé()
        réunions()
        factice()
        relancer()
        attendre(enregistrer())
        // Its window closed, the app stays: the icon records and stops.
        app.typeKey("w", modifierFlags: .command)
        let icône = app.statusItems.firstMatch
        attendre(icône)
        XCTAssertFalse(app.wait(for: .notRunning, timeout: 3))
        icône.click()
        let commencer = icône.menuItems["Enregistrer une réunion"]
        attendre(commencer)
        captureÉcran("m8-barre-des-menus")
        commencer.click()
        sleep(4)
        icône.click()
        let finir = icône.menuItems["Arrêter l’enregistrement"]
        attendre(finir)
        captureÉcran("m9-barre-en-cours")
        finir.click()
        icône.click()
        icône.menuItems["Ouvrir Loculus Scribe"].click()
        attendre(texte("Réunion du"))
    }

    func testEnregistrerToutSeulPuisIgnorer() throws {
        try lancer()
        try entrerAvecLaClé()
        réunions()
        factice()
        // Only once the person asked for it.
        relancer(["-enregistrer-tout-seul", "YES"])
        attendre(enregistrer())
        tient(Self.zoom)
        attendre(texte("Réunion Zoom"))
        attendre(arrêter())
        // Stopped by hand while the call goes on: not taken again.
        cliquer(arrêter())
        attendre(enregistrer())
        sleep(6)
        XCTAssertFalse(arrêter().exists)

        tient(nil)
        relancer()
        attendre(enregistrer())
        tient(Self.zoom)
        let ignorer = bouton("Ignorer", "")
        cliquer(ignorer)
        sleep(5)
        XCTAssertFalse(ignorer.exists)
        XCTAssertFalse(arrêter().exists)
        tient(nil)
    }

    func testAnnulerNeGardeRienFrançaisClair() throws { try annuler() }
    func testAnnulerNeGardeRienFrançaisSombre() throws { try annuler(sombre: true) }
    func testAnnulerNeGardeRienAnglaisClair() throws { try annuler(anglais: true) }
    func testAnnulerNeGardeRienAnglaisSombre() throws { try annuler(anglais: true, sombre: true) }

    /// A call recorded by itself is called off: no file, no note.
    private func annuler(anglais: Bool = false, sombre: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)
        try entrerAvecLaClé()
        réunions()
        factice()
        relancer(["-enregistrer-tout-seul", "YES"])
        let aucune = app.windows.staticTexts[mot("Aucune réunion enregistrée.", "No recorded meeting yet.")].firstMatch
        attendre(aucune)
        tient(Self.zoom)
        let annuler = bouton("Annuler l’enregistrement", "Cancel Recording")
        attendre(annuler)
        sleep(3)
        capture("m18-enregistre-seul")
        cliquer(annuler)
        attendre(enregistrer())
        attendreQue("aucun dossier d’enregistrement ne reste") { prises().isEmpty }
        // The call goes on: not taken again, and nothing came of it.
        sleep(6)
        XCTAssertFalse(arrêter().exists)
        XCTAssertTrue(aucune.exists)
        capture("m19-annule")
        tient(nil)
    }

    /// The Mac stopped in the middle: the next launch makes the note.
    func testUneRéunionCoupéeRevient() throws {
        try lancer()
        try entrerAvecLaClé()
        réunions()
        relancer(["-reunion-coupee", "YES"])
        attendre(texte("Réunion du"))
        capture("m10-reunion-reprise")
        attendre(app.windows.buttons["ouvrir-la-note"].firstMatch, 90)
    }

    /// The app is killed while it records, and nothing is planted.
    func testLAppTuéePendantLaRéunion() throws {
        try lancer()
        try entrerAvecLaClé()
        réunions()
        factice()
        // Not a quit: the app has no moment to put anything away.
        relancer(["-tuee-en-reunion", "YES"])
        cliquer(enregistrer())
        attendre(arrêter())
        XCTAssertTrue(app.wait(for: .notRunning, timeout: 30))
        app.launch()
        attendre(texte("Réunion du"))
        attendre(app.windows.buttons["ouvrir-la-note"].firstMatch, 90)
    }

    /// The folders of the meetings not yet handed over.
    private func prises() -> [URL] {
        let chez = String(cString: getpwuid(getuid()).pointee.pw_dir)
        let ici = URL(fileURLWithPath: chez).appendingPathComponent("Library/Application Support/Loculus Scribe/enregistrements")
        let tout = (try? FileManager.default.contentsOfDirectory(at: ici, includingPropertiesForKeys: nil)) ?? []
        return tout.filter { !$0.lastPathComponent.hasPrefix(".") }
    }

    private func attendreQue(_ quoi: String, _ condition: () -> Bool, _ ligne: UInt = #line) {
        let limite = Date().addingTimeInterval(90)
        while !condition(), Date() < limite { usleep(500_000) }
        XCTAssertTrue(condition(), quoi, line: ligne)
    }

    /// A leftover is made into a note while another meeting is recorded: the
    /// one being recorded stays, and nothing is left once both are handed over.
    func testLEnregistrementEnCoursResteEtRienNeSAccumule() throws {
        try lancer()
        try entrerAvecLaClé()
        réunions()
        factice()
        relancer(["-reunion-coupee", "YES"])
        cliquer(enregistrer())
        attendre(arrêter())
        attendreQue("le reste d’un plantage est rangé pendant l’enregistrement") {
            !prises().contains { $0.lastPathComponent.hasSuffix("-0000abcd") }
        }
        XCTAssertEqual(prises().count, 1, "le dossier de la réunion en cours")
        let dossier = try XCTUnwrap(prises().first)
        XCTAssertTrue(FileManager.default.fileExists(atPath: dossier.appendingPathComponent("moi-0.caf").path))
        sleep(3)
        cliquer(arrêter())
        attendreQue("aucun dossier d’enregistrement ne reste") { prises().isEmpty }
    }

    func testLeMicroRefuséSeDitFrançais() throws { try refusé() }
    func testLeMicroRefuséSeDitAnglais() throws { try refusé(anglais: true, sombre: true) }

    private func refusé(anglais: Bool = false, sombre: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)
        try entrerAvecLaClé()
        réunions()
        factice("refus")
        relancer()
        cliquer(enregistrer())
        attendre(texte(mot("Le micro est refusé", "Microphone Access Denied")), 10)
        capture("m11-micro-refuse")
        XCTAssertFalse(arrêter().exists)
    }

    /// macOS gives silence when the sound of the Mac was refused: said during
    /// the call, with the way to allow it, and the microphone goes on.
    func testLeSonDuMacRefuséSeDitFrançais() throws { try sonRefusé() }
    func testLeSonDuMacRefuséSeDitAnglais() throws { try sonRefusé(anglais: true, sombre: true) }

    private func sonRefusé(anglais: Bool = false, sombre: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)
        try entrerAvecLaClé()
        réunions()
        factice("son-refuse")
        relancer()
        attendre(enregistrer())
        tient(Self.zoom)
        cliquer(bouton("Enregistrer", "Record"))
        attendre(texte(mot("Aucun son de l’appel", "No sound from the call")), 50)
        XCTAssertTrue(arrêter().exists)
        capture("m15-son-du-mac-refuse")
        cliquer(arrêter())
        attendre(texte(mot("Réunion Zoom du", "Zoom meeting,")))
        tient(nil)
    }

    /// Too little room to start, then none left on the way: what was said
    /// before still becomes a note.
    func testLeDisquePleinSeDitFrançais() throws { try disquePlein() }
    func testLeDisquePleinSeDitAnglais() throws { try disquePlein(anglais: true, sombre: true) }

    private func disquePlein(anglais: Bool = false, sombre: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)
        try entrerAvecLaClé()
        réunions()
        factice("disque-plein")
        relancer()
        cliquer(enregistrer())
        attendre(texte(mot("moins de 3 Go", "Less than 3 GB")))
        capture("m16-disque-trop-plein")
        XCTAssertFalse(arrêter().exists)

        factice("disque-se-remplit")
        relancer()
        cliquer(enregistrer())
        attendre(texte(mot("Le disque de ce Mac est plein", "disk is full")), 30)
        capture("m17-disque-plein-en-cours")
        cliquer(bouton("OK", "OK"))
        XCTAssertFalse(arrêter().exists)
        attendre(texte(mot("Réunion du", "Meeting,")))
        attendre(app.windows.buttons["ouvrir-la-note"].firstMatch, 90)
    }

    /// Without a server: the words are written on this Mac. `essai.sh` then
    /// checks them in the note, and that the audio is gone.
    func testSurCeMacFrançaisClair() throws { try surCeMac() }
    func testSurCeMacAnglaisSombre() throws { try surCeMac(anglais: true, sombre: true) }

    private func surCeMac(anglais: Bool = false, sombre: Bool = false) throws {
        try lancer(anglais: anglais, sombre: sombre)
        let dossier = bouton("Choisir un dossier…", "Choose Folder…")
        cliquer(dossier)
        désigner(try variable("SCRIBE_FOLDER_REUNIONS"))
        attendre(bouton("Choisir un fichier…", "Choose File…"))
        réunions()

        // No model yet: the meeting is kept, and what is missing is said.
        factice(voix: try variable("SCRIBE_VOICE"))
        relancer()
        cliquer(enregistrer())
        attendre(arrêter())
        sleep(12)
        cliquer(arrêter())
        attendre(texte(mot("En attente de transcription", "Waiting for transcription")))
        capture("m12-sans-modele")
        réglages("Stockage", "Storage")
        let page = app.windows.staticTexts[mot("Transcription sur ce Mac", "Transcription on this Mac")].firstMatch
        attendre(page)
        capture("m13-reglages-sur-ce-mac", page)

        factice(voix: try variable("SCRIBE_VOICE"), modèle: try variable("SCRIBE_MODEL"))
        relancer()
        attendre(texte(mot("Réunion du", "Meeting,")))
        let attente = texte(mot("En attente de transcription", "Waiting for transcription"))
        let limite = Date().addingTimeInterval(120)
        while attente.exists || texte(mot("Transcription :", "Transcribing:")).exists, Date() < limite { sleep(1) }
        XCTAssertFalse(attente.exists, "la note attend toujours son texte")
        XCTAssertFalse(texte(mot("Transcription impossible", "Transcription failed")).exists)
        capture("m14-texte-ecrit")
    }
}

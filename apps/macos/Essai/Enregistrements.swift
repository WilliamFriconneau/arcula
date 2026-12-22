// SPDX-License-Identifier: AGPL-3.0-only
// The microphone's own trial, without a microphone: a written source plays
// the recorder, a planted file plays the crash. What a brutal stop left must
// come back at the launch, a recording must become a note, and a refused
// microphone must say so with the way to change the answer.

import XCTest

final class Enregistrements: Essai {
    /// The app again, this launch only with a source in place of the
    /// microphone: `1` writes sound as the recorder does, `refus` answers as
    /// a microphone the person said no to.
    private func avecLaSource(_ mode: String) {
        app.launchEnvironment["SCRIBE_FAKE_MIC"] = mode
        app.terminate()
        app.launch()
    }

    /// The CAF a killed recorder leaves: its data chunk still says its size
    /// is unknown, and the samples just stop.
    private func cafCoupe() -> Data {
        var caf = Data("caff".utf8)
        caf.append(contentsOf: [0x00, 0x01, 0x00, 0x00]) // version 1, flags 0
        caf.append(Data("desc".utf8))
        var trenteEtDeux: Int64 = 32
        withUnsafeBytes(of: trenteEtDeux.bigEndian) { caf.append(contentsOf: $0) }
        var débit: Double = 16_000
        withUnsafeBytes(of: débit.bigEndian) { caf.append(contentsOf: $0) }
        caf.append(Data("lpcm".utf8))
        for champ: UInt32 in [0, 2, 1, 1, 16] {
            withUnsafeBytes(of: champ.bigEndian) { caf.append(contentsOf: $0) }
        }
        caf.append(Data("data".utf8))
        var inconnue: Int64 = -1
        withUnsafeBytes(of: inconnue.bigEndian) { caf.append(contentsOf: $0) }
        caf.append(Data(repeating: 0x11, count: 24_000)) // three quarters of a second
        return caf
    }

    func testCeQuUnArretBrutalAEcritRevient() throws {
        // The machine died mid-recording: the file is still in the app's
        // recordings folder, whole header, unknown length.
        let dossier = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Loculus Scribe", isDirectory: true)
            .appendingPathComponent("enregistrements", isDirectory: true)
        try FileManager.default.createDirectory(at: dossier, withIntermediateDirectories: true)
        try cafCoupe().write(to: dossier.appendingPathComponent("enregistrement-brutal.caf"))

        try lancer()
        entrerAvecLaClé()
        // Taken at the launch, under the same send as a chosen file.
        attendre(texte("enregistrement-brutal"))
        capture("m1-reliquat-repris")
        // Then it becomes a note, like anything the server takes.
        attendre(texte(mot("Note prête", "Note ready")), 120)
        capture("m2-note-du-reliquat")
    }

    func testUnEnregistrementDevientUneNote() throws {
        try lancer()
        entrerAvecLaClé()
        avecLaSource("1")
        attendre(bouton("Enregistrer", "Record"))
        let enregistrer = bouton("Enregistrer", "Record")
        attendre(enregistrer)
        capture("m3-repos")
        enregistrer.click()
        let arrêter = bouton("Arrêter", "Stop")
        attendre(arrêter)
        capture("m4-en-cours")
        sleep(3)
        arrêter.click()
        // The line says the readable title, not the file's name.
        attendre(texte("Enregistrement du"))
        capture("m5-prise")
        attendre(texte(mot("Note prête", "Note ready")), 120)
        capture("m6-note-prete")
    }

    func testUnMicroRefuseSeDit() throws {
        try lancer()
        entrerAvecLaClé()
        // This launch only: the source answers as a microphone the person
        // said no to.
        avecLaSource("refus")
        attendre(bouton("Enregistrer", "Record"))
        let enregistrer = bouton("Enregistrer", "Record")
        attendre(enregistrer)
        enregistrer.click()
        // The refusal is said, with the way to change the answer.
        attendre(app.alerts.firstMatch, 10)
        capture("m7-refuse")
    }

    func testEnModeDossierAussi() throws {
        try lancer()
        avecLaSource("1")
        let dossier = lien("Utiliser un dossier sur ce Mac…", "")
        attendre(dossier)
        dossier.click()
        désigner(try variable("SCRIBE_FOLDER"))
        let enregistrer = bouton("Enregistrer", "Record")
        attendre(enregistrer)
        enregistrer.click()
        let arrêter = bouton("Arrêter", "Stop")
        attendre(arrêter)
        capture("m8-dossier-en-cours")
        sleep(3)
        arrêter.click()
        attendre(texte("Enregistrement du"))
        capture("m9-dossier-note")
    }
}

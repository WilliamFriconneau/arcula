// SPDX-License-Identifier: AGPL-3.0-only
// The action for Shortcuts, called inside the app: to a folder, to a server,
// and each time it has to stop. It uses the settings and the Keychain of the
// machine it runs on: for a CI machine or a VM, by `essai.sh`.

import AppIntents
import UniformTypeIdentifiers
import XCTest
@testable import Loculus_Scribe

@MainActor
final class DeposerAudioTests: XCTestCase {
    private var ici: URL!

    override func setUp() async throws {
        ici = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: ici, withIntermediateDirectories: true)
        toutOublier()
    }

    override func tearDown() async throws {
        toutOublier()
        try? FileManager.default.removeItem(at: ici)
    }

    func testAvantLePremierLancementRienNEstGardé() async throws {
        await refuse(IntentFile(fileURL: try audio()))
        XCTAssertTrue(Vie.envoi.fichiers.isEmpty)
    }

    func testUnFichierQuiNEstPasUnAudioEstRefusé() async throws {
        Réglages.utiliserDossier(ici.path)
        let texte = ici.appendingPathComponent("liste.txt")
        try Data("rien".utf8).write(to: texte)
        await refuse(IntentFile(fileURL: texte))
        XCTAssertEqual(try contenu(), ["liste.txt"])
    }

    func testUnAudioDevientUneNoteDuDossier() async throws {
        Réglages.utiliserDossier(ici.path)
        try await déposer(IntentFile(fileURL: try audio()))
        let note = try XCTUnwrap(contenu().first { $0.hasSuffix("reunion.md") })
        let copie = ici.appendingPathComponent(note.replacingOccurrences(of: ".md", with: ".wav"))
        XCTAssertEqual(try Data(contentsOf: copie), try Data(contentsOf: audio()))
    }

    func testUnDossierAbsentArrêteLeRaccourci() async throws {
        Réglages.utiliserDossier(ici.appendingPathComponent("absent").path)
        await refuse(IntentFile(fileURL: try audio()))
    }

    /// Shortcuts may give the content alone, with a name.
    func testUnAudioSansFichierArriveSurLeServeur() async throws {
        let panne = await Vie.session.parClé(try variable("SCRIBE_BASE"), try variable("SCRIBE_KEY"))
        XCTAssertNil(panne)
        Réglages.utiliserServeur()
        let son = IntentFile(data: try Data(contentsOf: audio()), filename: "idee.wav", type: .wav)
        try await déposer(son)

        let limite = Date().addingTimeInterval(60)
        while Vie.envoi.fichiers.first?.state != .ready, Date() < limite {
            try await Task.sleep(for: .milliseconds(500))
        }
        XCTAssertEqual(Vie.envoi.fichiers.map(\.source_name), ["idee.wav"])
        XCTAssertNotNil(Vie.envoi.fichiers.first?.note)
    }

    /// Kept, but it cannot leave: the shortcut says so, the audio stays.
    func testSansConnexionLAudioResteEtLeRaccourciSArrête() async throws {
        Réglages.utiliserServeur()
        await refuse(IntentFile(fileURL: try audio()))
        XCTAssertEqual(Vie.envoi.fichiers.map(\.source_name), ["reunion.wav"])
    }

    private func déposer(_ fichier: IntentFile) async throws {
        let action = DeposerAudio()
        action.fichier = fichier
        _ = try await action.perform()
    }

    private func refuse(_ fichier: IntentFile, _ ligne: UInt = #line) async {
        do {
            try await déposer(fichier)
            XCTFail("aucune erreur", line: ligne)
        } catch let échec as ÉchecRaccourci {
            XCTAssertFalse(échec.texte.isEmpty, line: ligne)
        } catch {
            XCTFail("autre erreur : \(error)", line: ligne)
        }
    }

    private func toutOublier() {
        Vie.session.quitter()
        Vie.envoi.rafraîchir()
        Vie.envoi.fichiers.forEach(Vie.envoi.retirer)
        Réglages.recommencer()
    }

    private func contenu() throws -> [String] {
        try FileManager.default.subpathsOfDirectory(atPath: ici.path)
    }

    private func audio() throws -> URL {
        URL(fileURLWithPath: try variable("SCRIBE_AUDIO"))
    }

    private func variable(_ nom: String) throws -> String {
        try XCTUnwrap(ProcessInfo.processInfo.environment[nom])
    }
}

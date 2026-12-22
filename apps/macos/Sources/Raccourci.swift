// SPDX-License-Identifier: AGPL-3.0-only
// The action for the Shortcuts app: one audio in, a note out, and no window.
// It goes by the same way as a file dropped on the window; what it cannot do
// is thrown, so that a shortcut stops there and says why.

import AppIntents
import UniformTypeIdentifiers

struct DeposerAudio: AppIntent {
    static let title: LocalizedStringResource = "Déposer un audio dans Scribe"
    static let description = IntentDescription("Fait une note d'un fichier audio, sans ouvrir l'app. Le raccourci s'arrête avec la raison si la note ne peut pas être faite.")
    static let openAppWhenRun = false

    @Parameter(title: "Fichier audio")
    var fichier: IntentFile

    static var parameterSummary: some ParameterSummary {
        Summary("Déposer \(\.$fichier) dans Scribe")
    }

    @MainActor
    func perform() async throws -> some IntentResult & ProvidesDialog {
        // Quitting now would stop the shortcut without its answer.
        Veille.raccourcis += 1
        defer { Veille.raccourcis -= 1 }
        let texte = try await déposer()
        return .result(dialog: IntentDialog("\(texte)"))
    }

    @MainActor
    private func déposer() async throws -> String {
        guard UserDefaults.standard.bool(forKey: Réglages.faits) else {
            throw ÉchecRaccourci(texte: String(localized: "Ouvrez d'abord Loculus Scribe pour vous connecter, puis relancez le raccourci."))
        }
        let (url, provisoire) = try surDisque()
        defer { if let provisoire { try? FileManager.default.removeItem(at: provisoire) } }
        let titre = url.deletingPathExtension().lastPathComponent
        guard Audio.est(url) else {
            throw ÉchecRaccourci(texte: String(localized: "« \(url.lastPathComponent) » n'est pas un fichier audio."))
        }
        if Réglages.modeDossier {
            if let raison = await Vie.dossier.déposer(url) { throw ÉchecRaccourci(texte: raison) }
            let nom = FileManager.default.displayName(atPath: Réglages.dossier)
            return String(localized: "« \(titre) » est dans « \(nom) ».")
        }
        return try await Vie.envoi.déposer(url)
    }

    /// Shortcuts gives a file, or only its content: the core reads a file. The
    /// folder made for it goes once the audio is kept.
    private func surDisque() throws -> (URL, URL?) {
        if let url = fichier.fileURL { return (url, nil) }
        let dossier = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        var nom = (fichier.filename as NSString).lastPathComponent
        if (nom as NSString).pathExtension.isEmpty, let suffixe = fichier.type?.preferredFilenameExtension {
            nom += ".\(suffixe)"
        }
        let url = dossier.appendingPathComponent(nom)
        do {
            try FileManager.default.createDirectory(at: dossier, withIntermediateDirectories: true)
            try fichier.data.write(to: url)
        } catch {
            try? FileManager.default.removeItem(at: dossier)
            throw ÉchecRaccourci(texte: String(localized: "« \(nom) » n'a pas pu être lu ou copié. Vérifiez le fichier et la place sur le disque."))
        }
        return (url, dossier)
    }
}

/// What a shortcut shows when it stops.
struct ÉchecRaccourci: Error, CustomLocalizedStringResourceConvertible {
    let texte: String

    var localizedStringResource: LocalizedStringResource { "\(texte)" }
}

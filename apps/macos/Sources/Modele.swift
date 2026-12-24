// SPDX-License-Identifier: AGPL-3.0-only
// The transcription on this Mac, without a server: the speech model, brought
// once when the person says so, then each audio of the folder read in turn.
// What waits is written in the notes themselves: a quit loses nothing.

import SwiftUI
import CryptoKit

@MainActor
final class Modèle: ObservableObject {
    enum État: Equatable { case absent, téléchargement(Double), prêt, raté }

    /// whisper.cpp's large-v3-turbo, quantized. One version, checked whole.
    private nonisolated static let source = URL(string: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q5_0.bin")!
    private nonisolated static let empreinte = "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2"
    nonisolated static let octets: Int64 = 574_041_195

    private nonisolated static var fichier: URL {
        #if DEBUG
        // The trials bring a small one.
        if let choisi = ProcessInfo.processInfo.environment["SCRIBE_FAKE_MODEL"] { return URL(fileURLWithPath: choisi) }
        #endif
        return Endroit.base.appendingPathComponent("modeles", isDirectory: true)
            .appendingPathComponent("ggml-large-v3-turbo-q5_0.bin")
    }

    @Published private(set) var état: État = FileManager.default.fileExists(atPath: Modèle.fichier.path) ? .prêt : .absent
    /// The note being read, and how far.
    @Published private(set) var lue: String?
    @Published private(set) var avancée = 0
    /// Notes whose audio could not be read, until the person tries again.
    @Published private(set) var ratées: Set<String> = []

    private var tâche: URLSessionDownloadTask?
    private var suivi: NSKeyValueObservation?

    var occupé: Bool { lue != nil }

    static var taille: String { octets.formatted(.byteCount(style: .file)) }

    // MARK: The model

    func télécharger() {
        switch état {
        case .prêt, .téléchargement: return
        case .absent, .raté: break
        }
        état = .téléchargement(0)
        let tâche = URLSession.shared.downloadTask(with: Self.source) { [weak self] reçu, réponse, _ in
            // Off the main thread; the file is only here during this call.
            let bon = (réponse as? HTTPURLResponse)?.statusCode == 200 && reçu.map(Self.installer) == true
            Task { @MainActor in self?.arrivé(bon) }
        }
        suivi = tâche.progress.observe(\.fractionCompleted) { [weak self] progrès, _ in
            let part = progrès.fractionCompleted
            Task { @MainActor in
                if case .téléchargement = self?.état { self?.état = .téléchargement(part) }
            }
        }
        self.tâche = tâche
        tâche.resume()
    }

    func annuler() {
        tâche?.cancel()
        arrivé(false)
        état = .absent
    }

    private func arrivé(_ bon: Bool) {
        // Cancelled meanwhile: that answer stands.
        guard case .téléchargement = état else { return }
        suivi = nil
        tâche = nil
        état = bon ? .prêt : .raté
        if bon { lire() }
    }

    private nonisolated static func installer(_ reçu: URL) -> Bool {
        guard let lecture = try? FileHandle(forReadingFrom: reçu) else { return false }
        defer { try? lecture.close() }
        var calcul = SHA256()
        while let morceau = try? lecture.read(upToCount: 1 << 22), !morceau.isEmpty { calcul.update(data: morceau) }
        guard calcul.finalize().map({ String(format: "%02x", $0) }).joined() == empreinte else { return false }
        let place = fichier
        do {
            try FileManager.default.createDirectory(at: place.deletingLastPathComponent(), withIntermediateDirectories: true)
            try? FileManager.default.removeItem(at: place)
            try FileManager.default.moveItem(at: reçu, to: place)
            return true
        } catch {
            return false
        }
    }

    // MARK: The reading

    /// Reads the next audio that waits in the folder, and so on.
    func lire() {
        guard état == .prêt, lue == nil, Réglages.modeDossier,
              let note = Vie.dossier.notes?.last(where: { $0.waiting && $0.audio != nil && !ratées.contains($0.id) }),
              let audio = note.audio
        else { return }
        lue = note.id
        avancée = 0
        let dossier = Réglages.dossier
        let garder = Préférences.garderAudio
        Task {
            let bon = await Task.detached(priority: .userInitiated) {
                await Self.transcrire(dossier, note.path, URL(fileURLWithPath: audio), garder)
            }.value
            lue = nil
            if !bon { ratées.insert(note.id) }
            Vie.dossier.rafraîchir()
            Veille.partir()
        }
    }

    func réessayer(_ note: String) {
        ratées.remove(note)
        lire()
    }

    private nonisolated static func transcrire(_ dossier: String, _ note: String, _ audio: URL, _ garder: Bool) async -> Bool {
        let brut = FileManager.default.temporaryDirectory.appendingPathComponent("scribe-\(UUID().uuidString).pcm")
        defer { try? FileManager.default.removeItem(at: brut) }
        guard (try? await Mixage.pourLeModèle(audio, vers: brut)) != nil else { return false }
        let cœurs = UInt32(max(1, min(8, ProcessInfo.processInfo.activeProcessorCount - 2)))
        guard let lu = scribe_transcribe(fichier.path, brut.path, cœurs, { pourcent in
            Task { @MainActor in Vie.modèle.avancée = Int(pourcent) }
        }) else { return false }
        defer { scribe_text_free(lu) }
        let rien = String(localized: "Aucune parole dans cet enregistrement.")
        return scribe_folder_write_text(dossier, note, lu, garder, rien) == 0
    }
}

/// The model in the settings: there, coming, or to bring.
struct ÉtatDuModèle: View {
    @EnvironmentObject private var modèle: Modèle

    var body: some View {
        switch modèle.état {
        case .prêt:
            Label("Prête", systemImage: "checkmark.circle.fill").symbolRenderingMode(.multicolor)
        case .téléchargement(let part):
            ProgressView(value: part).frame(width: 90)
            Button("Annuler", role: .cancel) { modèle.annuler() }
        case .raté:
            Label("Téléchargement interrompu", systemImage: "exclamationmark.triangle.fill").symbolRenderingMode(.multicolor)
            Button("Réessayer") { modèle.télécharger() }
        case .absent:
            Button("Télécharger (\(Modèle.taille))") { modèle.télécharger() }
        }
    }
}

/// Over the folder's notes, when some wait for the model.
struct BandeauModèle: View {
    @EnvironmentObject private var modèle: Modèle

    var body: some View {
        if modèle.état != .prêt {
            VStack(spacing: 0) {
                HStack(spacing: 12) {
                    Label("Pour transcrire sur ce Mac, Scribe télécharge une fois son modèle de reconnaissance de la parole : \(Modèle.taille), depuis Hugging Face. Vos audios restent sur ce Mac.", systemImage: "text.bubble")
                        .fixedSize(horizontal: false, vertical: true)
                        // With no floor on the width, the smallest window size
                        // wraps this text word by word: the content grows past
                        // the window, which then shows nothing.
                        .frame(minWidth: 220, maxWidth: .infinity, alignment: .leading)
                    ÉtatDuModèle()
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                Divider()
            }
            .background(.bar)
        }
    }
}

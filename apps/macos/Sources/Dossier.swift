// SPDX-License-Identifier: AGPL-3.0-only
// The mode without a server: each audio becomes a Markdown note, its audio
// beside it, in a folder the person chose. The folder is the only index: the
// list is read again from it, never remembered. Swift only shows; the Rust
// core names, writes and lists.

import SwiftUI
import AppKit

/// One note of the folder, as the core lists it.
struct NoteDuDossier: Decodable, Identifiable {
    let title: String
    let created_at: Double
    let path: String
    let audio: String?

    var id: String { path }
    var fichier: URL { URL(fileURLWithPath: path) }
    var date: Date { Date(timeIntervalSince1970: created_at) }
}

@MainActor
final class Dossier: ObservableObject {
    /// `nil`: the folder cannot be read.
    @Published private(set) var notes: [NoteDuDossier]? = []
    @Published private(set) var enCours = 0
    @Published var échec: String?

    /// The folder's path, from the panel: the person points at it, nothing is
    /// ever typed or guessed.
    static func choisir() -> String? {
        let panneau = NSOpenPanel()
        panneau.canChooseFiles = false
        panneau.canChooseDirectories = true
        panneau.canCreateDirectories = true
        panneau.allowsMultipleSelection = false
        panneau.message = "Choisissez le dossier où vos notes seront écrites."
        panneau.prompt = "Choisir"
        guard panneau.runModal() == .OK else { return nil }
        return panneau.url?.path
    }

    /// The folder may sit on a slow disk or a synced one: it is read off the
    /// main thread.
    func rafraîchir() {
        let dossier = Réglages.dossier
        guard !dossier.isEmpty else {
            notes = nil
            return
        }
        DispatchQueue.global(qos: .userInitiated).async {
            let lues = Self.lire(dossier)
            DispatchQueue.main.async {
                // Another folder was chosen meanwhile: its own answer comes.
                guard dossier == Réglages.dossier else { return }
                self.notes = lues
            }
        }
    }

    /// The whole audio is copied: a long file must not freeze the screen.
    func garder(_ urls: [URL]) {
        let dossier = Réglages.dossier
        enCours += 1
        DispatchQueue.global(qos: .userInitiated).async {
            var échecs: [String] = []
            for url in urls {
                let titre = url.deletingPathExtension().lastPathComponent
                let code = dossier.withCString { dossier in
                    url.path.withCString { fichier in
                        titre.withCString { nom in
                            scribe_folder_keep(dossier, fichier, nom)
                        }
                    }
                }
                if let raison = Self.raison(code) { échecs.append("« \(titre) » : \(raison)") }
            }
            DispatchQueue.main.async {
                self.enCours -= 1
                self.échec = échecs.isEmpty ? nil : échecs.joined(separator: "\n")
                self.rafraîchir()
            }
        }
    }

    func ouvrir(_ url: URL) {
        // No app opens this kind of file here: show where it is instead.
        if !NSWorkspace.shared.open(url) {
            NSWorkspace.shared.activateFileViewerSelecting([url])
        }
    }

    private nonisolated static func lire(_ dossier: String) -> [NoteDuDossier]? {
        guard let texte = dossier.withCString({ scribe_folder_notes($0) }) else { return nil }
        defer { scribe_text_free(texte) }
        return try? JSONDecoder().decode([NoteDuDossier].self, from: Data(String(cString: texte).utf8))
    }

    private nonisolated static func raison(_ code: Int32) -> String? {
        switch code {
        case 0: return nil
        case 1: return "ce fichier est vide, ce n'est pas un audio."
        case 4: return "le dossier est introuvable."
        case 5: return "le dossier est en lecture seule."
        default: return "la note n'a pas pu être écrite."
        }
    }
}

/// The folder's notes, newest first: a double click opens one, a right click
/// gives the rest.
struct DossierView: View {
    @EnvironmentObject private var dossier: Dossier
    @AppStorage(Réglages.dossierMarkdown) private var chemin = ""
    @State private var choix = Set<NoteDuDossier.ID>()

    var body: some View {
        contenu
            .frame(minWidth: 500, maxWidth: .infinity, minHeight: 380, maxHeight: .infinity)
            .toolbar {
                ToolbarItemGroup(placement: .primaryAction) {
                    if dossier.enCours > 0 {
                        ProgressView().controlSize(.small)
                    }
                    Button("Ouvrir le dossier", systemImage: "folder") {
                        dossier.ouvrir(URL(fileURLWithPath: chemin))
                    }
                    .help("Ouvrir le dossier dans le Finder")
                    .disabled(dossier.notes == nil)
                    Button("Déposer un fichier audio…", systemImage: "plus") { déposer() }
                        .help("Déposer un fichier audio")
                }
            }
            .dropDestination(for: URL.self) { urls, _ in
                let audios = urls.filter(estAudio)
                guard dossier.notes != nil, !audios.isEmpty else { return false }
                dossier.garder(audios)
                return true
            }
            .alert("Une note n'a pas été écrite", isPresented: échoué) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(dossier.échec ?? "")
            }
            .onAppear { dossier.rafraîchir() }
            .onChange(of: chemin) { dossier.rafraîchir() }
            // What was moved or renamed in the Finder meanwhile shows at once.
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
                dossier.rafraîchir()
            }
    }

    @ViewBuilder
    private var contenu: some View {
        if let notes = dossier.notes {
            if notes.isEmpty {
                ContentUnavailableView {
                    Label("Déposez un fichier audio", systemImage: "waveform")
                } description: {
                    Text("Une note Markdown et son audio seront écrits dans « \(nom) ».")
                } actions: {
                    Button("Déposer un fichier audio…") { déposer() }
                        .buttonStyle(.borderedProminent)
                }
            } else {
                liste(notes)
            }
        } else {
            ContentUnavailableView {
                Label("Dossier introuvable", systemImage: "questionmark.folder")
            } description: {
                Text("« \(nom) » a été déplacé, ou son disque n'est pas branché. Rien n'a été supprimé par l'app.")
            } actions: {
                Button("Réessayer") { dossier.rafraîchir() }
                SettingsLink { Text("Choisir un autre dossier…") }
            }
        }
    }

    private func liste(_ notes: [NoteDuDossier]) -> some View {
        List(notes, selection: $choix) { note in
            VStack(alignment: .leading, spacing: 2) {
                Text(note.title).lineLimit(1)
                HStack(spacing: 8) {
                    Text(note.date, format: .dateTime.day().month().year().hour().minute())
                    if note.audio == nil {
                        Label("Audio absent", systemImage: "speaker.slash")
                    }
                }
                .font(.callout)
                .foregroundStyle(.secondary)
            }
            .padding(.vertical, 2)
        }
        .contextMenu(forSelectionType: NoteDuDossier.ID.self) { ids in
            let visées = notes.filter { ids.contains($0.id) }
            if !visées.isEmpty {
                Button("Ouvrir la note") { visées.forEach { dossier.ouvrir($0.fichier) } }
                if visées.count == 1, let audio = visées[0].audio {
                    Button("Écouter l'audio") { dossier.ouvrir(URL(fileURLWithPath: audio)) }
                }
                Divider()
                Button("Afficher dans le Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting(visées.map(\.fichier))
                }
            }
        } primaryAction: { ids in
            notes.filter { ids.contains($0.id) }.forEach { dossier.ouvrir($0.fichier) }
        }
    }

    private var nom: String {
        FileManager.default.displayName(atPath: chemin)
    }

    private var échoué: Binding<Bool> {
        Binding(get: { dossier.échec != nil }, set: { if !$0 { dossier.échec = nil } })
    }

    private func déposer() {
        if let url = choisirAudio() { dossier.garder([url]) }
    }
}

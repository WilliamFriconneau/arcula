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
    /// Known once transcribed.
    let duration: String?
    /// Its audio is not transcribed yet.
    let waiting: Bool
    /// A meeting the app recorded.
    let recording: Bool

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
    /// The notes picked in the list: the menu bar acts on them too.
    @Published var choix = Set<NoteDuDossier.ID>()

    var choisies: [NoteDuDossier] { (notes ?? []).filter { choix.contains($0.id) } }

    /// The folder's path, from the panel: the person points at it, nothing is
    /// ever typed or guessed.
    static func choisir() -> String? {
        let panneau = NSOpenPanel()
        panneau.canChooseFiles = false
        panneau.canChooseDirectories = true
        panneau.canCreateDirectories = true
        panneau.allowsMultipleSelection = false
        panneau.message = String(localized: "Chaque audio y deviendra une note écrite, transcrite sur ce Mac.")
        panneau.prompt = String(localized: "Choisir")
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
                Vie.modèle.lire()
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
                if let refus = Audio.refus(url) {
                    échecs.append(refus)
                    continue
                }
                let titre = url.deletingPathExtension().lastPathComponent
                if let raison = Self.raison(scribe_folder_keep(dossier, url.path, titre), titre) { échecs.append(raison) }
            }
            DispatchQueue.main.async {
                self.enCours -= 1
                Veille.partir()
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
        Cœur.lireIci([NoteDuDossier].self) { scribe_folder_notes(dossier) }
    }

    nonisolated static func raison(_ code: Int32, _ titre: String) -> String? {
        switch code {
        case 0: return nil
        case 1: return String(localized: "« \(titre) » est vide : ce n’est pas un audio.")
        case 4: return String(localized: "« \(titre) » n’a pas été gardé : le dossier est introuvable.")
        case 5: return String(localized: "« \(titre) » n’a pas été gardé : le dossier est en lecture seule.")
        default: return String(localized: "« \(titre) » n’a pas pu être lu ou copié. Vérifiez le fichier et la place sur le disque.")
        }
    }
}

/// The folder's notes, newest first: its button or a double click opens one,
/// a right click gives the rest.
struct DossierView: View {
    @EnvironmentObject private var dossier: Dossier
    @EnvironmentObject private var modèle: Modèle
    @AppStorage(Réglages.dossierMarkdown) private var chemin = ""

    var body: some View {
        contenu
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .safeAreaInset(edge: .top, spacing: 0) {
                VStack(spacing: 0) {
                    BandeauRéunion()
                    if dossier.notes?.contains(where: { $0.waiting && $0.audio != nil }) == true { BandeauModèle() }
                }
            }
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
                    if audios?.isEmpty == false {
                        Button("Choisir un fichier…", systemImage: "plus") { déposer() }
                            .help("Choisir un fichier audio")
                    }
                }
            }
            .modifier(Dépôt(actif: dossier.notes != nil) { dossier.garder($0) })
            .alert("Un fichier n’a pas été pris", isPresented: échoué) {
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
        if let notes = audios {
            if notes.isEmpty {
                ChoisirUnFichier(suite: String(localized: "Scribe en fera une note écrite dans « \(nom) », sans rien envoyer hors de ce Mac.")) { déposer() }
            } else {
                liste(notes)
            }
        } else {
            ContentUnavailableView {
                Label {
                    Text("Dossier introuvable").foregroundStyle(.primary)
                } icon: {
                    Image(systemName: "questionmark.folder")
                }
            } description: {
                Text("« \(nom) » a été déplacé, ou son disque n’est pas branché. Scribe n’y a rien supprimé.")
            } actions: {
                Button("Réessayer") { dossier.rafraîchir() }
                Button("Choisir un autre dossier…") {
                    if let choisi = Dossier.choisir() { chemin = choisi }
                }
            }
        }
    }

    /// The meetings have their own page.
    private var audios: [NoteDuDossier]? { dossier.notes?.filter { !$0.recording } }

    private func liste(_ notes: [NoteDuDossier]) -> some View {
        List(notes, selection: $dossier.choix) { note in
            LigneNote(note: note)
        }
        .contextMenu(forSelectionType: NoteDuDossier.ID.self) { ids in
            let visées = notes.filter { ids.contains($0.id) }
            if !visées.isEmpty {
                Button("Ouvrir la note") { visées.forEach { dossier.ouvrir($0.fichier) } }
                if visées.count == 1, let audio = visées[0].audio {
                    Button("Écouter l’audio") { dossier.ouvrir(URL(fileURLWithPath: audio)) }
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
        let audios = Audio.choisir()
        if !audios.isEmpty { dossier.garder(audios) }
    }
}

/// One note of the folder: its name, where it stands, and how to open it.
struct LigneNote: View {
    let note: NoteDuDossier
    @EnvironmentObject private var dossier: Dossier
    @EnvironmentObject private var modèle: Modèle

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(note.title).lineLimit(1).truncationMode(.middle)
                HStack(spacing: 8) {
                    Text(note.date, format: .dateTime.day().month().year().hour().minute())
                    if let durée = note.duration { Text(durée) }
                    état(de: note)
                }
                .font(.callout)
                .foregroundStyle(.secondary)
            }
            Spacer(minLength: 8)
            if modèle.ratées.contains(note.id) {
                Button("Réessayer") { modèle.réessayer(note.id) }
            }
            Button("Ouvrir la note") { dossier.ouvrir(note.fichier) }
                .accessibilityLabel("Ouvrir la note de \(note.title)")
        }
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private func état(de note: NoteDuDossier) -> some View {
        if note.waiting {
            if note.audio == nil {
                Label("Audio absent", systemImage: "speaker.slash")
            } else if modèle.lue == note.id {
                Text("Transcription : \(modèle.avancée) %")
            } else if modèle.ratées.contains(note.id) {
                Label("Transcription impossible", systemImage: "exclamationmark.triangle.fill")
                    .symbolRenderingMode(.multicolor)
            } else {
                Text("En attente de transcription")
            }
        }
    }
}

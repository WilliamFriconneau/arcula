// SPDX-License-Identifier: AGPL-3.0-only
// The Loculus Scribe macOS app. A first screen to get in (Accueil.swift),
// then the audios: to a Scribe server (Envoi.swift), or to a folder of notes
// (Dossier.swift). Swift only wraps the Rust core; the network and the audios
// never hold the main thread.

import SwiftUI
import AppKit
import UniformTypeIdentifiers

@main
struct ScribeApp: App {
    @StateObject private var session = Vie.session
    @StateObject private var envoi = Vie.envoi
    @StateObject private var dossier = Vie.dossier

    init() {
        #if DEBUG
        // Each trial starts as a first launch, whatever the one before left.
        if CommandLine.arguments.contains("-comme-neuve") {
            Trousseau.effacer()
            Réglages.recommencer()
            try? FileManager.default.removeItem(atPath: Endroit.outbox)
        }
        #endif
    }

    var body: some Scene {
        Window("Loculus Scribe", id: "principale") {
            RootView()
                .environmentObject(session)
                .environmentObject(envoi)
                .environmentObject(dossier)
        }
        .windowResizability(.contentMinSize)
        .defaultSize(width: 560, height: 460)
        .commands {
            CommandGroup(replacing: .newItem) {
                CommandeChoisir(session: session, envoi: envoi, dossier: dossier)
            }
        }

        Settings {
            RéglagesView()
                .environmentObject(session)
                .environmentObject(envoi)
        }
    }
}

/// One of each for the whole app: the window and a shortcut share them, so
/// that a note asked by a shortcut shows in a window already open.
@MainActor
enum Vie {
    static let session = Session()
    static let envoi = Envoi(session: session)
    static let dossier = Dossier()
}

/// The app's own folder in Application Support: only what waits lives there,
/// never a key.
enum Endroit {
    static let outbox: String = {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Loculus Scribe", isDirectory: true)
        try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        return base.appendingPathComponent("outbox", isDirectory: true).path
    }()
}

/// What the app keeps in its settings. How it gets in lives in the Keychain,
/// never here.
enum Réglages {
    /// The first launch is done.
    static let faits = "réglages-faits"
    static let modeDossierSeul = "mode-dossier-seul"
    static let dossierMarkdown = "dossier-markdown"

    static var modeDossier: Bool {
        UserDefaults.standard.bool(forKey: modeDossierSeul)
    }

    static var dossier: String {
        UserDefaults.standard.string(forKey: dossierMarkdown) ?? ""
    }

    static func utiliserDossier(_ chemin: String) {
        UserDefaults.standard.set(chemin, forKey: dossierMarkdown)
        UserDefaults.standard.set(true, forKey: modeDossierSeul)
        UserDefaults.standard.set(true, forKey: faits)
    }

    static func utiliserServeur() {
        UserDefaults.standard.set(false, forKey: modeDossierSeul)
        UserDefaults.standard.set(true, forKey: faits)
    }

    /// Back to the first screen: the person chooses again.
    static func recommencer() {
        UserDefaults.standard.set(false, forKey: modeDossierSeul)
        UserDefaults.standard.set(false, forKey: faits)
    }
}

/// The audios the app takes, by the panel or by a drop.
enum Audio {
    /// Formats macOS does not always count as audio, and that both the server
    /// and the folder take.
    private static let autres = ["ogg", "oga", "opus", "amr"]

    static var formats: String {
        String(localized: "MP3, M4A, AAC, WAV, AIFF, FLAC, OGG, OPUS, CAF ou AMR")
    }

    @MainActor
    static func choisir() -> [URL] {
        let panneau = NSOpenPanel()
        panneau.canChooseFiles = true
        panneau.canChooseDirectories = false
        panneau.allowsMultipleSelection = true
        panneau.allowedContentTypes = [.audio] + autres.compactMap { UTType(filenameExtension: $0) }
        return panneau.runModal() == .OK ? panneau.urls : []
    }

    static func est(_ url: URL) -> Bool {
        guard url.isFileURL else { return false }
        let suffixe = url.pathExtension.lowercased()
        return autres.contains(suffixe)
            || UTType(filenameExtension: suffixe)?.conforms(to: .audio) == true
    }
}

/// The screen follows the settings, without a restart.
struct RootView: View {
    @AppStorage(Réglages.faits) private var faits = false
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false

    var body: some View {
        Group {
            if !faits {
                Accueil()
            } else if dossierSeul {
                DossierView()
            } else {
                ServeurView()
            }
        }
        .frame(minWidth: 500, maxWidth: .infinity, minHeight: 420, maxHeight: .infinity)
        #if DEBUG
        .onAppear {
            // The trial looks at both appearances on one machine.
            if let nom = UserDefaults.standard.string(forKey: "apparence") {
                NSApplication.shared.appearance = NSAppearance(named: nom == "sombre" ? .darkAqua : .aqua)
            }
        }
        #endif
    }
}

/// File > choose: the window's main action is in the menu bar too.
struct CommandeChoisir: View {
    @ObservedObject var session: Session
    @ObservedObject var envoi: Envoi
    @ObservedObject var dossier: Dossier
    @AppStorage(Réglages.faits) private var faits = false
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false

    var body: some View {
        Button("Choisir un fichier…") {
            let audios = Audio.choisir()
            guard !audios.isEmpty else { return }
            if dossierSeul { dossier.garder(audios) } else { envoi.garder(audios) }
        }
        .keyboardShortcut("o")
        .disabled(!faits || (dossierSeul && dossier.notes == nil))
    }
}

/// The empty screen of both modes: one thing to do, and what it takes.
struct ChoisirUnFichier: View {
    let suite: String
    let choisir: () -> Void

    var body: some View {
        ContentUnavailableView {
            Label {
                // The system greys this title, as if nothing could be done.
                Text("Déposez un fichier audio").foregroundStyle(.primary)
            } icon: {
                Image(systemName: "waveform")
            }
        } description: {
            Text(suite)
            Text(Audio.formats)
                .font(.callout)
        } actions: {
            // The microphone's button comes beside this one.
            Button("Choisir un fichier…", action: choisir)
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
        }
    }
}

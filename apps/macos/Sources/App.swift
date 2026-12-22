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
    @NSApplicationDelegateAdaptor private var veille: Veille
    @StateObject private var session = Vie.session
    @StateObject private var envoi = Vie.envoi
    @StateObject private var dossier = Vie.dossier
    @StateObject private var micro = Vie.micro

    init() {
        #if DEBUG
        // Each trial starts as a first launch, whatever the one before left.
        if CommandLine.arguments.contains("-comme-neuve") {
            Trousseau.effacer()
            Réglages.recommencer()
            UserDefaults.standard.removeObject(forKey: Page.choisie)
            try? FileManager.default.removeItem(atPath: Endroit.outbox)
            // Everything was set, and the access is gone.
            if CommandLine.arguments.contains("-acces-perdu") { Réglages.utiliserServeur() }
            // Signed in before the service changed its address.
            if CommandLine.arguments.contains("-acces-ancien") {
                _ = Trousseau.mettre(#"{"server":"https://arcula.loculus.dev","bearer":"essai","expires_at":0}"#)
                Réglages.utiliserServeur()
            }
        }
        #endif
    }

    var body: some Scene {
        Window("Loculus Scribe", id: "principale") {
            RootView()
                .environmentObject(session)
                .environmentObject(envoi)
                .environmentObject(dossier)
                .environmentObject(micro)
        }
        .windowResizability(.contentMinSize)
        .defaultSize(width: 580, height: 600)
        .commands {
            CommandGroup(replacing: .newItem) {
                CommandesFichier(session: session, envoi: envoi, dossier: dossier, micro: micro)
            }
        }

        Settings {
            RéglagesView()
                .environmentObject(session)
                .environmentObject(envoi)
        }
    }
}

/// One of each for the whole app: the window, the menu bar and the closing
/// share them.
@MainActor
enum Vie {
    static let session = Session()
    static let envoi = Envoi(session: session)
    static let dossier = Dossier()
    static let micro = Micro()
}

/// An app of one window quits with it. A file on its way leaves first: the app
/// stays in the Dock until then, and quits by itself.
@MainActor
final class Veille: NSObject, NSApplicationDelegate {
    private static var fenêtreFermée = false
    private static var occupée: Bool { Vie.envoi.part || Vie.dossier.enCours > 0 }

    func applicationShouldTerminateAfterLastWindowClosed(_ application: NSApplication) -> Bool {
        Self.fenêtreFermée = Self.occupée
        return !Self.occupée
    }

    /// Called when a file has left: nothing keeps an app without its window.
    /// Never for a shortcut, which has no window to close.
    static func partir() {
        guard fenêtreFermée, !occupée else { return }
        fenêtreFermée = false
        if !NSApp.windows.contains(where: { $0.isVisible && $0.canBecomeMain }) { NSApp.terminate(nil) }
    }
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

    /// Why a dropped file is left aside, by its name: never in silence.
    static func refus(_ url: URL) -> String? {
        est(url) ? nil : String(localized: "« \(url.lastPathComponent) » n'est pas un fichier audio.")
    }
}

/// The screen follows the settings, without a restart.
struct RootView: View {
    @AppStorage(Réglages.faits) private var faits = false
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @EnvironmentObject private var micro: Micro

    private var refusé: Binding<Bool> {
        Binding(get: { micro.état == .refusé }, set: { if !$0 { micro.redemander() } })
    }

    private var raté: Binding<Bool> {
        Binding(get: { micro.échec != nil }, set: { if !$0 { micro.échec = nil } })
    }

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
        .environmentObject(micro)
        // What a crash left is taken once, at the launch, whatever the
        // screen the person lands on.
        .onAppear { micro.balayerAuLancement() }
        // The microphone was refused: the way to change the answer, in words.
        .alert("Le micro est refusé", isPresented: refusé) {
            Button("Ouvrir les Réglages Système") { micro.ouvrirRéglages() }
            Button("Annuler", role: .cancel) {}
        } message: {
            Text("Pour enregistrer, autorisez « Loculus Scribe » à utiliser le micro, dans les Réglages Système, puis réessayez.")
        }
        // A recording that could not be kept is never lost in silence: the
        // file stays in the recordings folder, and it is said.
        .alert("L'enregistrement n'a pas été gardé", isPresented: raté) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(micro.échec ?? "")
        }
        // The first screen shows its three places at once.
        .frame(minWidth: 520, maxWidth: .infinity, minHeight: faits ? 420 : 580, maxHeight: .infinity)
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

/// Audios dropped on the window, which shows that it takes them.
struct Dépôt: ViewModifier {
    var actif = true
    let prendre: ([URL]) -> Void
    @State private var survol = false

    func body(content: Content) -> some View {
        content
            .dropDestination(for: URL.self) { urls, _ in
                guard actif, !urls.isEmpty else { return false }
                prendre(urls)
                return true
            } isTargeted: {
                survol = $0
            }
            .overlay {
                if survol, actif {
                    RoundedRectangle(cornerRadius: 8)
                        .strokeBorder(.tint, lineWidth: 3)
                        .padding(4)
                        .allowsHitTesting(false)
                }
            }
    }
}

/// The File menu: what the window does, for the keyboard and for who looks
/// there first. Edit > Delete takes a line away.
struct CommandesFichier: View {
    @ObservedObject var session: Session
    @ObservedObject var envoi: Envoi
    @ObservedObject var dossier: Dossier
    @ObservedObject var micro: Micro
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
        Button("Ouvrir la note") {
            if dossierSeul {
                dossier.choisies.forEach { dossier.ouvrir($0.fichier) }
            } else {
                envoi.choisis.forEach(envoi.ouvrir)
            }
        }
        .keyboardShortcut(.downArrow)
        .disabled(dossierSeul ? dossier.choisies.isEmpty : !envoi.choisis.contains { $0.note != nil })
        if !dossierSeul {
            Button("Envoyer maintenant") { envoi.relancer() }
                .disabled(envoi.attente == 0 || envoi.enCours || session.finie)
        }
        // The keyboard has it too: one hand records, without the mouse.
        if micro.état == .enregistre {
            Button("Arrêter l'enregistrement") { micro.arrêter(
                envoi: { envoi.rafraîchir(); envoi.relancer() },
                dossier: { dossier.rafraîchir() }
            ) }
            .keyboardShortcut("r")
        } else {
            Button("Enregistrer") { micro.démarrer() }
                .keyboardShortcut("r")
                .disabled(!faits || !micro.prêt)
        }
    }
}

/// The empty screen of both modes: one thing to do, and what it takes.
struct ChoisirUnFichier: View {
    let suite: String
    /// One main action at a time: not when something else comes first.
    var principale = true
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
            if principale {
                Button("Choisir un fichier…", action: choisir)
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
            } else {
                Button("Choisir un fichier…", action: choisir)
                    .controlSize(.large)
            }
            BoutonMicro().controlSize(.large)
        }
    }
}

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
    @StateObject private var réunion = Vie.réunion
    @StateObject private var appels = Vie.appels
    @StateObject private var modèle = Vie.modèle
    @AppStorage(Préférences.clefBarre) private var barre = true

    /// Read as the rest of the app reads it: what a launch argument says is a
    /// text, which `@AppStorage` takes for its default. The icon would stay and
    /// keep an app that believes it has none.
    private var icône: Binding<Bool> {
        let gardée = $barre
        // Read here too: a change in the settings redraws the scene.
        _ = barre
        return Binding(get: { Préférences.barre }, set: { gardée.wrappedValue = $0 })
    }

    init() {
        #if DEBUG
        // Each trial starts as a first launch, whatever the one before left.
        if CommandLine.arguments.contains("-comme-neuve") {
            Trousseau.effacer()
            Réglages.recommencer()
            UserDefaults.standard.removeObject(forKey: Page.choisie)
            try? FileManager.default.removeItem(atPath: Endroit.outbox)
            try? FileManager.default.removeItem(at: Endroit.enregistrements)
            Préférences.recommencer()
            // Everything was set, and the access is gone.
            if CommandLine.arguments.contains("-acces-perdu") { Réglages.utiliserServeur() }
            // Signed in before the service changed its address.
            if CommandLine.arguments.contains("-acces-ancien") {
                _ = Trousseau.mettre(#"{"server":"https://arcula.loculus.dev","bearer":"essai","expires_at":0}"#)
                Réglages.utiliserServeur()
            }
        }
        if CommandLine.arguments.contains("-reunion-coupee") { SourceFactice.laisserUneRéunionCoupée() }
        #endif
    }

    var body: some Scene {
        Window("Loculus Scribe", id: "principale") {
            RootView()
                .environmentObject(session)
                .environmentObject(envoi)
                .environmentObject(dossier)
                .environmentObject(réunion)
                .environmentObject(appels)
                .environmentObject(modèle)
        }
        .windowResizability(.contentMinSize)
        .defaultSize(width: 580, height: 600)
        .commands {
            CommandGroup(replacing: .newItem) {
                CommandesFichier(session: session, envoi: envoi, dossier: dossier, réunion: réunion)
            }
        }

        MenuBarExtra(isInserted: icône) {
            MenuDeLaBarre(réunion: réunion, appels: appels)
        } label: {
            // The state in words too: an icon alone says nothing to VoiceOver.
            Image(systemName: réunion.état == .enregistre ? "record.circle.fill" : "waveform")
                .accessibilityLabel(réunion.état == .enregistre ? Text("Loculus Scribe, enregistrement en cours") : Text(verbatim: "Loculus Scribe"))
        }

        Settings {
            RéglagesView()
                .environmentObject(session)
                .environmentObject(envoi)
                .environmentObject(modèle)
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
    static let réunion = Réunion()
    static let appels = Appels(réunion: réunion)
    static let modèle = Modèle()
}

/// With its icon in the menu bar, the app stays and notices the calls. Without
/// it, an app of one window quits with it: a file on its way leaves first, the
/// app stays in the Dock until then, and quits by itself.
@MainActor
final class Veille: NSObject, NSApplicationDelegate {
    private static var fenêtreFermée = false
    private static var occupée: Bool {
        Vie.envoi.part || Vie.dossier.enCours > 0 || Vie.réunion.occupée || Vie.modèle.occupé
    }

    private static var reste: Bool {
        Préférences.barre && UserDefaults.standard.bool(forKey: Réglages.faits)
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        Vie.appels.surveiller()
        Vie.réunion.reprendre()
        // Without its window, nothing else would ask for the folder.
        if Réglages.modeDossier { Vie.dossier.rafraîchir() }
    }

    /// A meeting is never cut without a word.
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard Vie.réunion.état == .enregistre else { return .terminateNow }
        let question = NSAlert()
        question.messageText = String(localized: "Arrêter l’enregistrement et quitter ?")
        question.informativeText = String(localized: "Ce qui est déjà enregistré est gardé. La note se fera à la prochaine ouverture de Scribe.")
        question.addButton(withTitle: String(localized: "Arrêter et quitter"))
        question.addButton(withTitle: String(localized: "Annuler"))
        guard question.runModal() == .alertFirstButtonReturn else { return .terminateCancel }
        Vie.réunion.suspendre()
        return .terminateNow
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ application: NSApplication) -> Bool {
        Self.fenêtreFermée = Self.occupée || Self.reste
        return !Self.fenêtreFermée
    }

    /// Called when a file has left: nothing keeps an app without its window.
    /// Never for a shortcut, which has no window to close.
    static func partir() {
        guard fenêtreFermée, !occupée, !reste else { return }
        fenêtreFermée = false
        if !NSApp.windows.contains(where: { $0.isVisible && $0.canBecomeMain }) { NSApp.terminate(nil) }
    }
}

/// The app's own folder in Application Support: only what waits lives there,
/// never a key.
enum Endroit {
    static let base: URL = {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Loculus Scribe", isDirectory: true)
        try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        return base
    }()

    static let outbox = base.appendingPathComponent("outbox", isDirectory: true).path
    /// The meetings being recorded, or not yet handed over.
    static let enregistrements = base.appendingPathComponent("enregistrements", isDirectory: true)

    /// What the disk can still take; `nil` when it does not say.
    static var libre: Int64? {
        #if DEBUG
        if let factice = SourceFactice.libre { return factice }
        #endif
        // Asked again each time: a URL remembers its first answer.
        return try? URL(fileURLWithPath: base.path)
            .resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
            .volumeAvailableCapacityForImportantUsage
    }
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
        est(url) ? nil : String(localized: "« \(url.lastPathComponent) » n’est pas un fichier audio.")
    }
}

/// The screen follows the settings, without a restart.
struct RootView: View {
    @AppStorage(Réglages.faits) private var faits = false
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @EnvironmentObject private var réunion: Réunion

    private var raté: Binding<Bool> {
        Binding(get: { réunion.échec != nil }, set: { if !$0 { réunion.échec = nil } })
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
        // The microphone was refused: the way to change the answer, in words.
        .alert("Le micro est refusé", isPresented: $réunion.refusé) {
            Button("Ouvrir les Réglages Système") { ouvrirRéglages("Privacy_Microphone") }
            Button("Annuler", role: .cancel) {}
        } message: {
            Text("Pour enregistrer, autorisez « Loculus Scribe » à utiliser le micro, dans les Réglages Système, puis réessayez.")
        }
        // A recording that could not be kept is never lost in silence: the
        // file stays in the recordings folder, and it is said.
        .alert(réunion.échec?.titre ?? "", isPresented: raté) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(réunion.échec?.détail ?? "")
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
    @ObservedObject var réunion: Réunion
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
        if réunion.état == .enregistre {
            Button("Arrêter l’enregistrement") { réunion.arrêter() }
                .keyboardShortcut("r")
        } else {
            Button("Enregistrer une réunion") { réunion.démarrer(Vie.appels.appel) }
                .keyboardShortcut("r")
                .disabled(!faits || réunion.état == .ouverture)
        }
    }
}

/// The empty screen of both modes: a meeting to record, or an audio to drop.
struct ChoisirUnFichier: View {
    @EnvironmentObject private var réunion: Réunion
    let suite: String
    /// One main action at a time: not when something else comes first.
    var principale = true
    let choisir: () -> Void

    var body: some View {
        if réunion.état == .enregistre {
            // Nothing to start nor to drop: the strip above has the one button.
            ContentUnavailableView {
                Label {
                    Text("L’enregistrement est en cours").foregroundStyle(.primary)
                } icon: {
                    Image(systemName: "waveform")
                }
            } description: {
                Text("La note sera faite quand vous l’arrêterez.")
            }
        } else {
            ContentUnavailableView {
                Label {
                    // The system greys this title, as if nothing could be done.
                    Text("Enregistrez une réunion ou déposez un audio").foregroundStyle(.primary)
                } icon: {
                    Image(systemName: "waveform")
                }
            } description: {
                Text(suite)
                Text(Audio.formats)
                    .font(.callout)
            } actions: {
                if principale {
                    BoutonRéunion()
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)
                } else {
                    BoutonRéunion()
                        .controlSize(.large)
                }
                Button("Choisir un fichier…", action: choisir)
                    .controlSize(.large)
            }
        }
    }
}

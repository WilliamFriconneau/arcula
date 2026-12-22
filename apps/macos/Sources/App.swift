// SPDX-License-Identifier: AGPL-3.0-only
// The Loculus Scribe macOS app. A settings screen at first launch (the
// server's address and the connection, or a Markdown folder alone), and the
// deposit of an audio file: to the server by its own /voice/upload route, or
// to the folder (Dossier.swift). Swift only wraps the Rust core; the network and the
// disk never run on the main thread.

import SwiftUI
import AppKit
import UniformTypeIdentifiers

@main
struct ScribeApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @StateObject private var envoi = Envoi()
    @StateObject private var dossier = Dossier()

    var body: some Scene {
        Window("Loculus Scribe", id: "principale") {
            RootView()
                .environmentObject(envoi)
                .environmentObject(dossier)
        }
        .windowResizability(.contentSize)
        .commands {
            CommandGroup(replacing: .newItem) { CommandeDéposer(envoi: envoi, dossier: dossier) }
        }

        Settings {
            RéglagesServeur(premierLancement: false)
                .environmentObject(envoi)
        }
    }
}

/// The app's own folder in Application Support: only what waits and the
/// settings live there, never a key.
enum Endroit {
    static var outbox: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Loculus Scribe", isDirectory: true)
        try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        return base.appendingPathComponent("outbox", isDirectory: true)
    }
}

/// What the app keeps in its settings: the mode, the server's address. The
/// key lives in the Keychain, never here.
enum Réglages {
    static let modeDossierSeul = "mode-dossier-seul"
    static let adresse = "adresse-serveur"
    static let dossierMarkdown = "dossier-markdown"
    static let faits = "réglages-faits"

    static var modeDossier: Bool {
        UserDefaults.standard.bool(forKey: modeDossierSeul)
    }

    static var serveur: String {
        UserDefaults.standard.string(forKey: adresse) ?? ""
    }

    static var dossier: String {
        UserDefaults.standard.string(forKey: dossierMarkdown) ?? ""
    }
}

/// The audio the person points at, whichever mode takes it.
@MainActor
func choisirAudio() -> URL? {
    let panneau = NSOpenPanel()
    panneau.canChooseFiles = true
    panneau.canChooseDirectories = false
    panneau.allowsMultipleSelection = false
    panneau.allowedContentTypes = [.audio]
    return panneau.runModal() == .OK ? panneau.url : nil
}

func estAudio(_ url: URL) -> Bool {
    guard url.isFileURL, let type = UTType(filenameExtension: url.pathExtension) else { return false }
    return type.conforms(to: .audio)
}

/// The screen follows the setting: once the first launch is done, the main
/// screen takes its place at once, without a restart.
struct RootView: View {
    @AppStorage(Réglages.faits) private var faits = false

    var body: some View {
        if faits {
            MainView()
        } else {
            RéglagesServeur(premierLancement: true)
        }
    }
}

/// File > deposit: every action of the window is in the menu bar too.
struct CommandeDéposer: View {
    @ObservedObject var envoi: Envoi
    @ObservedObject var dossier: Dossier
    @AppStorage(Réglages.faits) private var faits = false
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false

    var body: some View {
        Button("Déposer un fichier audio…") {
            if !dossierSeul {
                envoi.choisir()
            } else if let url = choisirAudio() {
                dossier.garder([url])
            }
        }
        .keyboardShortcut("o")
        .disabled(!faits || (dossierSeul && dossier.notes == nil))
    }
}

/// The server's settings: shown at first launch, and in the Settings window
/// ever after, where a key that changed is typed again.
struct RéglagesServeur: View {
    let premierLancement: Bool
    @EnvironmentObject private var envoi: Envoi
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @AppStorage(Réglages.dossierMarkdown) private var dossier = ""
    @AppStorage(Réglages.faits) private var faits = false
    @State private var adresse = Réglages.serveur
    @State private var clé = ""
    @State private var état = ""
    @State private var estConnecté = false
    @State private var connexionEnCours = false

    var body: some View {
        Form {
            Section {
                Picker("Mode", selection: $dossierSeul) {
                    Text("Serveur Scribe").tag(false)
                    Text("Dossier Markdown").tag(true)
                }
                if dossierSeul {
                    LabeledContent("Dossier") {
                        if !dossier.isEmpty {
                            Text(FileManager.default.displayName(atPath: dossier))
                                .help(dossier)
                        }
                        Button("Choisir…") {
                            if let choisi = Dossier.choisir() { dossier = choisi }
                        }
                    }
                }
            } footer: {
                if dossierSeul {
                    Text(envoi.attente == 0
                        ? "Chaque audio devient une note dans ce dossier, sans serveur ni transcription."
                        : "Chaque audio devient une note dans ce dossier, sans serveur ni transcription. Ce qui attendait le serveur (\(envoi.attente)) reste gardé et partira au retour dans ce mode.")
                }
            }
            if !dossierSeul {
                Section {
                    TextField("Adresse du serveur", text: $adresse, prompt: Text("https://scribe.example.net"))
                    SecureField("Clé de dictée", text: $clé)
                    LabeledContent {
                        Button("Connexion") { connecter() }
                            .disabled(adresse.isEmpty || clé.isEmpty || connexionEnCours)
                    } label: {
                        if connexionEnCours {
                            ProgressView().controlSize(.small)
                        } else if !état.isEmpty {
                            Label(état, systemImage: estConnecté ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                                .foregroundStyle(estConnecté ? .green : .red)
                        }
                    }
                }
            }
            if premierLancement {
                Section {
                    LabeledContent("") {
                        Button("C'est réglé") { faits = true }
                            .buttonStyle(.borderedProminent)
                            .disabled(dossierSeul ? dossier.isEmpty : !estConnecté)
                    }
                }
            }
        }
        .formStyle(.grouped)
        .frame(width: 500)
        .fixedSize(horizontal: false, vertical: true)
        .onAppear { envoi.rafraîchir() }
    }

    /// The check goes to the network: it runs off the main thread, and the
    /// screen answers when the answer comes back.
    private func connecter() {
        connexionEnCours = true
        état = ""
        let base = adresse.trimmingCharacters(in: .whitespacesAndNewlines)
        let cléTapée = clé
        DispatchQueue.global(qos: .userInitiated).async {
            let résultat = base.withCString { serveur in
                cléTapée.withCString { clé in
                    scribe_check(serveur, clé)
                }
            }
            DispatchQueue.main.async {
                connexionEnCours = false
                if résultat == 1 {
                    // The key is kept only when the Keychain says yes.
                    if Trousseau.mettre(cléTapée) {
                        UserDefaults.standard.set(base, forKey: Réglages.adresse)
                        état = "Connecté."
                        estConnecté = true
                        envoi.relancer()
                    } else {
                        estConnecté = false
                        état = "La clé n'a pas pu être gardée dans le trousseau."
                    }
                } else {
                    estConnecté = false
                    état = "Le serveur n'a pas répondu, ou la clé est refusée."
                }
            }
        }
    }
}

/// What waits, and when it leaves. A deposit leaves at once; when the server
/// does not answer, the next tries space out on their own, from one minute to
/// half an hour, and nothing has to be clicked.
@MainActor
final class Envoi: ObservableObject {
    @Published private(set) var message = "Il part vers le serveur dès que celui-ci répond."
    @Published private(set) var attente = 0
    @Published private(set) var refusés = 0
    @Published private(set) var envoyés = 0
    @Published private(set) var enCours = false

    private static let premierDélai: TimeInterval = 60
    private static let délaiMax: TimeInterval = 30 * 60
    private var délai = Envoi.premierDélai
    private var prochain: Task<Void, Never>?
    /// Something came in while a send was running: that send did not see it.
    private var encore = false

    /// What waited before the app closed, or before the settings changed,
    /// leaves now.
    func relancer() {
        délai = Self.premierDélai
        rafraîchir()
        if attente > 0 { envoyer() }
    }

    func choisir() {
        if let url = choisirAudio() { garder(url) }
    }

    /// The audio is read and written whole, so this goes off the main thread:
    /// a long file must not freeze the screen.
    func garder(_ url: URL) {
        let titre = url.deletingPathExtension().lastPathComponent
        let chemin = url.path
        let outbox = Endroit.outbox.path
        DispatchQueue.global(qos: .userInitiated).async {
            let résultat = outbox.withCString { outbox in
                chemin.withCString { fichier in
                    titre.withCString { nom in
                        scribe_keep_audio(outbox, fichier, nom)
                    }
                }
            }
            DispatchQueue.main.async {
                if résultat == 0 {
                    self.message = "« \(titre) » est gardé : il part vers le serveur."
                    self.relancer()
                } else if résultat == 1 {
                    self.message = "Ce fichier est vide : ce n'est pas un audio."
                } else {
                    self.message = "Le fichier n'a pas pu être gardé."
                }
            }
        }
    }

    /// The flush goes to the network with the whole audio in hand: it runs
    /// off the main thread, and the screen answers when the answer comes
    /// back. Anything the server keeps refusing is still counted as here:
    /// nothing is given up.
    func envoyer() {
        guard !Réglages.modeDossier else { return }
        guard !enCours else {
            encore = true
            return
        }
        prochain?.cancel()
        guard let clé = Trousseau.lire() else {
            message = "La clé n'est plus dans le trousseau : reconnectez le serveur dans Réglages."
            return
        }
        enCours = true
        let outbox = Endroit.outbox.path
        let serveur = Réglages.serveur
        DispatchQueue.global(qos: .userInitiated).async {
            let reste = outbox.withCString { outbox in
                serveur.withCString { serveur in
                    clé.withCString { clé in
                        scribe_flush(outbox, serveur, clé)
                    }
                }
            }
            DispatchQueue.main.async { self.terminé(reste) }
        }
    }

    private func terminé(_ reste: Int) {
        enCours = false
        rafraîchir()
        if encore {
            encore = false
            envoyer()
            return
        }
        if reste == 0 {
            délai = Self.premierDélai
            message = "Tout est parti. Le serveur transcrit et la note arrive."
            return
        }
        if reste < 0 {
            message = "L'envoi a échoué : rien n'est perdu, il sera retenté."
        } else if refusés > 0 {
            message = "Le serveur refuse \(refusés) audio\(refusés > 1 ? "s" : "") sur \(reste) : la clé a peut-être changé, reconnectez-la dans Réglages. Rien n'est perdu."
        } else {
            message = "Il reste \(reste) audio\(reste > 1 ? "s" : "") à envoyer : rien n'est perdu, l'envoi sera retenté."
        }
        programmer()
    }

    private func programmer() {
        let attendre = délai
        délai = min(délai * 2, Self.délaiMax)
        prochain?.cancel()
        prochain = Task { [weak self] in
            try? await Task.sleep(for: .seconds(attendre))
            guard !Task.isCancelled else { return }
            self?.envoyer()
        }
    }

    func rafraîchir() {
        var waiting = 0
        var refused = 0
        var sent = 0
        _ = Endroit.outbox.path.withCString { outbox in
            scribe_outbox_counts(outbox, &waiting, &refused, &sent)
        }
        attente = waiting
        refusés = refused
        envoyés = sent
    }
}

/// The main screen: deposit an audio file, by the button, the menu or a drop
/// on the window. Without a server, the folder's notes take its place.
struct MainView: View {
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false

    var body: some View {
        if dossierSeul {
            DossierView()
        } else {
            ServeurView()
        }
    }
}

struct ServeurView: View {
    @EnvironmentObject private var envoi: Envoi

    var body: some View {
        VStack(spacing: 0) {
            ContentUnavailableView {
                Label("Déposez un fichier audio", systemImage: "waveform")
            } description: {
                Text(envoi.message)
            } actions: {
                Button("Déposer un fichier audio…") { envoi.choisir() }
                    .buttonStyle(.borderedProminent)
                if envoi.refusés > 0 {
                    SettingsLink { Text("Ouvrir les réglages…") }
                } else if envoi.attente > 0 {
                    Button("Envoyer maintenant") { envoi.envoyer() }
                        .disabled(envoi.enCours)
                }
            }
            compte
        }
        .frame(width: 500, height: 380)
        .dropDestination(for: URL.self) { urls, _ in
            let audios = urls.filter(estAudio)
            guard !audios.isEmpty else { return false }
            audios.forEach(envoi.garder)
            return true
        }
        .onAppear { envoi.relancer() }
    }

    /// The count is said in words and symbols, never by colour alone.
    private var compte: some View {
        HStack(spacing: 16) {
            if envoi.enCours { ProgressView().controlSize(.small) }
            if envoi.attente > 0 {
                Label("\(envoi.attente) en attente", systemImage: "clock")
            }
            if envoi.refusés > 0 {
                Label("\(envoi.refusés) refusé\(envoi.refusés > 1 ? "s" : "")", systemImage: "exclamationmark.triangle")
            }
            if envoi.envoyés > 0 {
                Label("\(envoi.envoyés) envoyé\(envoi.envoyés > 1 ? "s" : "")", systemImage: "checkmark.circle")
            }
        }
        .font(.callout)
        .foregroundStyle(.secondary)
        .frame(height: 20)
        .padding(.bottom, 16)
    }
}

/// The dictation key, in the Keychain: never in a file of the outbox or of
/// the settings. Every status the Keychain reports is checked: a key that
/// did not land is not a key.
enum Trousseau {
    private static let service = "Loculus Scribe"
    private static let compte = "clé de dictée"

    @discardableResult
    static func mettre(_ clé: String) -> Bool {
        let données = Data(clé.utf8)
        let requête: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: compte,
        ]
        // An item that is not there yet is not a failure: only the add is.
        SecItemDelete(requête as CFDictionary)
        var ajouter = requête
        ajouter[kSecValueData as String] = données
        return SecItemAdd(ajouter as CFDictionary, nil) == errSecSuccess
    }

    static func lire() -> String? {
        let requête: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: compte,
            kSecReturnData as String: true,
        ]
        var résultat: AnyObject?
        guard SecItemCopyMatching(requête as CFDictionary, &résultat) == errSecSuccess,
              let données = résultat as? Data else { return nil }
        return String(data: données, encoding: .utf8)
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {}

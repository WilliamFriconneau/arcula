// SPDX-License-Identifier: AGPL-3.0-only
// The Loculus Scribe macOS app: first slice. A settings screen at first
// launch (the server's address, or a markdown-folder-only mode, and the
// connection), and the deposit of an audio file to the server by its own
// /voice/upload route. Swift only wraps the Rust core.

import SwiftUI
import AppKit
import UniformTypeIdentifiers

@main
struct ScribeApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate

    var body: some Scene {
        WindowGroup {
            RootView()
                .frame(minWidth: 480, minHeight: 360)
        }
        .windowResizability(.contentSize)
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

    static var réglés: Bool {
        UserDefaults.standard.bool(forKey: "réglages-faits")
    }

    static var modeDossier: Bool {
        UserDefaults.standard.bool(forKey: modeDossierSeul)
    }

    static var serveur: String {
        UserDefaults.standard.string(forKey: adresse) ?? ""
    }
}

struct RootView: View {
    var body: some View {
        if Réglages.réglés {
            MainView()
        } else {
            RéglagesPremierLancement()
        }
    }
}

/// The first-launch settings: like any app's, filled once by whoever uses it.
struct RéglagesPremierLancement: View {
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @State private var adresse = ""
    @State private var clé = ""
    @State private var état = ""
    @State private var connexionEnCours = false

    var body: some View {
        Form {
            Picker("Mode", selection: $dossierSeul) {
                Text("Serveur Scribe").tag(false)
                Text("Dossier markdown seul").tag(true)
            }
            if !dossierSeul {
                TextField("Adresse du serveur", text: $adresse, prompt: Text("https://scribe.example.net"))
                SecureField("Clé de dictée", text: $clé)
                Button("Connexion") { connecter() }
                    .disabled(adresse.isEmpty || clé.isEmpty || connexionEnCours)
                if !état.isEmpty {
                    Text(état).font(.callout).foregroundStyle(état.contains("connecté") ? .green : .red)
                }
            } else {
                Text("Les notes iront dans un dossier markdown, sans serveur. Ce réglage se change plus tard dans Réglages.")
                    .font(.callout)
            }
            Button("C'est réglé") { terminer() }
                .disabled(!dossierSeul && !estConnecté)
        }
        .padding(24)
        .frame(width: 480)
    }

    @State private var estConnecté = false

    private func connecter() {
        connexionEnCours = true
        état = ""
        let base = adresse.trimmingCharacters(in: .whitespacesAndNewlines)
        let résultat = base.withCString { serveur in
            clé.withCString { clé in
                scribe_check(serveur, clé)
            }
        }
        if résultat == 1 {
            Trousseau.mettre(clé)
            UserDefaults.standard.set(base, forKey: Réglages.adresse)
            état = "Connecté."
            estConnecté = true
        } else {
            état = "Le serveur n'a pas répondu, ou la clé est refusée."
        }
        connexionEnCours = false
    }

    private func terminer() {
        UserDefaults.standard.set(true, forKey: "réglages-faits")
    }
}

/// The main screen, first slice: deposit an audio file.
struct MainView: View {
    @State private var message = "Déposez un fichier audio : il part vers le serveur dès qu'il répond."
    @State private var attente: Int = 0
    @State private var envoyés: Int = 0

    var body: some View {
        VStack(spacing: 16) {
            if Réglages.modeDossier {
                Text("Mode dossier markdown seul : aucun dépôt. (Ce mode arrive avec la prise de notes.)")
                    .foregroundStyle(.secondary)
            } else {
                Text("Serveur : \(Réglages.serveur)")
                    .font(.callout).foregroundStyle(.secondary)
            }
            Button("Déposer un fichier audio…") { déposer() }
                .disabled(Réglages.modeDossier)
            Button("Envoyer ce qui attend") { envoyer() }
                .disabled(Réglages.modeDossier || attente == 0)
            Text(message).font(.callout).multilineTextAlignment(.center)
            if attente > 0 {
                Text("\(attente) audio\(attente > 1 ? "s" : "") en attente")
                    .font(.callout).foregroundStyle(.orange)
            }
            if envoyés > 0 {
                Text("\(envoyés) envoyés").font(.callout).foregroundStyle(.green)
            }
        }
        .padding(32)
        .frame(minWidth: 480, minHeight: 360)
        .onAppear { rafraîchir() }
    }

    private func déposer() {
        let panneau = NSOpenPanel()
        panneau.canChooseFiles = true
        panneau.canChooseDirectories = false
        panneau.allowsMultipleSelection = false
        panneau.allowedContentTypes = [.audio]
        guard panneau.runModal() == .OK, let url = panneau.url else { return }
        let titre = url.deletingPathExtension().lastPathComponent
        let résultat = Endroit.outbox.path.withCString { outbox in
            url.path.withCString { chemin in
                titre.withCString { titre in
                    scribe_keep_audio(outbox, chemin, titre)
                }
            }
        }
        message = résultat == 0
            ? "« \(titre) » est gardé : il partira au prochain envoi, même après un redémarrage."
            : "Le fichier n'a pas pu être gardé."
        rafraîchir()
    }

    private func envoyer() {
        guard let clé = Trousseau.lire() else {
            message = "La clé n'est plus dans le trousseau : reconnectez le serveur dans Réglages."
            return
        }
        let reste = Endroit.outbox.path.withCString { outbox in
            Réglages.serveur.withCString { serveur in
                clé.withCString { clé in
                    scribe_flush(outbox, serveur, clé)
                }
            }
        }
        message = reste == 0
            ? "Tout est parti. Le serveur transcrit et la note arrive."
            : "Il reste \(reste) audio\(reste > 1 ? "s" : "") : le serveur ne répond pas pour l'instant, rien n'est perdu."
        rafraîchir()
    }

    private func rafraîchir() {
        var waiting: Int = 0
        var sent: Int = 0
        _ = Endroit.outbox.path.withCString { outbox in
            scribe_outbox_counts(outbox, &waiting, &sent)
        }
        attente = Int(waiting)
        envoyés = Int(sent)
    }
}

/// The dictation key, in the Keychain: never in a file of the outbox or of
/// the settings.
enum Trousseau {
    private static let service = "Loculus Scribe"
    private static let compte = "clé de dictée"

    static func mettre(_ clé: String) {
        let données = Data(clé.utf8)
        let requête: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: compte,
        ]
        SecItemDelete(requête as CFDictionary)
        var ajouter = requête
        ajouter[kSecValueData as String] = données
        SecItemAdd(ajouter as CFDictionary, nil)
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

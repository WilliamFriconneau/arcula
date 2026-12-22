// SPDX-License-Identifier: AGPL-3.0-only
// Calls on this Mac: which app holds the microphone, asked every two seconds.
// Nothing is listened to, only who listens. A call is offered, or recorded by
// itself when the person asked for it.

import SwiftUI
import AppKit
import ServiceManagement
import UserNotifications

@MainActor
final class Appels: NSObject, ObservableObject {
    /// The call that runs, whether recorded or not.
    @Published private(set) var appel: AppDAppel?
    /// The call to offer: not recorded, not set aside.
    @Published private(set) var proposé: AppDAppel?

    private let réunion: Réunion
    private var détection = Détection()
    private var ronde: Timer?

    init(réunion: Réunion) {
        self.réunion = réunion
        super.init()
        réunion.finie = { [weak self] _ in self?.terminé() }
    }

    func surveiller() {
        guard ronde == nil else { return }
        UNUserNotificationCenter.current().delegate = self
        UNUserNotificationCenter.current().setNotificationCategories([
            UNNotificationCategory(
                identifier: Avis.catégorie,
                actions: [UNNotificationAction(identifier: Avis.enregistrer, title: String(localized: "Enregistrer"))],
                intentIdentifiers: []
            ),
        ])
        ronde = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tour() }
        }
    }

    private func tour() {
        guard UserDefaults.standard.bool(forKey: Réglages.faits) else { return }
        for changement in détection.tour(Self.tenants(), ignorées: Préférences.ignorées) {
            switch changement {
            case .début(let app): commence(app)
            case .fin(let app): finit(app)
            }
        }
    }

    private static func tenants() -> [String] {
        #if DEBUG
        // The trials say on this pasteboard who holds the microphone: they
        // run in a sandbox, and share no file with the app.
        if let tableau = ProcessInfo.processInfo.environment["SCRIBE_FAKE_CALL"] {
            return (NSPasteboard(name: .init(tableau)).string(forType: .string) ?? "")
                .split(whereSeparator: \.isNewline).map(String.init)
        }
        #endif
        return SonDuMac.tenants()
    }

    private func commence(_ app: AppDAppel) {
        appel = app
        if réunion.état != .repos {
            réunion.rattacher(app)
        } else if Préférences.automatique {
            réunion.démarrer(app)
            Avis.dire(String(localized: "Réunion \(app.nom) en cours d'enregistrement"))
        } else if Préférences.proposer {
            proposé = app
            Avis.proposer(app)
        }
    }

    private func finit(_ app: AppDAppel) {
        appel = nil
        proposé = nil
        Avis.retirer()
        if réunion.app == app { réunion.arrêter() }
    }

    /// Stopped by hand, or by the silence: the app may keep the microphone,
    /// this call is over.
    private func terminé() {
        détection.écarter()
        appel = nil
        proposé = nil
        Avis.retirer()
    }

    func ignorer() {
        proposé = nil
        Avis.retirer()
    }
}

extension Appels: UNUserNotificationCenterDelegate {
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        let geste = response.actionIdentifier
        await MainActor.run {
            if geste == Avis.enregistrer {
                // The call may be over since.
                if let appel { réunion.démarrer(appel) }
            } else if geste == UNNotificationDefaultActionIdentifier {
                NSApp.activate()
            }
        }
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner]
    }
}

/// The system's notifications: macOS asks once, at the first call.
@MainActor
enum Avis {
    nonisolated static let catégorie = "appel"
    nonisolated static let enregistrer = "enregistrer"

    static func proposer(_ app: AppDAppel) {
        envoyer(
            String(localized: "Appel \(app.nom) en cours"),
            String(localized: "Enregistrer cette réunion pour en faire une note ?"), catégorie
        )
    }

    static func dire(_ titre: String) {
        envoyer(titre, String(localized: "Prévenez les personnes présentes."), "")
    }

    static func retirer() {
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [catégorie])
    }

    private static func envoyer(_ titre: String, _ texte: String, _ genre: String) {
        #if DEBUG
        // No question from the system in the middle of a trial.
        if ProcessInfo.processInfo.environment["SCRIBE_FAKE_CALL"] != nil { return }
        #endif
        let contenu = UNMutableNotificationContent()
        contenu.title = titre
        contenu.body = texte
        contenu.categoryIdentifier = genre
        Task {
            let centre = UNUserNotificationCenter.current()
            guard (try? await centre.requestAuthorization(options: [.alert])) == true else { return }
            try? await centre.add(UNNotificationRequest(identifier: catégorie, content: contenu, trigger: nil))
        }
    }
}

/// What the person chose for the meetings.
enum Préférences {
    static let clefProposer = "proposer-les-appels"
    static let clefAutomatique = "enregistrer-tout-seul"
    static let clefIgnorées = "apps-ignorées"
    static let clefGarder = "garder-l-audio"
    static let clefBarre = "icône-barre-des-menus"

    static var proposer: Bool { lu(clefProposer, true) }
    static var automatique: Bool { lu(clefAutomatique, false) }
    static var garderAudio: Bool { lu(clefGarder, false) }
    static var barre: Bool { lu(clefBarre, true) }

    /// Safari at first: a page there takes the microphone to dictate more
    /// often than to call.
    static var ignorées: Set<String> {
        get { Set(UserDefaults.standard.stringArray(forKey: clefIgnorées) ?? ["Safari"]) }
        set { UserDefaults.standard.set(newValue.sorted(), forKey: clefIgnorées) }
    }

    private static func lu(_ clef: String, _ défaut: Bool) -> Bool {
        // Not a cast: what a launch argument says is a text.
        UserDefaults.standard.object(forKey: clef) == nil ? défaut : UserDefaults.standard.bool(forKey: clef)
    }

    #if DEBUG
    static func recommencer() {
        for clef in [clefProposer, clefAutomatique, clefIgnorées, clefGarder, clefBarre] {
            UserDefaults.standard.removeObject(forKey: clef)
        }
    }
    #endif
}

/// The menu bar's icon: record and stop without the window.
struct MenuDeLaBarre: View {
    @ObservedObject var réunion: Réunion
    @ObservedObject var appels: Appels
    @AppStorage(Réglages.faits) private var faits = false
    @Environment(\.openWindow) private var ouvrirFenêtre

    var body: some View {
        if réunion.état == .enregistre {
            if let app = réunion.app { Text("Réunion \(app.nom)") }
            Button("Arrêter l'enregistrement") { réunion.arrêter() }
        } else {
            if let app = appels.appel { Text("Appel \(app.nom) en cours") }
            Button("Enregistrer une réunion") { réunion.démarrer(appels.appel) }
                .disabled(!faits || réunion.état == .ouverture)
        }
        Divider()
        Button("Ouvrir Loculus Scribe") {
            ouvrirFenêtre(id: "principale")
            NSApp.activate()
        }
        SettingsLink { Text("Réglages…") }
        Divider()
        Button("Quitter Loculus Scribe") { NSApp.terminate(nil) }
    }
}

/// The settings' page for the meetings.
struct PageRéunions: View {
    @EnvironmentObject private var modèle: Modèle
    @AppStorage(Préférences.clefProposer) private var proposer = true
    @AppStorage(Préférences.clefAutomatique) private var automatique = false
    @AppStorage(Préférences.clefGarder) private var garder = false
    @AppStorage(Préférences.clefBarre) private var barre = true
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @State private var ignorées = Préférences.ignorées
    @State private var ouverture = SMAppService.mainApp.status == .enabled

    var body: some View {
        Form {
            Section {
                Toggle("Proposer d'enregistrer quand un appel commence", isOn: $proposer)
                Toggle("Enregistrer les appels automatiquement", isOn: $automatique)
                LabeledContent("Apps surveillées") {
                    Menu(surveillées) {
                        ForEach(AppDAppel.toutes) { app in
                            Toggle(app.nom, isOn: surveillée(app))
                        }
                    }
                    .fixedSize()
                }
            } footer: {
                Text("Scribe regarde quelle app utilise le micro, sans rien écouter. L'enregistrement s'arrête à la fin de l'appel, ou après 3 minutes de silence.")
            }
            Section {
                Toggle("Afficher Scribe dans la barre des menus", isOn: $barre)
                Toggle("Ouvrir Scribe à l'ouverture de session", isOn: $ouverture)
                    .onChange(of: ouverture) { régler(ouverture) }
            } footer: {
                Text("Avec l'icône, Scribe reste ouvert quand vous fermez sa fenêtre et remarque vos appels.")
            }
            if dossierSeul {
                Section {
                    Toggle("Garder l'audio après la transcription", isOn: $garder)
                    LabeledContent("Transcription sur ce Mac") { ÉtatDuModèle() }
                } footer: {
                    if modèle.état != .prêt {
                        Text("Pour transcrire sur ce Mac, Scribe télécharge une fois son modèle de reconnaissance de la parole : \(Modèle.taille), depuis Hugging Face. Vos audios restent sur ce Mac.")
                    }
                }
            } else {
                Section {
                } footer: {
                    Text("La durée de conservation de l'audio se choisit dans les réglages de votre serveur.")
                }
            }
        }
    }

    private var surveillées: String {
        let n = AppDAppel.toutes.count - ignorées.count
        return n == AppDAppel.toutes.count
            ? String(localized: "Toutes") : String(localized: "\(n) sur \(AppDAppel.toutes.count)")
    }

    private func surveillée(_ app: AppDAppel) -> Binding<Bool> {
        Binding {
            !ignorées.contains(app.nom)
        } set: { oui in
            if oui { ignorées.remove(app.nom) } else { ignorées.insert(app.nom) }
            Préférences.ignorées = ignorées
        }
    }

    /// What the system answers is what shows, not what was asked.
    private func régler(_ oui: Bool) {
        let service = SMAppService.mainApp
        guard oui != (service.status == .enabled) else { return }
        if oui { try? service.register() } else { try? service.unregister() }
        ouverture = service.status == .enabled
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
// Calls on this Mac: which app holds the microphone, asked every two seconds.
// Nothing is listened to, only who listens. A call is offered, or recorded by
// itself when the person asked for it.

import SwiftUI
import AppKit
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
            UNNotificationCategory(
                identifier: Avis.catégorieAuto,
                actions: [UNNotificationAction(
                    identifier: Avis.annuler, title: String(localized: "Annuler l’enregistrement"), options: [.destructive]
                )],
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
            // Its one notification comes once the recording really runs.
            réunion.démarrer(app, seule: true)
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
            } else if geste == Avis.annuler {
                réunion.annuler()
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
    nonisolated static let catégorieAuto = "appel-enregistre"
    nonisolated static let annuler = "annuler"

    static func proposer(_ app: AppDAppel) {
        envoyer(
            String(localized: "Appel \(app.nom) en cours"),
            String(localized: "Enregistrer cette réunion pour en faire une note ?"), catégorie
        )
    }

    static func enregistré(_ app: AppDAppel) {
        envoyer(
            String(localized: "Réunion \(app.nom) en cours d’enregistrement"),
            String(localized: "Prévenez les personnes présentes."), catégorieAuto
        )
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
    static let clefBarre = "icone-barre-des-menus"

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
            Button("Arrêter l’enregistrement") { réunion.arrêter() }
            if réunion.seule {
                Button("Annuler l’enregistrement") { réunion.annuler() }
            }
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

// SPDX-License-Identifier: AGPL-3.0-only
// What counts as a call, and when it starts and ends: rules only, over the
// apps that hold the microphone. Appels.swift asks macOS which ones do.

import Foundation

/// An app one can be called in. All its processes count, the helper that
/// plays the sound too.
struct AppDAppel: Equatable, Identifiable {
    enum Rang: Int { case appel, navigateur, système }

    let nom: String
    let préfixes: [String]
    var rang = Rang.appel

    var id: String { nom }

    func est(_ identifiant: String) -> Bool {
        préfixes.contains { identifiant.lowercased().hasPrefix($0.lowercased()) }
    }

    static let toutes: [AppDAppel] = [
        .init(nom: "Teams", préfixes: ["com.microsoft.teams"]),
        .init(nom: "Zoom", préfixes: ["us.zoom"]),
        .init(nom: "Webex", préfixes: ["com.cisco.webexmeetingsapp", "Cisco-Systems.Spark"]),
        .init(nom: "Slack", préfixes: ["com.tinyspeck.slackmacgap"]),
        .init(nom: "WhatsApp", préfixes: ["net.whatsapp.WhatsApp"]),
        .init(nom: "Signal", préfixes: ["org.whispersystems.signal-desktop"]),
        .init(nom: "Discord", préfixes: ["com.hnc.Discord"]),
        .init(nom: "Chrome", préfixes: ["com.google.Chrome"], rang: .navigateur),
        .init(nom: "Edge", préfixes: ["com.microsoft.edgemac"], rang: .navigateur),
        .init(nom: "Arc", préfixes: ["company.thebrowser.Browser"], rang: .navigateur),
        .init(nom: "Firefox", préfixes: ["org.mozilla.firefox"], rang: .navigateur),
        .init(nom: "Safari", préfixes: ["com.apple.Safari", "com.apple.WebKit"], rang: .navigateur),
        // The system's own service holds the microphone for FaceTime and for
        // the calls of an iPhone; another app's call goes before it.
        .init(
            nom: "FaceTime",
            préfixes: ["com.apple.FaceTime", "com.apple.avconferenced", "com.apple.TelephonyUtilities"],
            rang: .système
        ),
    ]

    static func nommée(_ nom: String) -> AppDAppel? {
        toutes.first { $0.nom == nom }
    }
}

/// Follows one call at a time.
struct Détection {
    enum Changement: Equatable { case début(AppDAppel), fin(AppDAppel) }

    /// An app lets the microphone go for a moment, when a headset changes:
    /// the call only ends after this.
    static let répit: TimeInterval = 15

    private(set) var appel: AppDAppel?
    private var silencieuxDepuis: Date?
    /// Apps whose hold on the microphone is no call any more: they start
    /// nothing until they let it go. A service can keep it for hours.
    private var écartées: Set<String> = []

    /// `tenants`: the bundle identifiers that hold the microphone now.
    mutating func tour(_ tenants: [String], ignorées: Set<String> = [], à maintenant: Date = Date()) -> [Changement] {
        let tenues = AppDAppel.toutes.filter { app in tenants.contains(where: app.est) }
        écartées.formIntersection(tenues.map(\.nom))
        let appels = tenues
            .filter { !écartées.contains($0.nom) && !ignorées.contains($0.nom) }
            .sorted { $0.rang.rawValue < $1.rang.rawValue }

        guard let actuel = appel else {
            guard let premier = appels.first else { return [] }
            return commencer(premier)
        }
        if appels.contains(actuel) {
            silencieuxDepuis = nil
            // A real app of calls takes over from the system's service.
            if actuel.rang == .système, let premier = appels.first, premier.rang != .système {
                return [.fin(actuel)] + commencer(premier)
            }
            return []
        }
        // Turned off in the settings, or set aside: nothing to wait for.
        let depuis = silencieuxDepuis ?? maintenant
        silencieuxDepuis = depuis
        guard maintenant.timeIntervalSince(depuis) >= Self.répit || ignorées.contains(actuel.nom) else { return [] }
        appel = nil
        silencieuxDepuis = nil
        return [.fin(actuel)] + (appels.first.map { commencer($0) } ?? [])
    }

    /// The call is over for the person, even if its app keeps the microphone.
    mutating func écarter() {
        if let appel { écartées.insert(appel.nom) }
        appel = nil
        silencieuxDepuis = nil
    }

    private mutating func commencer(_ app: AppDAppel) -> [Changement] {
        appel = app
        silencieuxDepuis = nil
        return [.début(app)]
    }
}

/// The rules of a recording that runs.
enum RèglesDeRéunion {
    /// Both sides silent this long: the meeting is over.
    static let silence: TimeInterval = 3 * 60
    /// The call's side silent this long from the start: its sound may not
    /// come in, and it is said.
    static let sansAppel: TimeInterval = 30
    /// A recording started by hand joins the call that begins within this.
    static let rattachement: TimeInterval = 5 * 60
    /// About three hours of both sides, and room to mix them.
    static let placePourCommencer: Int64 = 3_000_000_000
    static let placePourContinuer: Int64 = 500_000_000

    static func finie(moi: Date, autres: Date, à maintenant: Date) -> Bool {
        maintenant.timeIntervalSince(max(moi, autres)) >= silence
    }
}

/// The files of a recording: one side, and when it starts in milliseconds.
/// A side has several when a headset came or went.
struct Morceau: Equatable {
    enum Côté: String { case moi, appel }

    let côté: Côté
    let décalage: Int

    init(côté: Côté, décalage: Int) {
        self.côté = côté
        self.décalage = max(0, décalage)
    }

    init?(_ nom: String) {
        let parts = nom.split(separator: ".")
        guard parts.count == 2, parts[1] == "caf" else { return nil }
        let mots = parts[0].split(separator: "-")
        guard mots.count == 2, let côté = Côté(rawValue: String(mots[0])), let ms = Int(mots[1]), ms >= 0
        else { return nil }
        self.init(côté: côté, décalage: ms)
    }

    var nom: String { "\(côté.rawValue)-\(décalage).caf" }
}

// SPDX-License-Identifier: AGPL-3.0-only
// Who the app is on the server: signed in by the browser, or with a key. The
// access lives in the Keychain, and the Rust core decides everything about
// it; Swift opens the browser and keeps what comes back.

import SwiftUI
import AuthenticationServices

/// What lets the app in, as the core gave it: kept whole, only the address
/// and what is said to the server are read.
struct Accès {
    let texte: String
    let serveur: String
    let porteur: String
    /// A key, not a sign-in by the browser.
    let parClé: Bool

    init?(texte: String) {
        struct Lu: Decodable {
            let server: String
            let bearer: String
            let refresh: String?
        }
        guard let lu = try? JSONDecoder().decode(Lu.self, from: Data(texte.utf8)) else { return nil }
        self.texte = texte
        serveur = lu.server
        porteur = lu.bearer
        parClé = lu.refresh == nil
    }

    /// The server as a person names it: without `https://`.
    var nom: String {
        guard let url = URL(string: serveur), let hôte = url.host() else { return serveur }
        return url.port.map { "\(hôte):\($0)" } ?? hôte
    }

    func page(_ chemin: String) -> URL? {
        URL(string: serveur + chemin)
    }
}

/// Why it did not work, and what to do about it.
enum Panne: Equatable {
    case code(String)
    case trousseau
    case navigateur

    func texte(_ serveur: String) -> String {
        let nom = serveur.replacing(#/^https?:///#, with: "")
        switch self {
        case .trousseau:
            return String(localized: "Le trousseau du Mac n'a pas pu garder la connexion. Déverrouillez-le, puis réessayez.")
        case .navigateur:
            return String(localized: "La page de connexion n'a pas pu s'ouvrir. Vérifiez votre navigateur par défaut, puis réessayez.")
        case .code(let code):
            switch code {
            case "address":
                return String(localized: "Cette adresse n'est pas valable : elle doit commencer par https://.")
            case "unreachable":
                return String(localized: "\(nom) ne répond pas. Vérifiez votre connexion à Internet, puis réessayez.")
            case "not_scribe":
                return String(localized: "\(nom) répond, mais ce n'est pas un serveur Scribe. Vérifiez l'adresse.")
            case "denied":
                return String(localized: "L'accès a été refusé dans le navigateur. Réessayez et choisissez « Autoriser ».")
            case "no_deposit":
                return String(localized: "Il manque le droit d'ajouter des notes. Réessayez et laissez cette case cochée.")
            case "key":
                return String(localized: "Cette clé n'est pas reconnue. Copiez-la de nouveau, ou créez-en une autre.")
            case "dictation_only":
                return String(localized: "Cette clé ne permet que la dictée. Donnez-lui aussi le droit de déposer des notes, ou créez-en une autre.")
            case "server":
                return String(localized: "\(nom) a un problème. Réessayez dans quelques minutes.")
            default:
                return String(localized: "La connexion n'a pas abouti. Réessayez.")
            }
        }
    }
}

@MainActor
final class Session: ObservableObject {
    /// Where « Se connecter » goes: the service, unless another way is chosen.
    static let adresseParDéfaut =
        UserDefaults.standard.string(forKey: "serveur-par-defaut") ?? "https://scribe.loculus.dev"
    private static let schéma = "dev.scribe.loculus-scribe"
    private static let retour = "dev.scribe.loculus-scribe:/connexion"

    /// What the server said when it was last asked: only an answer makes it
    /// good, never the mere fact of holding an access.
    enum Liaison: Equatable {
        case inconnue, vérification, bonne
        case panne(Panne)
    }

    /// An address as a person says it: without `https://`.
    static func nom(_ adresse: String) -> String {
        adresse.replacing(#/^https?:///#, with: "")
    }

    @Published private(set) var accès: Accès?
    /// The server ended the access: the person has to sign in again. What
    /// waits stays.
    @Published private(set) var finie = false
    @Published private(set) var enCours = false
    @Published private(set) var liaison = Liaison.inconnue
    /// The account the access is for, once the server said it.
    @Published private(set) var compte: String?
    /// How many sign-ins came to their end: closing the page is not one.
    private(set) var arrivées = 0
    /// Another server takes the place of the one at hand: what was sent there
    /// is no longer followed.
    var changement: (() -> Void)?
    /// Which sign-in is under way: the answer to one given up is not kept.
    private var essai = 0
    private var navigateur: Navigateur?
    private var renouvellement: Task<Bool, Never>?
    private var question = 0

    init() {
        accès = Trousseau.lire().map(Self.suivi).flatMap(Accès.init)
        // Everything was set, and the Keychain lost it: say so, do not start over.
        finie = accès == nil && UserDefaults.standard.bool(forKey: Réglages.faits) && !Réglages.modeDossier
    }

    /// The service changed its address: the access goes with it, and nobody
    /// signs in again. It works even when the Keychain does not take it now:
    /// the next launch tries once more.
    private static func suivi(_ texte: String) -> String {
        guard let neuf = Cœur.lireIci(Réponse.self, { scribe_access_moved(texte) })?.access else { return texte }
        _ = Trousseau.mettre(neuf)
        return neuf
    }

    /// Signs in on the server's own page. `nil` when it worked, or when the
    /// person closed the page: that is an answer too.
    func parNavigateur(_ serveur: String) async -> Panne? {
        struct Début: Decodable {
            let url: String?
            let pending: String?
            let error: String?
        }
        let mien = commencer()
        defer { finir(mien) }
        let retour = Self.retour
        guard let début = await Cœur.lire(Début.self, { scribe_sign_in_start(serveur, retour) }) else {
            return .code("")
        }
        guard let page = début.url.flatMap({ URL(string: $0) }), let demande = début.pending else {
            return .code(début.error ?? "")
        }
        guard mien == essai else { return nil }
        let réponse: URL
        do {
            let ouvert = Navigateur()
            navigateur = ouvert
            réponse = try await ouvert.ouvrir(page, Self.schéma)
        } catch let erreur as ASWebAuthenticationSessionError where erreur.code == .canceledLogin {
            return nil
        } catch {
            return mien == essai ? .navigateur : nil
        }
        guard mien == essai else { return nil }
        let adresse = réponse.absoluteString
        return garder(await Cœur.lire(Réponse.self) { scribe_sign_in_finish(demande, adresse) }, mien)
    }

    func parClé(_ serveur: String, _ clé: String) async -> Panne? {
        let mien = commencer()
        defer { finir(mien) }
        return garder(await Cœur.lire(Réponse.self) { scribe_key_access(serveur, clé) }, mien)
    }

    /// The person gives up: whatever still comes back is not kept.
    func annuler() {
        essai += 1
        enCours = false
        navigateur?.fermer()
        navigateur = nil
    }

    private func commencer() -> Int {
        essai += 1
        enCours = true
        return essai
    }

    private func finir(_ mien: Int) {
        if mien == essai { enCours = false }
    }

    /// Before anything is sent: an access about to end is renewed. False when
    /// nothing can be sent now; `finie` says whether it is for good.
    /// One at a time: a renewal ends the access before it, so two at once would
    /// sign the person out.
    func prête(forcer: Bool = false) async -> Bool {
        let avant = accès?.texte
        while let autre = renouvellement { _ = await autre.value }
        // The one just waited for brought the new access.
        if forcer, accès?.texte != avant { return accès != nil && !finie }
        let tâche = Task {
            defer { renouvellement = nil }
            return await renouveler(forcer)
        }
        renouvellement = tâche
        return await tâche.value
    }

    private func renouveler(_ forcer: Bool) async -> Bool {
        guard let ancien = accès, !finie else { return false }
        let texte = ancien.texte
        guard let réponse = await Cœur.lire(Réponse.self, { scribe_access_renew(texte, forcer ? 1 : 0) }) else {
            return false
        }
        // The person left, or came back, meanwhile: this answer is not theirs.
        guard accès?.texte == texte else { return false }
        if réponse.access != nil {
            // The Keychain may refuse: the new access still works until the
            // app closes, and the old one is already over.
            _ = garder(réponse)
            return true
        }
        if réponse.error == "ended" { finie = true }
        return réponse.error == nil
    }

    /// Asks the server whether it still lets the app in, and for whom.
    func vérifier() async {
        guard accès != nil, !finie else { return }
        question += 1
        let mienne = question
        liaison = .vérification
        _ = await prête()
        var lu = await demanderLeCompte()
        // Refused in spite of a good date: ask once for a new access.
        if lu?.error == "key", await prête(forcer: true) { lu = await demanderLeCompte() }
        guard mienne == question else { return }
        if let nom = lu?.account {
            compte = nom
            liaison = .bonne
        } else {
            liaison = .panne(.code(lu?.error ?? ""))
        }
    }

    private struct Compte: Decodable {
        let account: String?
        let error: String?
    }

    private func demanderLeCompte() async -> Compte? {
        guard let texte = accès?.texte else { return nil }
        return await Cœur.lire(Compte.self) { scribe_account(texte) }
    }

    private func oublierLaRéponse() {
        question += 1
        liaison = .inconnue
        compte = nil
    }

    func quitter() {
        guard let texte = accès?.texte else { return }
        Trousseau.effacer()
        accès = nil
        finie = false
        oublierLaRéponse()
        Task.detached { scribe_sign_out(texte) }
    }

    private struct Réponse: Decodable {
        let access: String?
        let error: String?
    }

    /// What a sign-in brought, unless it was given up meanwhile.
    private func garder(_ réponse: Réponse?, _ mien: Int) -> Panne? {
        guard mien == essai else {
            if let texte = réponse?.access { Task.detached { scribe_sign_out(texte) } }
            return nil
        }
        let ancien = accès
        let panne = garder(réponse)
        // Nothing new came: the access at hand stays as it was.
        guard let neuf = accès, neuf.texte == réponse?.access else { return panne }
        arrivées += 1
        oublierLaRéponse()
        if let ancien, ancien.texte != neuf.texte {
            // Its own server ends it: nothing is left open behind. A key is
            // the person's, and stays.
            if !ancien.parClé { Task.detached { scribe_sign_out(ancien.texte) } }
            if ancien.serveur != neuf.serveur { changement?() }
        }
        return panne
    }

    private func garder(_ réponse: Réponse?) -> Panne? {
        guard let texte = réponse?.access, let neuf = Accès(texte: texte) else {
            return .code(réponse?.error ?? "")
        }
        let gardé = Trousseau.mettre(texte)
        // A first access that the Keychain refuses is not one; a renewed one
        // replaces an access the server just ended.
        guard gardé || accès != nil else {
            Task.detached { scribe_sign_out(texte) }
            return .trousseau
        }
        accès = neuf
        finie = false
        return gardé ? nil : .trousseau
    }
}

/// The system's sign-in window. SwiftUI's own way opens it too, but leaves it
/// there when the person gives up in the app.
@MainActor
private final class Navigateur: NSObject, ASWebAuthenticationPresentationContextProviding {
    private var fenêtre: ASWebAuthenticationSession?
    private var suite: CheckedContinuation<URL, Error>?

    func ouvrir(_ page: URL, _ schéma: String) async throws -> URL {
        try await withCheckedThrowingContinuation { suite in
            self.suite = suite
            let fenêtre = ASWebAuthenticationSession(url: page, callback: .customScheme(schéma)) { @Sendable url, erreur in
                Task { @MainActor in self.répondre(url, erreur) }
            }
            fenêtre.presentationContextProvider = self
            self.fenêtre = fenêtre
            if !fenêtre.start() { répondre(nil, nil) }
        }
    }

    func fermer() {
        fenêtre?.cancel()
        répondre(nil, ASWebAuthenticationSessionError(.canceledLogin))
    }

    /// Once only: the system may answer too after `fermer`.
    private func répondre(_ url: URL?, _ erreur: Error?) {
        if let url {
            suite?.resume(returning: url)
        } else {
            suite?.resume(throwing: erreur ?? ASWebAuthenticationSessionError(.presentationContextInvalid))
        }
        suite = nil
        fenêtre = nil
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        NSApp.keyWindow ?? NSApp.mainWindow ?? NSApp.windows.first ?? ASPresentationAnchor()
    }
}

/// The core's calls that answer a text: off the main thread, read, and given
/// back.
enum Cœur {
    static func lire<T: Decodable>(_ type: T.Type, _ appel: @escaping () -> UnsafeMutablePointer<CChar>?) async -> T? {
        await withCheckedContinuation { suite in
            DispatchQueue.global(qos: .userInitiated).async { suite.resume(returning: lireIci(type, appel)) }
        }
    }

    static func lireIci<T: Decodable>(_ type: T.Type, _ appel: () -> UnsafeMutablePointer<CChar>?) -> T? {
        guard let texte = appel() else { return nil }
        defer { scribe_text_free(texte) }
        return try? JSONDecoder().decode(type, from: Data(String(cString: texte).utf8))
    }
}

/// The access, in the Keychain: never in a file. Every status the Keychain
/// reports is checked: what did not land is not kept.
enum Trousseau {
    private static let requête: [String: Any] = [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: "Loculus Scribe",
        kSecAttrAccount as String: "connexion",
    ]

    static func mettre(_ accès: String) -> Bool {
        let valeur = [kSecValueData as String: Data(accès.utf8)]
        let état = SecItemUpdate(requête as CFDictionary, valeur as CFDictionary)
        guard état == errSecItemNotFound else { return état == errSecSuccess }
        return SecItemAdd(requête.merging(valeur) { $1 } as CFDictionary, nil) == errSecSuccess
    }

    static func lire() -> String? {
        var résultat: AnyObject?
        let lecture = requête.merging([kSecReturnData as String: true]) { $1 }
        guard SecItemCopyMatching(lecture as CFDictionary, &résultat) == errSecSuccess,
              let données = résultat as? Data else { return nil }
        return String(data: données, encoding: .utf8)
    }

    static func effacer() {
        SecItemDelete(requête as CFDictionary)
    }
}

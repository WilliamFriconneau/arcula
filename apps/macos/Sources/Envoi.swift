// SPDX-License-Identifier: AGPL-3.0-only
// The audios on their way to the server, one line each: sent, transcribed,
// then a note to open. The Rust core keeps, sends and follows; this shows it
// and decides when to try again.

import SwiftUI
import AppKit
import AuthenticationServices

/// One audio, as the core tells it.
struct Fichier: Decodable, Identifiable, Equatable {
    enum État: String, Decodable {
        case waiting, sending, refused, transcribing, ready, failed
    }

    let id: String
    let source_name: String
    let state: État
    let reason: String
    let detail: String
    let progress: Double
    let sent_at: Double
    let note: String?

    /// It has not left this Mac yet.
    var attend: Bool { [.waiting, .sending, .refused].contains(state) }
}

/// Where it stands, in words: on its line, said when it changes, and in
/// a shortcut that stops.
extension Fichier {
    var explication: String {
        switch state {
        case .sending:
            return String(localized: "Envoi en cours")
        case .waiting:
            switch reason {
            case "unreachable":
                return String(localized: "En attente : le serveur ne répond pas. L'envoi reprendra tout seul.")
            case "server":
                return String(localized: "En attente : le serveur a un problème. L'envoi reprendra tout seul.")
            default:
                return String(localized: "En attente d'envoi")
            }
        case .refused:
            switch reason {
            case "unauthorized":
                return String(localized: "En attente : la connexion a expiré.")
            case "dictation_only":
                return String(localized: "Refusé : votre clé ne permet que la dictée.")
            case "too_large":
                return String(localized: "Refusé : le fichier dépasse la taille acceptée par le serveur.")
            case "unreadable":
                return String(localized: "Illisible : la copie gardée sur ce Mac est abîmée. Supprimez-la, puis déposez le fichier de nouveau.")
            case "local":
                return String(localized: "En attente : ce Mac n'a plus la place d'écrire. Libérez de l'espace, puis réessayez.")
            default:
                return String(localized: "Le serveur n'a pas pu prendre ce fichier. L'envoi reprendra tout seul.")
            }
        case .transcribing:
            return Date().timeIntervalSince1970 - sent_at < 30 * 60
                ? String(localized: "Transcription en cours")
                : String(localized: "La transcription prend plus de temps que prévu. Elle continue sur le serveur.")
        case .ready:
            return String(localized: "Note prête")
        case .failed:
            switch reason {
            case "no_speech":
                return String(localized: "Pas de note : aucune parole dans cet enregistrement.")
            case "forgotten":
                return String(localized: "Le serveur ne retrouve plus cet envoi. Déposez le fichier de nouveau.")
            default:
                return String(localized: "Pas de note : le serveur n'a pas pu transcrire ce fichier. Vérifiez qu'il s'écoute bien, puis déposez-le de nouveau.")
            }
        }
    }
}

@MainActor
final class Envoi: ObservableObject {
    @Published private(set) var fichiers: [Fichier] = []
    @Published private(set) var enCours = false
    @Published var échec: String?
    /// The lines picked in the list: the menu bar acts on them too.
    @Published var choix = Set<Fichier.ID>()

    var attente: Int { fichiers.filter(\.attend).count }
    var choisis: [Fichier] { fichiers.filter { choix.contains($0.id) } }
    /// A file is leaving: closing the window must not stop it.
    var part: Bool { enCours && attente > 0 }

    private static let premierDélai: TimeInterval = 60
    private static let délaiMax: TimeInterval = 30 * 60
    private let session: Session
    private var délai = Envoi.premierDélai
    private var prochainEnvoi = Date.distantPast
    private var débutSuivi = Date.distantPast
    private var réveil: Task<Void, Never>?
    /// What was last said of each file: once is enough.
    private var dit: [Fichier.ID: String]?
    /// Something came in while a round was running: that round did not see it.
    private var encore = false
    /// The outbox has one hand at a time.
    private let file = DispatchQueue(label: "dev.scribe.loculus-scribe.envoi", qos: .userInitiated)

    init(session: Session) {
        self.session = session
        session.changement = { [weak self] in self?.changerDeServeur() }
        rafraîchir()
    }

    /// Everything that waits tries now: something came in, the person asked,
    /// or signed in again.
    func relancer() {
        délai = Self.premierDélai
        prochainEnvoi = .distantPast
        débutSuivi = Date()
        guard !enCours else {
            encore = true
            return
        }
        réveil?.cancel()
        Task { await tour() }
    }

    /// The audio is read and written whole: a long file must not freeze the
    /// screen.
    func garder(_ urls: [URL]) {
        let outbox = Endroit.outbox
        Task {
            // Not the send's queue: an audio is safe even while another leaves.
            let échecs = await Task.detached(priority: .userInitiated) {
                urls.compactMap { Audio.refus($0) ?? Self.mettre($0, outbox) }
            }.value
            échec = échecs.isEmpty ? nil : échecs.joined(separator: "\n")
            rafraîchir()
            relancer()
        }
    }

    /// One audio, for a shortcut: kept, then followed until it left or cannot.
    /// A shortcut must end: a long send goes on after it.
    func déposer(_ url: URL) async throws -> String {
        rafraîchir()
        let avant = Set(fichiers.map(\.id))
        let outbox = Endroit.outbox
        if let raison = await Task.detached(priority: .userInitiated, operation: { Self.mettre(url, outbox) }).value {
            throw ÉchecRaccourci(texte: raison)
        }
        rafraîchir()
        let titre = url.deletingPathExtension().lastPathComponent
        let neuf = fichiers.first { !avant.contains($0.id) && $0.source_name == url.lastPathComponent }?.id
        relancer()
        let limite = Date().addingTimeInterval(20)
        repeat {
            try await Task.sleep(for: .milliseconds(300))
        } while enCours && Date() < limite && fichiers.contains { $0.id == neuf && [.waiting, .sending].contains($0.state) }
        rafraîchir()
        let fichier = fichiers.first { $0.id == neuf }
        if session.accès == nil || session.finie || fichier?.reason == "unauthorized" {
            throw ÉchecRaccourci(texte: String(localized: "La connexion a expiré. « \(titre) » est gardé sur ce Mac et partira après votre reconnexion dans Loculus Scribe."))
        }
        switch fichier?.state {
        case .refused, .failed:
            throw ÉchecRaccourci(texte: "« \(titre) » : \(fichier?.explication ?? "")")
        case .sending:
            return String(localized: "L'envoi de « \(titre) » continue.")
        case .waiting:
            return String(localized: "« \(titre) » est gardé sur ce Mac : le serveur ne peut pas le prendre pour l'instant. Il partira quand Loculus Scribe sera ouvert et que le serveur répondra.")
        default:
            return String(localized: "« \(titre) » est envoyé. Scribe en fait une note.")
        }
    }

    /// `nil` when the audio is safe in the outbox.
    private nonisolated static func mettre(_ url: URL, _ outbox: String) -> String? {
        let titre = url.deletingPathExtension().lastPathComponent
        switch scribe_keep_audio(outbox, url.path, titre) {
        case 0: return nil
        case 1: return String(localized: "« \(titre) » est vide : ce n'est pas un audio.")
        default: return String(localized: "« \(titre) » n'a pas pu être lu ou copié. Vérifiez le fichier et la place sur le disque.")
        }
    }

    func retirer(_ fichier: Fichier) {
        let outbox = Endroit.outbox
        if scribe_outbox_remove(outbox, fichier.id) != 0 {
            échec = String(localized: "« \(fichier.source_name) » n'a pas pu être retiré.")
        }
        rafraîchir()
    }

    /// The server is left: only what waits stays, after the round under way.
    func quitter() {
        réveil?.cancel()
        let outbox = Endroit.outbox
        Task {
            _ = await surLaFile { scribe_outbox_leave(outbox) }
            rafraîchir()
        }
    }

    /// Another server takes over: it knows nothing of what the first one took,
    /// and gets what still waits. Queued at once, ahead of any question to it.
    private func changerDeServeur() {
        réveil?.cancel()
        let outbox = Endroit.outbox
        file.async {
            _ = scribe_outbox_leave(outbox)
            Task { @MainActor in
                self.rafraîchir()
                self.relancer()
            }
        }
    }

    func ouvrir(_ fichier: Fichier) {
        guard let note = fichier.note, let page = session.accès?.page("/app/note/\(note)") else { return }
        NSWorkspace.shared.open(page)
    }

    func rafraîchir() {
        let outbox = Endroit.outbox
        let lus = Cœur.lireIci([Fichier].self) { scribe_outbox_items(outbox) }
        #if DEBUG
        if let montrés = Self.montrés {
            fichiers = montrés
            return
        }
        #endif
        guard let lus else { return }
        annoncer(lus)
        if lus != fichiers {
            fichiers = lus
            choix.formIntersection(lus.map(\.id))
        }
    }

    #if DEBUG
    /// The trial shows the states a healthy server never gives.
    private static let montrés = ProcessInfo.processInfo.environment["SCRIBE_FICHIERS_MONTRES"]
        .flatMap { try? JSONDecoder().decode([Fichier].self, from: Data($0.utf8)) }
    #endif

    /// A note is ready, or a file needs the person: said once, never for what
    /// was already there at launch.
    private func annoncer(_ lus: [Fichier]) {
        let finis = lus.filter { [.ready, .failed, .refused].contains($0.state) }
        for fichier in finis where dit != nil && dit?[fichier.id] != fichier.explication {
            Annonce.dire("\(fichier.source_name). \(fichier.explication)")
        }
        var suite = (dit ?? [:]).filter { ancien in lus.contains { $0.id == ancien.key } }
        for fichier in finis { suite[fichier.id] = fichier.explication }
        dit = suite
    }

    /// One round: send what waits, then ask about what was sent.
    private func tour() async {
        guard !enCours, !Réglages.modeDossier else { return }
        enCours = true
        // The core says how much of a file went: read it while it goes.
        let regard = Task {
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(500))
                rafraîchir()
            }
        }
        repeat {
            encore = false
            rafraîchir()
            if attente > 0, Date() >= prochainEnvoi { await envoyer() }
            if fichiers.contains(where: { $0.state == .transcribing }) { await suivre() }
        } while encore
        regard.cancel()
        enCours = false
        rafraîchir()
        programmer()
        Veille.partir()
    }

    private func envoyer() async {
        if await session.prête() {
            await pousser()
            // Refused in spite of a good date: ask once for a new access.
            let refusée = fichiers.contains { $0.state == .refused && $0.reason == "unauthorized" }
            if refusée, await session.prête(forcer: true) { await pousser() }
        }
        if attente == 0 {
            délai = Self.premierDélai
        } else {
            prochainEnvoi = Date().addingTimeInterval(délai)
            délai = min(délai * 2, Self.délaiMax)
        }
    }

    private func pousser() async {
        guard let accès = session.accès else { return }
        let outbox = Endroit.outbox
        _ = await surLaFile { scribe_flush(outbox, accès.serveur, accès.porteur) }
        rafraîchir()
    }

    private func suivre() async {
        guard await session.prête(), let accès = session.accès else { return }
        let outbox = Endroit.outbox
        _ = await surLaFile { scribe_follow(outbox, accès.serveur, accès.porteur) }
        rafraîchir()
    }

    /// Close looks while a note is about to come, wider ones after.
    private func programmer() {
        guard session.accès != nil, !session.finie else { return }
        var attendre: [TimeInterval] = []
        if attente > 0 { attendre.append(max(1, prochainEnvoi.timeIntervalSinceNow)) }
        if fichiers.contains(where: { $0.state == .transcribing }) {
            attendre.append(Date().timeIntervalSince(débutSuivi) < 120 ? 3 : 20)
        }
        guard let secondes = attendre.min() else { return }
        réveil?.cancel()
        réveil = Task { [weak self] in
            try? await Task.sleep(for: .seconds(secondes))
            guard !Task.isCancelled else { return }
            // A round of its own: the next one cancels this wait, not itself.
            Task { await self?.tour() }
        }
    }

    private func surLaFile<T>(_ appel: @escaping () -> T) async -> T {
        await withCheckedContinuation { suite in
            file.async { suite.resume(returning: appel()) }
        }
    }
}

/// The main screen with a server.
struct ServeurView: View {
    @EnvironmentObject private var session: Session
    @EnvironmentObject private var envoi: Envoi
    @State private var àSupprimer: [Fichier] = []
    @State private var reconnexion = false
    @State private var panne: Panne?
    @State private var connexion: Task<Void, Never>?

    var body: some View {
        Group {
            if envoi.fichiers.isEmpty {
                ChoisirUnFichier(suite: String(localized: "Scribe en fera une note écrite, que vous pourrez ouvrir ici dès qu'elle est prête."), principale: !session.finie) { choisir() }
            } else {
                List(envoi.fichiers, selection: $envoi.choix) { fichier in
                    LigneFichier(fichier: fichier, supprimer: { retirer([fichier]) })
                }
                .contextMenu(forSelectionType: Fichier.ID.self) { ids in
                    menu(envoi.fichiers.filter { ids.contains($0.id) })
                } primaryAction: { ids in
                    envoi.fichiers.filter { ids.contains($0.id) }.forEach(envoi.ouvrir)
                }
                .onDeleteCommand { retirer(envoi.choisis) }
            }
        }
        // The bar below the title, not above the words in the middle.
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .safeAreaInset(edge: .top, spacing: 0) {
            if session.finie { expirée }
        }
        .toolbar {
            if !envoi.fichiers.isEmpty {
                // The microphone's button comes beside this one.
                ToolbarItem(placement: .primaryAction) {
                    Button("Choisir un fichier…", systemImage: "plus") { choisir() }
                        .help("Choisir un fichier audio")
                }
            }
        }
        .modifier(Dépôt { envoi.garder($0) })
        .alert("Un fichier n'a pas été pris", isPresented: échoué) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(envoi.échec ?? "")
        }
        .confirmationDialog("Supprimer l'envoi ?", isPresented: suppression, presenting: àSupprimer) { fichiers in
            Button("Supprimer", role: .destructive) { fichiers.forEach(envoi.retirer) }
            Button("Annuler", role: .cancel) {}
        } message: { fichiers in
            if fichiers.count == 1 {
                Text("« \(fichiers[0].source_name) » ne partira pas. Votre fichier d'origine n'est pas touché.")
            } else {
                Text("Ces fichiers ne partiront pas : \(fichiers.count). Vos fichiers d'origine ne sont pas touchés.")
            }
        }
        .sheet(isPresented: $reconnexion) {
            AutreMéthode(adresse: session.accès?.serveur ?? "")
        }
        .onChange(of: session.finie) { _, finie in
            if !finie { envoi.relancer() }
        }
        .onAppear { envoi.relancer() }
    }

    /// The access ended: the only thing to do, above what waits.
    private var expirée: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label("La connexion a expiré. Vos fichiers sont conservés ici.", systemImage: "exclamationmark.triangle.fill")
                    .symbolRenderingMode(.multicolor)
                Spacer()
                if session.enCours {
                    ProgressView().controlSize(.small)
                    Button("Annuler", role: .cancel) {
                        session.annuler()
                        connexion?.cancel()
                    }
                } else {
                    // Which server it was may be lost with the access.
                    if session.accès == nil {
                        Button("Un autre serveur…") { reconnexion = true }
                    }
                    Button("Se reconnecter") { reconnecter() }
                        .buttonStyle(.borderedProminent)
                }
            }
            if let panne { MotifPanne(texte: panne.texte(adresse)) }
        }
        .padding(12)
        .background(.bar)
    }

    private var adresse: String { session.accès?.serveur ?? Session.adresseParDéfaut }

    private func reconnecter() {
        panne = nil
        if session.accès?.parClé == true {
            reconnexion = true
        } else {
            connexion = Task { panne = await session.parNavigateur(adresse) }
        }
    }

    @ViewBuilder
    private func menu(_ fichiers: [Fichier]) -> some View {
        if fichiers.contains(where: { $0.note != nil }) {
            Button("Ouvrir la note") { fichiers.forEach(envoi.ouvrir) }
        }
        if fichiers.contains(where: \.attend) {
            Button("Envoyer maintenant") { envoi.relancer() }
                .disabled(envoi.enCours)
            Button("Supprimer l'envoi…", role: .destructive) { retirer(fichiers) }
                .disabled(fichiers.allSatisfy { $0.state == .sending })
        } else if !fichiers.isEmpty {
            Button("Retirer de la liste") { retirer(fichiers) }
        }
    }

    /// What never left is asked about; the line of a sent one just goes.
    private func retirer(_ fichiers: [Fichier]) {
        fichiers.filter { !$0.attend }.forEach(envoi.retirer)
        àSupprimer = fichiers.filter { $0.attend && $0.state != .sending }
    }

    private func choisir() {
        let audios = Audio.choisir()
        if !audios.isEmpty { envoi.garder(audios) }
    }

    private var échoué: Binding<Bool> {
        Binding(get: { envoi.échec != nil }, set: { if !$0 { envoi.échec = nil } })
    }

    private var suppression: Binding<Bool> {
        Binding(get: { !àSupprimer.isEmpty }, set: { if !$0 { àSupprimer = [] } })
    }
}

/// One audio: its name, where it stands, and what can be done about it.
struct LigneFichier: View {
    let fichier: Fichier
    let supprimer: () -> Void
    @EnvironmentObject private var session: Session
    @EnvironmentObject private var envoi: Envoi

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            symbole
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 3) {
                Text(fichier.source_name)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(fichier.explication)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    // The server's own words, for who has to repair it.
                    .help(fichier.state == .failed ? fichier.detail : "")
                if fichier.state == .sending {
                    ProgressView(value: fichier.progress)
                        .accessibilityLabel("Envoi")
                }
            }
            Spacer(minLength: 8)
            action
        }
        .padding(.vertical, 4)
    }

    /// Words say the state; the symbol only helps the eye.
    @ViewBuilder
    private var symbole: some View {
        switch fichier.state {
        case .sending, .transcribing:
            ProgressView().controlSize(.small).accessibilityHidden(true)
        case .waiting:
            Image(systemName: "clock").foregroundStyle(.secondary).accessibilityHidden(true)
        case .ready:
            Image(systemName: "checkmark.circle.fill").symbolRenderingMode(.multicolor).accessibilityHidden(true)
        case .refused, .failed:
            Image(systemName: "exclamationmark.triangle.fill").symbolRenderingMode(.multicolor).accessibilityHidden(true)
        }
    }

    @ViewBuilder
    private var action: some View {
        switch (fichier.state, fichier.reason) {
        case (.ready, _):
            Button("Ouvrir la note") { envoi.ouvrir(fichier) }
                .accessibilityLabel("Ouvrir la note de \(fichier.source_name)")
                .accessibilityIdentifier("ouvrir-la-note")
        case (.refused, "dictation_only"):
            if let page = session.accès?.page("/voice") {
                Button("Modifier les droits de la clé") { NSWorkspace.shared.open(page) }
            }
        case (.refused, "too_large"), (.refused, "unreadable"):
            Button("Supprimer…", action: supprimer)
                .accessibilityLabel("Supprimer l'envoi de \(fichier.source_name)")
        case (.failed, _):
            Button("Retirer", action: supprimer)
                .accessibilityLabel("Retirer \(fichier.source_name) de la liste")
        case (.waiting, let raison) where !raison.isEmpty && !session.finie, (.refused, let raison) where !session.finie && raison != "unauthorized":
            Button("Réessayer") { envoi.relancer() }
                .disabled(envoi.enCours)
                .accessibilityLabel("Réessayer l'envoi de \(fichier.source_name)")
        default:
            EmptyView()
        }
    }
}

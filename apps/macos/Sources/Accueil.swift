// SPDX-License-Identifier: AGPL-3.0-only
// The first screen: where the notes will live. Three places, side by side,
// each saying where the notes and the audio go and who transcribes. The
// settings show the same three (Reglages.swift).

import SwiftUI
import AppKit

struct Accueil: View {
    var body: some View {
        VStack(spacing: 0) {
            VStack(spacing: 6) {
                Image(nsImage: NSApplication.shared.applicationIconImage)
                    .resizable()
                    .frame(width: 72, height: 72)
                    .accessibilityHidden(true)
                Text("Loculus Scribe")
                    .font(.largeTitle.bold())
                Text("Transforme vos enregistrements audio en notes écrites.")
                    .font(.title3)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
            }
            .padding(.top, 20)
            .padding(.horizontal, 32)
            Form { Lieux() }
                .formStyle(.grouped)
        }
        .frame(maxWidth: 640, maxHeight: .infinity)
    }
}

/// Where the notes live: a folder of this Mac, the person's Scribe server, or
/// another one. The place in use is marked; the others are one button away.
struct Lieux: View {
    private enum Lieu { case mac, scribe, autre }

    @EnvironmentObject private var session: Session
    @EnvironmentObject private var envoi: Envoi
    @AppStorage(Réglages.faits) private var faits = false
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @AppStorage(Réglages.dossierMarkdown) private var dossier = ""
    @State private var échec: Panne?
    @State private var autreMéthode = false
    @State private var remplacer = false
    @State private var connexion: Task<Void, Never>?

    var body: some View {
        Section {
            ligne(.mac, "Sur ce Mac", "laptopcomputer") {
                Text("Vos notes et vos audios vont dans un dossier de votre choix. Ce Mac transcrit, rien n’est envoyé.")
                if utilisé == .mac {
                    Text("Dossier : \(FileManager.default.displayName(atPath: dossier))")
                        .help(dossier)
                }
            } actions: {
                utilisé == .mac
                    ? Button("Changer…") { choisirUnDossier() }
                    : Button("Choisir un dossier…") { choisirUnDossier() }
            }
            ligne(.scribe, "Mon serveur Scribe", "server.rack") {
                Text("L’audio part sur \(Session.nom(Session.adresseParDéfaut)), qui le transcrit. Vos notes y sont gardées.")
                if enLigne {
                    Text("Terminez la connexion dans le navigateur.")
                }
                if let échec {
                    MotifPanne(texte: échec.texte(Session.adresseParDéfaut), côté: .leading)
                        .foregroundStyle(.primary)
                }
            } actions: {
                if enLigne {
                    ProgressView().controlSize(.small)
                    Button("Annuler", role: .cancel) {
                        session.annuler()
                        connexion?.cancel()
                    }
                } else if utilisé != .scribe {
                    if connecté == .scribe, !session.finie {
                        Button("Utiliser") { Réglages.utiliserServeur() }
                    } else {
                        Button("Se connecter") {
                            if connecté == .autre { remplacer = true } else { connecter() }
                        }
                        .confirmationDialog("Changer de serveur ?", isPresented: $remplacer) {
                            Button("Se connecter") { connecter() }
                            Button("Annuler", role: .cancel) {}
                        } message: {
                            Text(Changement.suite(session.accès?.nom ?? "", envoi.attente))
                        }
                    }
                }
            }
            ligne(.autre, "Un autre serveur", "network") {
                Text("L’audio part à l’adresse que vous indiquez. Ce serveur le transcrit et garde vos notes.")
                if connecté == .autre, let accès = session.accès {
                    Text("Adresse : \(accès.nom)")
                }
            } actions: {
                if connecté == .autre, utilisé != .autre, !session.finie {
                    Button("Utiliser") { Réglages.utiliserServeur() }
                }
                connecté == .autre
                    ? Button("Changer…") { saisirUneAdresse() }
                    : Button("Saisir l’adresse…") { saisirUneAdresse() }
            }
        } header: {
            Text("Où garder vos notes ?")
        } footer: {
            if utilisé != .scribe, utilisé != .autre, envoi.attente > 0 {
                Text("Fichiers qui attendent un serveur : \(envoi.attente). Ils partiront à la prochaine connexion.")
            }
        }
        .sheet(isPresented: $autreMéthode) { AutreMéthode(adresse: "") }
    }

    /// Where the audios go now; `nil` until the person has chosen.
    private var utilisé: Lieu? {
        guard faits else { return nil }
        return dossierSeul ? .mac : connecté
    }

    private var connecté: Lieu? {
        session.accès.map { $0.serveur == Session.adresseParDéfaut ? .scribe : .autre }
    }

    /// The browser is open for the first server, not for the sheet's.
    private var enLigne: Bool { session.enCours && !autreMéthode }

    private func ligne(
        _ lieu: Lieu, _ titre: LocalizedStringKey, _ symbole: String,
        @ViewBuilder détails: () -> some View, @ViewBuilder actions: () -> some View
    ) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: symbole)
                .font(.title2)
                .foregroundStyle(.tint)
                .frame(width: 32)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Text(titre).font(.headline)
                    if utilisé == lieu {
                        Label("Utilisé", systemImage: "checkmark.circle.fill")
                            .symbolRenderingMode(.multicolor)
                            .font(.callout)
                    }
                }
                VStack(alignment: .leading, spacing: 4, content: détails)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            HStack(spacing: 8, content: actions)
                .fixedSize()
                .disabled(enLigne && lieu != .scribe)
        }
        .padding(.vertical, 6)
    }

    private func choisirUnDossier() {
        échec = nil
        if let choisi = Dossier.choisir() { Réglages.utiliserDossier(choisi) }
    }

    private func saisirUneAdresse() {
        échec = nil
        autreMéthode = true
    }

    private func connecter() {
        échec = nil
        connexion = Task {
            let avant = session.arrivées
            échec = await session.parNavigateur(Session.adresseParDéfaut)
            if session.arrivées != avant { Réglages.utiliserServeur() }
        }
    }
}

/// What becomes of the notes and of the waiting files with another server.
enum Changement {
    static func suite(_ ancien: String, _ attente: Int) -> String {
        attente == 0
            ? String(localized: "Vos notes restent sur \(ancien). Les prochains fichiers iront sur le nouveau serveur.")
            : String(localized: "Vos notes restent sur \(ancien). Les fichiers en attente (\(attente)) et les prochains iront sur le nouveau serveur.")
    }
}

/// A failure, in words and with a symbol: never by colour alone, and said to
/// who does not see it come.
struct MotifPanne: View {
    let texte: String
    var côté = Alignment.center

    var body: some View {
        Label(texte, systemImage: "exclamationmark.triangle.fill")
            .symbolRenderingMode(.multicolor)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: 420, alignment: côté)
            .onAppear { Annonce.dire(texte) }
    }
}

/// What changes on its own is said by VoiceOver too.
enum Annonce {
    static func dire(_ texte: String) {
        AccessibilityNotification.Announcement(texte).post()
    }
}

/// Another server, or a key instead of the browser. An empty address asks for
/// one; a given one is signed in to again.
struct AutreMéthode: View {
    private enum Champ { case adresse, clé }

    @EnvironmentObject private var session: Session
    @EnvironmentObject private var envoi: Envoi
    @Environment(\.dismiss) private var fermer
    @State private var adresse: String
    @State private var clé = ""
    @FocusState private var champ: Champ?
    @State private var échec: Panne?
    @State private var connexion: Task<Void, Never>?
    private let nouvelle: Bool

    init(adresse: String) {
        _adresse = State(initialValue: adresse)
        nouvelle = adresse.isEmpty
    }

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section {
                    TextField("Adresse du serveur", text: $adresse, prompt: Text(verbatim: "https://scribe.example.net"))
                        .textFieldStyle(.roundedBorder)
                        .focused($champ, equals: .adresse)
                    // Bordered: an empty field must show where to type.
                    SecureField("Clé (facultative)", text: $clé)
                        .textFieldStyle(.roundedBorder)
                        .focused($champ, equals: .clé)
                    if let échec { MotifPanne(texte: échec.texte(saisie), côté: .leading) }
                } header: {
                    nouvelle ? Text("Un autre serveur") : Text("Se reconnecter")
                } footer: {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Sans clé, la connexion se fait dans le navigateur. Avec une clé, choisissez « dictée et dépôt de notes » en la créant.")
                        if let ancien = session.accès, nouvelle {
                            Text(Changement.suite(ancien.nom, envoi.attente))
                        }
                        if let page = pageDesClés {
                            Link("Créer une clé sur \(page.host() ?? "")", destination: page)
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .defaultFocus($champ, nouvelle ? .adresse : .clé)
            .disabled(session.enCours)
            HStack {
                if session.enCours {
                    ProgressView().controlSize(.small)
                    if clé.isEmpty { Text("Terminez la connexion dans le navigateur.").foregroundStyle(.secondary) }
                }
                Spacer()
                Button("Annuler", role: .cancel) {
                    session.annuler()
                    connexion?.cancel()
                    fermer()
                }
                    .keyboardShortcut(.cancelAction)
                Button("Se connecter") { connecter() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(saisie.isEmpty || session.enCours)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 14)
        }
        .frame(width: 480)
        .fixedSize(horizontal: false, vertical: true)
    }

    private var saisie: String {
        adresse.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var pageDesClés: URL? {
        let base = saisie.contains("://") ? saisie : "https://" + saisie
        guard let url = URL(string: base), url.host()?.isEmpty == false else { return nil }
        return url.appending(path: "voice")
    }

    private func connecter() {
        échec = nil
        connexion = Task {
            let avant = session.arrivées
            let secret = clé.trimmingCharacters(in: .whitespacesAndNewlines)
            échec = secret.isEmpty
                ? await session.parNavigateur(saisie)
                : await session.parClé(saisie, secret)
            guard session.arrivées != avant else { return }
            Réglages.utiliserServeur()
            if échec == nil { fermer() }
        }
    }
}

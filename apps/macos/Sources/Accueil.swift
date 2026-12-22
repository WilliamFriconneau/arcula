// SPDX-License-Identifier: AGPL-3.0-only
// The first screen: what the app is for, and one button to get in. A folder
// without a server, or another server and its key, are there for who looks
// for them.

import SwiftUI
import AppKit
import AuthenticationServices

struct Accueil: View {
    @EnvironmentObject private var session: Session
    @Environment(\.webAuthenticationSession) private var navigateur
    @State private var échec: Panne?
    @State private var autreMéthode = false
    @State private var connexion: Task<Void, Never>?

    var body: some View {
        VStack(spacing: 12) {
            Spacer(minLength: 0)
            Image(nsImage: NSApplication.shared.applicationIconImage)
                .resizable()
                .frame(width: 112, height: 112)
                .accessibilityHidden(true)
            Text("Loculus Scribe")
                .font(.largeTitle.bold())
            Text("Transforme vos enregistrements audio en notes écrites.")
                .font(.title3)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            suite
                .padding(.top, 12)
            Spacer(minLength: 0)
        }
        .padding(32)
        .sheet(isPresented: $autreMéthode) {
            AutreMéthode(adresse: Session.adresseParDéfaut)
        }
    }

    /// One main action at a time.
    @ViewBuilder
    private var suite: some View {
        if let accès = session.accès {
            Label("Connecté à \(accès.nom)", systemImage: "checkmark.circle.fill")
                .symbolRenderingMode(.multicolor)
            Button("Continuer") { Réglages.utiliserServeur() }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .keyboardShortcut(.defaultAction)
        } else if session.enCours, !autreMéthode {
            ProgressView().controlSize(.small)
            Text("Terminez la connexion dans la fenêtre du navigateur.")
                .foregroundStyle(.secondary)
            Button("Annuler", role: .cancel) {
                session.annuler()
                connexion?.cancel()
            }
            .keyboardShortcut(.cancelAction)
        } else {
            if let échec {
                MotifPanne(texte: échec.texte(Session.adresseParDéfaut))
            }
            Button("Se connecter") { connecter() }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .keyboardShortcut(.defaultAction)
            Text("Serveur : \(Session.nom(Session.adresseParDéfaut))")
                .font(.callout)
                .foregroundStyle(.secondary)
            HStack(spacing: 20) {
                Button("Utiliser un dossier sur ce Mac…") {
                    if let choisi = Dossier.choisir() { Réglages.utiliserDossier(choisi) }
                }
                Button("Autre serveur ou clé…") {
                    échec = nil
                    autreMéthode = true
                }
            }
            .buttonStyle(.link)
            .padding(.top, 8)
            Text("Dans un dossier, vos audios sont rangés sans être transcrits.")
                .font(.callout)
                .foregroundStyle(.secondary)
        }
    }

    private func connecter() {
        échec = nil
        connexion = Task { échec = await session.parNavigateur(Session.adresseParDéfaut, navigateur) }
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

/// Another server, or a key instead of the browser.
struct AutreMéthode: View {
    @EnvironmentObject private var session: Session
    @Environment(\.webAuthenticationSession) private var navigateur
    @Environment(\.dismiss) private var fermer
    @State var adresse: String
    @State private var clé = ""
    @State private var échec: Panne?
    @State private var connexion: Task<Void, Never>?

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section {
                    TextField("Adresse du serveur", text: $adresse, prompt: Text(verbatim: "https://scribe.example.net"))
                    SecureField("Clé (facultative)", text: $clé)
                    if let échec { MotifPanne(texte: échec.texte(saisie), côté: .leading) }
                } header: {
                    Text("Autre serveur ou clé")
                } footer: {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Sans clé, la connexion se fait dans le navigateur. Avec une clé, choisissez « dictée et dépôt de notes » en la créant.")
                        if let page = pageDesClés {
                            Link("Créer une clé sur \(page.host() ?? "")", destination: page)
                        }
                    }
                }
            }
            .formStyle(.grouped)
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
            let secret = clé.trimmingCharacters(in: .whitespacesAndNewlines)
            échec = secret.isEmpty
                ? await session.parNavigateur(saisie, navigateur)
                : await session.parClé(saisie, secret)
            if !Task.isCancelled, échec == nil, session.accès != nil, !session.finie { fermer() }
        }
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
// The settings window: where the notes live, then the server, what it says
// and what can be done with it.

import SwiftUI
import AppKit

/// The settings' two pages.
enum Page: String {
    case stockage, serveur, réunions

    static let choisie = "page-des-réglages"
}

struct RéglagesView: View {
    @EnvironmentObject private var envoi: Envoi
    @AppStorage(Page.choisie) private var page = Page.stockage

    var body: some View {
        TabView(selection: $page) {
            Tab("Stockage", systemImage: "externaldrive", value: Page.stockage) {
                Form { Lieux() }
                    .modifier(PageDeRéglages())
            }
            Tab("Réunions", systemImage: "person.2.wave.2", value: Page.réunions) {
                PageRéunions()
                    .modifier(PageDeRéglages())
            }
            Tab("Serveur", systemImage: "server.rack", value: Page.serveur) {
                PageServeur()
                    .modifier(PageDeRéglages())
            }
        }
        .frame(width: 600)
        .onAppear { envoi.rafraîchir() }
    }
}

/// As tall as what it holds, never a scroll for a few lines.
private struct PageDeRéglages: ViewModifier {
    func body(content: Content) -> some View {
        content
            .formStyle(.grouped)
            .fixedSize(horizontal: false, vertical: true)
    }
}

/// The server at hand: who, in what state, what waits, and the way out.
private struct PageServeur: View {
    @EnvironmentObject private var session: Session
    @EnvironmentObject private var envoi: Envoi
    @Environment(\.openWindow) private var ouvrirFenêtre
    @AppStorage(Page.choisie) private var page = Page.stockage
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @State private var quitter = false
    @State private var avecUneClé = false
    @State private var panne: Panne?
    @State private var connexion: Task<Void, Never>?

    var body: some View {
        Form {
            if let accès = session.accès {
                identité(accès)
                envois
                liens(accès)
                sortie(accès)
            } else {
                Section {
                    LabeledContent("Aucun serveur connecté") {
                        Button("Choisir un serveur…") { page = .stockage }
                    }
                } footer: {
                    if envoi.attente > 0 {
                        Text("Fichiers qui attendent un serveur : \(envoi.attente). Ils partiront à la prochaine connexion.")
                    }
                }
            }
        }
        .task(id: session.arrivées) { await session.vérifier() }
        .sheet(isPresented: $avecUneClé) { AutreMéthode(adresse: session.accès?.serveur ?? "") }
    }

    private func identité(_ accès: Accès) -> some View {
        Section {
            LabeledContent("Adresse") {
                Text(accès.nom).textSelection(.enabled)
            }
            if let compte = session.compte {
                LabeledContent("Compte") {
                    Text(compte).textSelection(.enabled)
                }
            }
            LabeledContent("Accès") {
                accès.parClé ? Text("Avec une clé") : Text("Par le navigateur")
            }
            LabeledContent("Connexion") {
                état
            }
            if let motif { MotifPanne(texte: motif, côté: .leading) }
        } footer: {
            if dossierSeul {
                Text("Vos notes vont dans un dossier de ce Mac : ce serveur n’est pas utilisé en ce moment.")
            }
        }
    }

    /// What the server answered, never a guess; and the one thing to do.
    @ViewBuilder
    private var état: some View {
        if session.enCours, !avecUneClé {
            ProgressView().controlSize(.small)
            Text("Terminez la connexion dans le navigateur.")
            Button("Annuler", role: .cancel) {
                session.annuler()
                connexion?.cancel()
            }
        } else if session.finie {
            Label("Expirée", systemImage: "exclamationmark.triangle.fill")
                .symbolRenderingMode(.multicolor)
            Button("Se reconnecter") { reconnecter() }
        } else {
            switch session.liaison {
            case .inconnue, .vérification:
                ProgressView().controlSize(.small)
                Text("Vérification…")
            case .bonne:
                Label("Connecté", systemImage: "checkmark.circle.fill")
                    .symbolRenderingMode(.multicolor)
            case .panne:
                Label("Interrompue", systemImage: "exclamationmark.triangle.fill")
                    .symbolRenderingMode(.multicolor)
                Button("Réessayer") { Task { await session.vérifier() } }
            }
        }
    }

    private var motif: String? {
        let adresse = session.accès?.serveur ?? ""
        if let panne { return panne.texte(adresse) }
        if !session.finie, case .panne(let panne) = session.liaison { return panne.texte(adresse) }
        return nil
    }

    private var envois: some View {
        Section {
            LabeledContent("Envois en attente") {
                Text(envoi.attente, format: .number)
                if envoi.attente > 0, !dossierSeul {
                    Button("Envoyer maintenant") { envoi.relancer() }
                        .disabled(envoi.enCours || session.finie)
                }
            }
        }
    }

    private func liens(_ accès: Accès) -> some View {
        Section {
            LabeledContent("Vos notes") {
                Button("Ouvrir Scribe dans le navigateur") { ouvrir(accès.page("/app")) }
            }
            LabeledContent("Clés d’accès") {
                Button("Gérer les clés…") { ouvrir(accès.page("/voice")) }
            }
        }
    }

    private func sortie(_ accès: Accès) -> some View {
        Section {
            HStack {
                Button("Changer de serveur…") { page = .stockage }
                Spacer()
                Button("Se déconnecter…") { quitter = true }
                    .confirmationDialog("Se déconnecter de \(accès.nom) ?", isPresented: $quitter) {
                        Button("Se déconnecter") { partir() }
                        Button("Annuler", role: .cancel) {}
                    } message: {
                        envoi.attente == 0
                            ? Text("Vos notes restent sur le serveur.")
                            : Text("Vos notes restent sur le serveur. Les fichiers en attente (\(envoi.attente)) restent sur ce Mac et partiront à la prochaine connexion.")
                    }
            }
        }
    }

    private func ouvrir(_ page: URL?) {
        if let page { NSWorkspace.shared.open(page) }
    }

    private func partir() {
        panne = nil
        session.quitter()
        envoi.quitter()
        // A folder in use stays in use.
        guard !dossierSeul else { return }
        Réglages.recommencer()
        ouvrirFenêtre(id: "principale")
    }

    private func reconnecter() {
        panne = nil
        guard let accès = session.accès else { return }
        if accès.parClé {
            avecUneClé = true
        } else {
            connexion = Task { panne = await session.parNavigateur(accès.serveur) }
        }
    }
}

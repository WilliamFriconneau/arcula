// SPDX-License-Identifier: AGPL-3.0-only
// The settings window: where the notes go, and how to leave.

import SwiftUI
import AppKit

struct RéglagesView: View {
    @EnvironmentObject private var session: Session
    @EnvironmentObject private var envoi: Envoi
    @Environment(\.openWindow) private var ouvrirFenêtre
    @AppStorage(Réglages.faits) private var faits = false
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @AppStorage(Réglages.dossierMarkdown) private var dossier = ""
    @State private var quitter = false

    var body: some View {
        Form {
            if faits, dossierSeul {
                dossierDesNotes
            } else if let accès = session.accès {
                serveur(accès)
            } else {
                Section {
                    LabeledContent("Pas encore connecté") {
                        Button("Ouvrir Loculus Scribe") { ouvrirFenêtre(id: "principale") }
                    }
                }
            }
        }
        .formStyle(.grouped)
        .frame(width: 500)
        .fixedSize(horizontal: false, vertical: true)
        .onAppear { envoi.rafraîchir() }
    }

    private func serveur(_ accès: Accès) -> some View {
        Section {
            LabeledContent {
                Button("Se déconnecter…") { quitter = true }
                    .confirmationDialog("Se déconnecter de \(accès.nom) ?", isPresented: $quitter) {
                        Button("Se déconnecter") {
                            session.quitter()
                            envoi.quitter()
                            Réglages.recommencer()
                            ouvrirFenêtre(id: "principale")
                        }
                        Button("Annuler", role: .cancel) {}
                    } message: {
                        envoi.attente == 0
                            ? Text("Vos notes restent sur le serveur.")
                            : Text("Vos notes restent sur le serveur. Les fichiers en attente (\(envoi.attente)) restent sur ce Mac et partiront à la prochaine connexion.")
                    }
            } label: {
                Label {
                    VStack(alignment: .leading, spacing: 2) {
                        session.finie
                            ? Text("Connexion à \(accès.nom) expirée")
                            : Text("Connecté à \(accès.nom)")
                        Text(accès.parClé ? "Avec une clé" : "Par le navigateur")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                } icon: {
                    Image(systemName: session.finie ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                        .symbolRenderingMode(.multicolor)
                }
            }
        }
    }

    private var dossierDesNotes: some View {
        Section {
            LabeledContent("Dossier des notes") {
                Text(FileManager.default.displayName(atPath: dossier))
                    .help(dossier)
                Button("Changer…") {
                    if let choisi = Dossier.choisir() { dossier = choisi }
                }
            }
            LabeledContent("Utiliser un serveur Scribe") {
                Button("Se connecter…") { quitter = true }
                    .confirmationDialog("Passer à un serveur Scribe ?", isPresented: $quitter) {
                        Button("Continuer") {
                            Réglages.recommencer()
                            ouvrirFenêtre(id: "principale")
                        }
                        Button("Annuler", role: .cancel) {}
                    } message: {
                        Text("Vos notes restent dans leur dossier. Les prochains fichiers iront sur le serveur.")
                    }
            }
        } footer: {
            if envoi.attente > 0 {
                Text("Fichiers qui attendent un serveur : \(envoi.attente). Ils partiront à la prochaine connexion.")
            }
        }
    }
}

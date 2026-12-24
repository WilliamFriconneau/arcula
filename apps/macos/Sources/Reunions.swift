// SPDX-License-Identifier: AGPL-3.0-only
// The main window once in: the audios the person brought on one side, the
// meetings on the other, with all that is chosen about them.

import SwiftUI
import AppKit
import ServiceManagement

/// The two sides of the main window.
enum Volet: String, CaseIterable {
    case audios, réunions

    static let choisi = "volet-de-la-fenêtre"
}

struct Principale: View {
    @AppStorage(Volet.choisi) private var volet = Volet.audios
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false

    var body: some View {
        NavigationSplitView {
            List(selection: choix) {
                Label("Fichiers audio", systemImage: "waveform").tag(Volet.audios)
                Label("Réunions", systemImage: "person.2.wave.2").tag(Volet.réunions)
            }
            .navigationSplitViewColumnWidth(min: 150, ideal: 170, max: 220)
        } detail: {
            if volet == .réunions {
                PageRéunions()
            } else if dossierSeul {
                DossierView()
            } else {
                ServeurView()
            }
        }
    }

    private var choix: Binding<Volet?> {
        Binding(get: { volet }, set: { if let v = $0 { volet = v } })
    }
}

/// The meetings: record one, the call at hand, those past, and what the person
/// chose about them. Nowhere else.
struct PageRéunions: View {
    @EnvironmentObject private var session: Session
    @EnvironmentObject private var envoi: Envoi
    @EnvironmentObject private var dossier: Dossier
    @EnvironmentObject private var modèle: Modèle
    @EnvironmentObject private var réunion: Réunion
    @AppStorage(Préférences.clefProposer) private var proposer = true
    @AppStorage(Préférences.clefAutomatique) private var automatique = false
    @AppStorage(Préférences.clefBarre) private var barre = true
    @AppStorage(Réglages.modeDossierSeul) private var dossierSeul = false
    @State private var ignorées = Préférences.ignorées
    @State private var ouverture = SMAppService.mainApp.status == .enabled
    @State private var toutes = false
    @State private var àSupprimer: Fichier?

    /// Enough to find the last ones without pushing the options away.
    private static let premières = 5

    var body: some View {
        Form {
            Section {
                LabeledContent("Micro et son de l’appel") { BoutonRéunion() }
            }
            Section("Réunions passées") {
                passées
            }
            Section("Options") {
                Toggle("Proposer d’enregistrer quand un appel commence", isOn: $proposer)
                Toggle("Enregistrer les appels automatiquement", isOn: $automatique)
                Toggle("Ouvrir Scribe à l’ouverture de session", isOn: $ouverture)
                    .onChange(of: ouverture) { régler(ouverture) }
                Toggle("Afficher Scribe dans la barre des menus", isOn: $barre)
                LabeledContent("Apps surveillées") {
                    Menu(surveillées) {
                        ForEach(AppDAppel.toutes) { app in
                            Toggle(app.nom, isOn: surveillée(app))
                        }
                    }
                    .fixedSize()
                }
            }
            Section {
            } footer: {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Scribe regarde quelle app utilise le micro, sans rien écouter. L’enregistrement s’arrête à la fin de l’appel, ou après 3 minutes de silence.")
                    Text("Avec l’icône, Scribe reste ouvert quand vous fermez sa fenêtre et remarque vos appels.")
                }
            }
        }
        .formStyle(.grouped)
        .safeAreaInset(edge: .top, spacing: 0) {
            VStack(spacing: 0) {
                BandeauRéunion()
                if dossierSeul, dossier.notes?.contains(where: { $0.recording && $0.waiting }) == true { BandeauModèle() }
            }
        }
        .onAppear {
            if dossierSeul { dossier.rafraîchir() } else { envoi.relancer() }
        }
        .confirmationDialog("Supprimer l’envoi ?", isPresented: suppression, presenting: àSupprimer) { fichier in
            Button("Supprimer", role: .destructive) { envoi.retirer(fichier) }
            Button("Annuler", role: .cancel) {}
        } message: { fichier in
            Text("« \(fichier.nom) » n’existe pas ailleurs : il sera perdu. Le serveur ne l’a pas encore pris.")
        }
    }

    @ViewBuilder
    private var passées: some View {
        if dossierSeul {
            let notes = (dossier.notes ?? []).filter(\.recording)
            if notes.isEmpty { aucune }
            ForEach(toutes ? notes : Array(notes.prefix(Self.premières))) { note in
                LigneNote(note: note)
            }
            tout(notes.count)
        } else {
            let fichiers = envoi.fichiers.filter { $0.recording == true }
            if fichiers.isEmpty { aucune }
            ForEach(toutes ? fichiers : Array(fichiers.prefix(Self.premières))) { fichier in
                LigneFichier(fichier: fichier, supprimer: { retirer(fichier) })
                    .contextMenu {
                        if fichier.note != nil { Button("Ouvrir la note") { envoi.ouvrir(fichier) } }
                        Button(fichier.attend ? "Supprimer l’envoi…" : "Retirer de la liste") { retirer(fichier) }
                            .disabled(fichier.state == .sending)
                    }
            }
            tout(fichiers.count)
        }
    }

    private var aucune: some View {
        Text("Aucune réunion enregistrée.").foregroundStyle(.secondary)
    }

    @ViewBuilder
    private func tout(_ nombre: Int) -> some View {
        if nombre > Self.premières, !toutes {
            Button("Tout afficher (\(nombre))") { toutes = true }
        }
    }

    /// What never left is asked about; the line of a sent one just goes.
    private func retirer(_ fichier: Fichier) {
        if fichier.attend { àSupprimer = fichier } else { envoi.retirer(fichier) }
    }

    private var suppression: Binding<Bool> {
        Binding(get: { àSupprimer != nil }, set: { if !$0 { àSupprimer = nil } })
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

// SPDX-License-Identifier: AGPL-3.0-only
// A meeting, from the button to its note. Everything it says is on the disk
// as it comes, in a folder of its own, and that folder goes only once the
// send box or the notes' folder holds the audio whole: a crash, a full disk
// or a Mac that stops lose nothing that was said before.

import SwiftUI
import AVFoundation
import AppKit

/// What a recording's folder says of itself, for the launch that finds it.
struct Fiche: Codable {
    let titre: String
    let début: Date

    private static let nom = "reunion.json"

    static func lire(_ dossier: URL) -> Fiche? {
        guard let texte = try? Data(contentsOf: dossier.appendingPathComponent(nom)) else { return nil }
        return try? JSONDecoder().decode(Fiche.self, from: texte)
    }

    func écrire(_ dossier: URL) throws {
        try JSONEncoder().encode(self).write(to: dossier.appendingPathComponent(Self.nom), options: .atomic)
    }

    static func nommer(_ app: AppDAppel?, _ date: Date) -> String {
        let jour = date.formatted(.dateTime.day().month(.wide))
        let heure = date.formatted(.dateTime.hour().minute())
        if let app { return String(localized: "Réunion \(app.nom) du \(jour) à \(heure)") }
        return String(localized: "Réunion du \(jour) à \(heure)")
    }
}

@MainActor
final class Réunion: ObservableObject {
    enum État { case repos, ouverture, enregistre }

    @Published private(set) var état = État.repos
    @Published private(set) var app: AppDAppel?
    @Published private(set) var début = Date()
    /// Started by itself: it can be called off, and leaves nothing.
    @Published private(set) var seule = false
    /// Recordings being turned into one audio: another meeting can start.
    @Published private(set) var enPréparation = 0
    /// The call's side gives nothing: said while it can still be mended.
    @Published private(set) var sansAppel = false
    /// The microphone was refused: how to change the answer.
    @Published var refusé = false
    @Published var échec: Échec?

    /// What went wrong, and what became of the words said.
    struct Échec {
        let titre: String
        let détail: String
    }

    /// A recording ended by itself or by hand: its call is over for the app.
    var finie: ((AppDAppel?) -> Void)?

    private struct Prise {
        let dossier: URL
        let moi: Piste
        let autres: Piste
        let micro: Source
        var appel: Source
        var appelOuvert = false
        var essai = Date()
    }

    private var prise: Prise?
    private var cadence: Timer?
    private var file: Task<Void, Never>?
    private var reprise = false

    var niveauMoi: Float { prise?.moi.niveau ?? 0 }
    var niveauAutres: Float { prise?.autres.niveau ?? 0 }
    var occupée: Bool { état != .repos || enPréparation > 0 }

    // MARK: Start

    func démarrer(_ app: AppDAppel? = nil, seule: Bool = false) {
        guard état == .repos else { return }
        état = .ouverture
        Task {
            guard await microAutorisé() else {
                état = .repos
                refusé = true
                return
            }
            do {
                try ouvrir(app)
                self.seule = seule
                if seule, let app { Avis.enregistré(app) }
            } catch {
                état = .repos
                échec = error as? Refus == .place
                    ? Échec(titre: String(localized: "Pas assez de place"), détail: String(localized: "Il reste moins de 3 Go sur ce Mac : libérez de la place avant d’enregistrer une réunion."))
                    : Échec(titre: String(localized: "Micro indisponible"), détail: String(localized: "Le micro n’a pas pu être ouvert. Réessayez, et si cela persiste, vérifiez le micro de ce Mac."))
            }
        }
    }

    private enum Refus: Error { case place }

    private func microAutorisé() async -> Bool {
        #if DEBUG
        if let mode = SourceFactice.mode { return mode != "refus" }
        #endif
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized: return true
        case .notDetermined: return await AVCaptureDevice.requestAccess(for: .audio)
        default: return false
        }
    }

    private func ouvrir(_ app: AppDAppel?) throws {
        if let libre = Endroit.libre, libre < RèglesDeRéunion.placePourCommencer { throw Refus.place }
        let début = Date()
        let dossier = Endroit.enregistrements.appendingPathComponent(
            "\(Int(début.timeIntervalSince1970))-\(String(format: "%08x", UInt32.random(in: .min ... .max)))", isDirectory: true
        )
        try FileManager.default.createDirectory(at: dossier, withIntermediateDirectories: true)
        let moi = Piste(côté: .moi, dossier: dossier, début: début)
        let micro = Self.sourceDuMicro()
        do {
            try Fiche(titre: Fiche.nommer(app, début), début: début).écrire(dossier)
            try micro.démarrer(vers: moi)
        } catch {
            // Just made, and nothing was said yet.
            try? FileManager.default.removeItem(at: dossier)
            throw error
        }
        prise = Prise(
            dossier: dossier, moi: moi, autres: Piste(côté: .appel, dossier: dossier, début: début),
            micro: micro, appel: Self.sourceDeLAppel(app)
        )
        self.app = app
        self.début = début
        sansAppel = false
        état = .enregistre
        ouvrirLAppel()
        Avis.retirer()
        Annonce.dire(String(localized: "Enregistrement commencé"))
        cadence = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.battre() }
        }
    }

    private static func sourceDuMicro() -> Source {
        #if DEBUG
        if SourceFactice.mode != nil { return SourceFactice() }
        #endif
        return SourceMicro()
    }

    private static func sourceDeLAppel(_ app: AppDAppel?) -> Source {
        #if DEBUG
        if SourceFactice.mode != nil { return SourceFactice() }
        #endif
        return SourceAppel(app: app)
    }

    /// Without the call's sound the meeting is still recorded, and it is said.
    private func ouvrirLAppel() {
        guard let prise else { return }
        let ouvert = (try? prise.appel.démarrer(vers: prise.autres)) != nil
        self.prise?.appelOuvert = ouvert
        self.prise?.essai = Date()
        if !ouvert { sansAppel = true }
    }

    /// The recording was started by hand, and the call begins.
    func rattacher(_ app: AppDAppel) {
        guard état == .enregistre, self.app == nil, let prise,
              Date().timeIntervalSince(début) < RèglesDeRéunion.rattachement
        else { return }
        self.app = app
        try? Fiche(titre: Fiche.nommer(app, début), début: début).écrire(prise.dossier)
    }

    // MARK: While it runs

    private func battre() {
        guard let prise else { return }
        let maintenant = Date()
        if prise.moi.panne || prise.autres.panne || (Endroit.libre ?? .max) < RèglesDeRéunion.placePourContinuer {
            arrêter()
            échec = Échec(
                titre: String(localized: "Enregistrement arrêté"),
                détail: String(localized: "Le disque de ce Mac est plein. Ce qui a été dit avant est gardé.")
            )
            return
        }
        // A headset came or went, or the device fell silent: a new file, on
        // the device there is now. Not more often than every five seconds.
        if maintenant.timeIntervalSince(prise.essai) >= 5 {
            if prise.micro.dépassée || maintenant.timeIntervalSince(prise.moi.reçu) > 5 {
                prise.micro.arrêter()
                prise.moi.couper()
                self.prise?.essai = maintenant
                try? prise.micro.démarrer(vers: prise.moi)
            }
            if !prise.appelOuvert || prise.appel.dépassée || maintenant.timeIntervalSince(prise.autres.reçu) > 5 {
                prise.appel.arrêter()
                prise.autres.couper()
                ouvrirLAppel()
            }
        }
        let muet = app != nil && !prise.autres.parole
            && maintenant.timeIntervalSince(début) > RèglesDeRéunion.sansAppel
        let sans = muet || !(self.prise?.appelOuvert ?? false)
        if sans != sansAppel { sansAppel = sans }
        if RèglesDeRéunion.finie(moi: prise.moi.entendu, autres: prise.autres.entendu, à: maintenant) { arrêter() }
    }

    // MARK: End

    func arrêter() {
        guard let prise else { return }
        fermer(prise)
        Annonce.dire(String(localized: "Enregistrement arrêté"))
        préparer(prise.dossier)
        let app = app
        self.app = nil
        finie?(app)
    }

    /// Called off: the recording stops and what it took is erased. No note.
    func annuler() {
        guard seule, let prise else { return }
        fermer(prise)
        try? FileManager.default.removeItem(at: prise.dossier)
        Annonce.dire(String(localized: "Enregistrement annulé"))
        let app = app
        self.app = nil
        finie?(app)
    }

    /// The app quits: what is on the disk is whole, the next launch makes the
    /// note.
    func suspendre() {
        if let prise { fermer(prise) }
    }

    private func fermer(_ prise: Prise) {
        cadence?.invalidate()
        cadence = nil
        prise.micro.arrêter()
        prise.appel.arrêter()
        prise.moi.finir()
        prise.autres.finir()
        self.prise = nil
        sansAppel = false
        seule = false
        état = .repos
    }

    /// What a crash or a quick quit left becomes notes too, once per launch.
    func reprendre() {
        guard !reprise else { return }
        reprise = true
        let dossiers = (try? FileManager.default.contentsOfDirectory(
            at: Endroit.enregistrements, includingPropertiesForKeys: nil
        )) ?? []
        for dossier in dossiers.sorted(by: { $0.lastPathComponent < $1.lastPathComponent })
        where dossier != prise?.dossier && Fiche.lire(dossier) != nil && !Self.écarté(dossier) {
            préparer(dossier)
        }
    }

    /// One after the other: a meeting of hours takes a minute, and the next
    /// one is being recorded meanwhile.
    private func préparer(_ dossier: URL) {
        enPréparation += 1
        let avant = file
        file = Task {
            await avant?.value
            let issue = await Self.ranger(dossier)
            enPréparation -= 1
            switch issue {
            case .gardée(let dansLeDossier):
                if dansLeDossier {
                    Vie.dossier.rafraîchir()
                } else {
                    Vie.envoi.rafraîchir()
                    Vie.envoi.relancer()
                }
            case .vide:
                échec = Échec(
                    titre: String(localized: "Enregistrement vide"),
                    détail: String(localized: "Aucun son n’a été reçu : il n’y a rien à garder.")
                )
            case .ratée(let raison):
                échec = Échec(titre: String(localized: "La note n’a pas été créée"), détail: raison)
            }
            Veille.partir()
        }
    }

    private enum Issue {
        case gardée(dansLeDossier: Bool), vide, ratée(String)
    }

    private nonisolated static func écarté(_ dossier: URL) -> Bool {
        FileManager.default.fileExists(atPath: dossier.appendingPathComponent("illisible").path)
    }

    private nonisolated static func ranger(_ dossier: URL) async -> Issue {
        guard let fiche = Fiche.lire(dossier) else { return .vide }
        let audio = dossier.appendingPathComponent(dossier.lastPathComponent + ".m4a")
        if !FileManager.default.fileExists(atPath: audio.path) {
            do {
                try await Mixage.mixer(dossier, début: fiche.début, vers: audio)
            } catch ErreurDeSon.vide {
                try? FileManager.default.removeItem(at: dossier)
                return .vide
            } catch {
                // Kept, and not tried at each launch if it cannot be read.
                if case ErreurDeSon.illisible = error {
                    try? Data().write(to: dossier.appendingPathComponent("illisible"))
                }
                return .ratée(String(localized: "« \(fiche.titre) » n’a pas pu devenir une note. Son audio est gardé sur ce Mac, dans « \(dossier.path) »."))
            }
        }
        let ici = Réglages.modeDossier
        let code = ici
            ? scribe_take_recording_to_folder(Réglages.dossier, audio.path, fiche.titre, Int64(fiche.début.timeIntervalSince1970))
            : scribe_take_recording(Endroit.outbox, audio.path, fiche.titre)
        guard code == 0 else {
            let raison = ici ? Dossier.raison(code, fiche.titre) : nil
            let attente = String(localized: "L’audio reste sur ce Mac et sera repris à la prochaine ouverture de Scribe.")
            return .ratée([
                raison ?? String(localized: "« \(fiche.titre) » n’a pas pu être rangé. Vérifiez la place sur le disque."), attente,
            ].joined(separator: " "))
        }
        // Held whole elsewhere: only now does its folder go.
        try? FileManager.default.removeItem(at: dossier)
        return .gardée(dansLeDossier: ici)
    }
}

// MARK: The button and the bar

/// Records or stops, the same words everywhere.
struct BoutonRéunion: View {
    @EnvironmentObject private var réunion: Réunion

    var body: some View {
        // While it records, the strip over the page stops it: one button only.
        if réunion.état != .enregistre {
            Button("Enregistrer une réunion", systemImage: "record.circle") { réunion.démarrer(Vie.appels.appel) }
                .labelStyle(.titleAndIcon)
                .help("Enregistrer le micro et le son de l’appel")
                .disabled(réunion.état == .ouverture)
        }
    }
}

/// What goes on, over the notes: the recording and both sides' sound, or the
/// call that could be recorded.
struct BandeauRéunion: View {
    @EnvironmentObject private var réunion: Réunion
    @EnvironmentObject private var appels: Appels

    var body: some View {
        if réunion.état == .enregistre {
            bandeau { enregistrement }
        } else if let app = appels.proposé {
            bandeau {
                HStack(spacing: 12) {
                    Label("Appel \(app.nom) en cours", systemImage: "phone.fill")
                    Spacer()
                    Button("Ignorer") { appels.ignorer() }
                    Button("Enregistrer") { réunion.démarrer(app) }
                        .buttonStyle(.borderedProminent)
                }
            }
        } else if réunion.enPréparation > 0 {
            bandeau {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Préparation de l’enregistrement…")
                    Spacer()
                }
            }
        }
    }

    private var enregistrement: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Image(systemName: "record.circle.fill")
                    .foregroundStyle(.red)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 1) {
                    if let app = réunion.app {
                        Text("Réunion \(app.nom)")
                    } else {
                        Text("Réunion en cours d’enregistrement")
                    }
                    Text(réunion.début, style: .timer)
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
                Spacer()
                // Read ten times a second: these bars alone are drawn again.
                TimelineView(.periodic(from: .now, by: 0.1)) { _ in
                    Grid(alignment: .leading, horizontalSpacing: 8, verticalSpacing: 4) {
                        niveau("Moi", réunion.niveauMoi)
                        niveau("Les autres", réunion.niveauAutres)
                    }
                }
                if réunion.seule {
                    Button("Annuler l’enregistrement") { réunion.annuler() }
                }
                Button("Arrêter", systemImage: "stop.fill") { réunion.arrêter() }
                    .accessibilityLabel("Arrêter l’enregistrement")
            }
            if réunion.sansAppel {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Label("Aucun son de l’appel pour l’instant : seul le micro est enregistré.", systemImage: "exclamationmark.triangle.fill")
                        .symbolRenderingMode(.multicolor)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer()
                    Button("Autoriser…") { ouvrirRéglages("Privacy_ScreenCapture") }
                        .accessibilityLabel("Autoriser l’enregistrement du son dans les Réglages Système")
                }
                .font(.callout)
            }
        }
    }

    private func niveau(_ nom: LocalizedStringKey, _ valeur: Float) -> some View {
        GridRow {
            Text(nom).font(.caption).foregroundStyle(.secondary)
            ProgressView(value: Double(valeur)).frame(width: 70)
        }
        .accessibilityHidden(true)
    }

    private func bandeau(@ViewBuilder _ contenu: () -> some View) -> some View {
        VStack(spacing: 0) {
            contenu()
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity)
            Divider()
        }
        .background(.bar)
    }
}

/// System Settings, at the privacy line that is in the way.
@MainActor
func ouvrirRéglages(_ ligne: String) {
    if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(ligne)") {
        NSWorkspace.shared.open(url)
    }
}

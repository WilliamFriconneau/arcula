// SPDX-License-Identifier: AGPL-3.0-only
// The microphone: one button, Enregistrer, and the same send as a file
// dropped in. The sound is written as it comes in the app's own recordings
// folder, and it leaves that folder only once the send box holds it whole.
// Nothing here sends by itself: stopping a recording hands the file to the
// same box (Envoi.swift) or the same folder (Dossier.swift) as a deposit.

import SwiftUI
import AVFoundation
import AudioToolbox
import AppKit

/// Where the sound is written while it is recorded, and what a crash left
/// there until the next launch takes it.
enum EndroitSon {
    static var dossier: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Loculus Scribe", isDirectory: true)
            .appendingPathComponent("enregistrements", isDirectory: true)
        try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        return base
    }

    /// A name that cannot collide with another recording of the same second.
    static func nom(_ date: Date = Date()) -> String {
        let sceau = date.timeIntervalSince1970
        let suite = String(format: "%04x", UInt32.random(in: 0...0xFFFF))
        return "enregistrement-\(Int(sceau))-\(suite).caf"
    }
}

/// What a source of sound does: the real microphone, or a written one for
/// the trials. It is held by reference: stopping it must reach the one that
/// runs.
protocol SourceSon: AnyObject {
    func demarrer(vers: URL) throws
    func arreter()
}

/// The microphone itself: Linear PCM, 16 kHz, mono, 16 bits, in a CAF, the
/// container made to be written while its length is still unknown.
final class SourceMicro: SourceSon {
    private var enregistreur: AVAudioRecorder?

    func demarrer(vers: URL) throws {
        // Linear PCM in a CAF: the format is the sound, the container is the
        // file (kAudioFileCAFType, which AVAudioRecorder also infers from
        // the .caf name); a CAF takes a data chunk of unknown length, so a
        // recording stopped by a crash stays readable.
        let réglages: [String: Any] = [
            AVFormatIDKey: kAudioFormatLinearPCM,
            AVFileTypeKey: kAudioFileCAFType,
            AVSampleRateKey: 16_000,
            AVNumberOfChannelsKey: 1,
            AVLinearPCMBitDepthKey: 16,
            AVLinearPCMIsFloatKey: false,
            AVLinearPCMIsBigEndianKey: false,
        ]
        let enregistreur = try AVAudioRecorder(url: vers, settings: réglages)
        guard enregistreur.record() else {
            throw NSError(domain: "dev.scribe.loculus-scribe.micro", code: 1)
        }
        self.enregistreur = enregistreur
    }

    func arreter() {
        enregistreur?.stop()
    }
}

#if DEBUG
/// A source for the trials: no microphone, no permission to ask. The sound
/// is a CAF written tranche by tranche, as the real one writes its file
/// while it grows; stopped in the middle, it is exactly the file a crash
/// leaves behind. `refus` answers as a microphone the person said no to.
final class SourceFactice: SourceSon {
    private var tâche: Task<Void, Never>?

    func demarrer(vers: URL) throws {
        let mode = ProcessInfo.processInfo.environment["SCRIBE_FAKE_MIC"] ?? "1"
        if mode == "refus" { throw NSError(domain: "dev.scribe.loculus-scribe.micro", code: 1) }
        tâche = Task.detached(priority: .userInitiated) {
            // One desc chunk, then a data chunk whose size is still unknown:
            // the CAF is made to be read this way.
            var caf = Data("caff".utf8)
            caf.append(contentsOf: [0x00, 0x01, 0x00, 0x00])
            caf.append(Data("desc".utf8))
            withUnsafeBytes(of: (32 as Int64).bigEndian) { caf.append(contentsOf: $0) }
            withUnsafeBytes(of: (16_000 as Double).bigEndian) { caf.append(contentsOf: $0) }
            caf.append(Data("lpcm".utf8))
            for champ: UInt32 in [0, 2, 1, 1, 16] {
                withUnsafeBytes(of: champ.bigEndian) { caf.append(contentsOf: $0) }
            }
            caf.append(Data("data".utf8))
            withUnsafeBytes(of: (-1 as Int64).bigEndian) { caf.append(contentsOf: $0) }
            try? caf.write(to: vers)
            // A tranche of silence every half-second, until someone stops it.
            while !Task.isCancelled {
                let tranche = Data(repeating: 0x11, count: 8_000)
                if let ouverte = try? FileHandle(forWritingTo: vers) {
                    try? ouverte.seekToEnd()
                    try? ouverte.write(contentsOf: tranche)
                    try? ouverte.close()
                }
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
    }

    func arreter() {
        tâche?.cancel()
    }
}
#endif

/// The microphone's own state, said to the screens. One sweep at launch
/// takes what a crash left; while it runs, no recording, so that the file
/// being written is never taken for a leftover.
@MainActor
final class Micro: ObservableObject {
    enum État { case repos, enregistre, refusé }
    @Published private(set) var état: État = .repos
    @Published private(set) var écoulée: TimeInterval = 0
    @Published private(set) var prêt = false
    @Published var échec: String?

    private var source: SourceSon
    private var fichier: URL?
    private var début = Date()
    private var cadence: Task<Void, Never>?
    /// The sweep is for the launch, never for every screen change.
    private var balayé = false

    #if DEBUG
    /// The trials' source: written sound, no microphone, no permission to
    /// ask, and `refus` the refusal of one.
    private var factice: String? { ProcessInfo.processInfo.environment["SCRIBE_FAKE_MIC"] }
    #else
    private var factice: String? { nil }
    #endif

    init() {
        #if DEBUG
        source = ProcessInfo.processInfo.environment["SCRIBE_FAKE_MIC"] == nil
            ? SourceMicro() : SourceFactice()
        #else
        source = SourceMicro()
        #endif
    }

    /// The words under the button: what it does, and for how long it has.
    var durée: String? {
        guard état == .enregistre else { return nil }
        let secondes = Int(écoulée)
        return String(localized: "\(secondes / 60) min \(secondes % 60) s")
    }

    /// One sweep, at launch, and only one: what a crash or a closed lid left
    /// goes to the send box or the folder, exactly like a recording that was
    /// stopped by hand.
    func balayerAuLancement() {
        guard !balayé else { return }
        balayé = true
        let dossier = EndroitSon.dossier.path
        if Réglages.modeDossier, !Réglages.dossier.isEmpty {
            let notes = Réglages.dossier
            Task {
                _ = await Task.detached(priority: .userInitiated) {
                    scribe_sweep_recordings_to_folder(dossier, notes, nil)
                }.value
                prêt = true
                Vie.dossier.rafraîchir()
            }
        } else {
            let outbox = Endroit.outbox
            Task {
                _ = await Task.detached(priority: .userInitiated) {
                    scribe_sweep_recordings(dossier, outbox, nil)
                }.value
                prêt = true
                Vie.envoi.rafraîchir()
                Vie.envoi.relancer()
            }
        }
    }

    /// Enregistrer: the permission is asked once, at the first recording
    /// only. A refusal is said, with the way to change one's mind.
    func démarrer() {
        guard état == .repos, prêt else { return }
        #if DEBUG
        // The written source has no microphone to ask about: the permission
        // is the real one's business, and `refus` plays its refusal.
        if let mode = factice {
            if mode == "refus" { refuser() } else { écrire() }
            return
        }
        #endif
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized:
            écrire()
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .audio) { accordé in
                Task { @MainActor in
                    if accordé { self.écrire() } else { self.refuser() }
                }
            }
        default:
            refuser()
        }
    }

    private func refuser() {
        état = .refusé
    }

    /// The refusal was read: back to the button, in case the answer changes
    /// in the Settings pane.
    func redemander() {
        if état == .refusé { état = .repos }
    }

    private func écrire() {
        let vers = EndroitSon.dossier.appendingPathComponent(EndroitSon.nom())
        do {
            try source.demarrer(vers: vers)
        } catch {
            échec = String(localized: "Le micro n'a pas pu être ouvert. Réessayez, et si cela persiste, vérifiez le micro de ce Mac.")
            return
        }
        fichier = vers
        début = Date()
        état = .enregistre
        cadence?.cancel()
        cadence = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(250))
                guard let self, self.état == .enregistre else { return }
                self.écoulée = Date().timeIntervalSince(self.début)
            }
        }
    }

    /// Arrêter: the file goes to the send box or to the folder, the same
    /// path as a file chosen by hand. It leaves the recordings folder only
    /// once that box holds it whole.
    func arrêter(envoi: @escaping () -> Void, dossier: @escaping () -> Void) {
        guard état == .enregistre else { return }
        let pris = fichier
        source.arreter()
        fichier = nil
        état = .repos
        écoulée = 0
        cadence?.cancel()
        guard let pris else { return }
        let titre = Self.titre(Date())
        if Réglages.modeDossier, !Réglages.dossier.isEmpty {
            let notes = Réglages.dossier
            Task {
                let code = await Task.detached(priority: .userInitiated) {
                    scribe_take_recording_to_folder(notes, pris.path, titre)
                }.value
                if code != 0 { self.échec = Dossier.raison(code, titre) }
                dossier()
            }
        } else {
            let outbox = Endroit.outbox
            Task {
                let code = await Task.detached(priority: .userInitiated) {
                    scribe_take_recording(outbox, pris.path, titre)
                }.value
                if code == 1 {
                    self.échec = String(localized: "L'enregistrement est vide : il n'a pas été gardé.")
                } else if code != 0 {
                    self.échec = String(localized: "L'enregistrement n'a pas pu être gardé. Vérifiez la place sur le disque, puis réessayez.")
                }
                envoi()
            }
        }
    }

    /// The Settings pane of the system, at the microphone's line: the only
    /// way once the answer is no.
    func ouvrirRéglages() {
        let panneau = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")!
        NSWorkspace.shared.open(panneau)
    }

    /// « Enregistrement du 22 décembre 2026 à 12:31 », in the app's own
    /// language, whatever the person's calendar is set to.
    static func titre(_ date: Date) -> String {
        let langue = Bundle.main.preferredLocalizations.first ?? "fr"
        let jour = DateFormatter()
        jour.locale = Locale(identifier: langue)
        jour.dateStyle = .long
        jour.timeStyle = .none
        let heure = DateFormatter()
        heure.locale = Locale(identifier: langue)
        heure.dateStyle = .none
        heure.timeStyle = .short
        return String(localized: "Enregistrement du \(jour.string(from: date)) à \(heure.string(from: date))")
    }
}

/// The microphone's button, wherever it stands: one word and one symbol per
/// state, never a colour alone. Refused, it points at the Settings pane
/// instead of recording.
struct BoutonMicro: View {
    @EnvironmentObject private var micro: Micro
    @EnvironmentObject private var envoi: Envoi
    @EnvironmentObject private var dossier: Dossier

    var body: some View {
        switch micro.état {
        case .repos:
            Button {
                micro.démarrer()
            } label: {
                Label("Enregistrer", systemImage: "record.circle")
            }
            .disabled(!micro.prêt)
            .help(micro.prêt ? Text("Enregistrer avec le micro de ce Mac") : Text("Les enregistrements laissés par un arrêt brutal sont repris…"))
        case .enregistre:
            HStack(spacing: 6) {
                Text(micro.durée ?? "")
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                Button(action: arrêter) {
                    Label("Arrêter", systemImage: "stop.circle")
                }
                .accessibilityIdentifier("arreter")
            }
        case .refusé:
            Button {
                micro.ouvrirRéglages()
            } label: {
                Label("Micro refusé", systemImage: "mic.slash")
            }
            .help(Text("Ouvrir les Réglages Système, à la ligne du micro"))
        }
    }

    private func arrêter() {
        micro.arrêter(
            envoi: {
                envoi.rafraîchir()
                envoi.relancer()
            },
            dossier: { dossier.rafraîchir() }
        )
    }
}

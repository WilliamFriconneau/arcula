// SPDX-License-Identifier: AGPL-3.0-only
// The two sides of a meeting, written as they come: the microphone, and the
// sound of the call. One file per side and per device, readable up to the
// moment a crash cuts it.

import AVFoundation
import CoreAudio

enum ErreurDeSon: Error {
    case micro, appel(String), illisible, vide
}

/// One side of the recording. Its files are named after when they start
/// (Detection.swift), so that a headset taken off opens another one instead
/// of breaking the first. Written from the audio's own thread.
final class Piste: @unchecked Sendable {
    /// Quieter than this is nobody speaking.
    private static let seuil: Float = 0.0032 // -50 dB

    let côté: Morceau.Côté
    private let dossier: URL
    private let début: Date
    private let verrou = NSLock()
    private var fichier: AVAudioFile?
    private var fini = false
    private var _niveau: Float = 0
    private var _entendu: Date
    private var _reçu = Date()
    private var _parole = false
    private var _panne = false

    init(côté: Morceau.Côté, dossier: URL, début: Date) {
        self.côté = côté
        self.dossier = dossier
        self.début = début
        _entendu = début
    }

    /// Loudness, 0 to 1 on the scale the eye reads (-50 dB to 0).
    var niveau: Float { verrou.withLock { _niveau } }
    /// When someone last spoke on this side.
    var entendu: Date { verrou.withLock { _entendu } }
    /// When the device last gave anything, silence too.
    var reçu: Date { verrou.withLock { _reçu } }
    /// Someone spoke at least once.
    var parole: Bool { verrou.withLock { _parole } }
    /// The disk refused what came.
    var panne: Bool { verrou.withLock { _panne } }

    func prendre(_ tampon: AVAudioPCMBuffer) {
        guard let mono = tampon.mono(), mono.frameLength > 0 else { return }
        let force = mono.force()
        verrou.withLock {
            guard !fini else { return }
            let maintenant = Date()
            _reçu = maintenant
            _niveau = max(0, min(1, (20 * log10(max(force, 0.000_01)) + 50) / 50))
            if force > Self.seuil {
                _entendu = maintenant
                _parole = true
            }
            do {
                if fichier?.processingFormat.sampleRate != mono.format.sampleRate {
                    let durée = Double(mono.frameLength) / mono.format.sampleRate
                    try ouvrir(mono.format, à: maintenant.addingTimeInterval(-durée))
                }
                try fichier?.write(from: mono)
            } catch {
                _panne = true
            }
        }
    }

    /// The next sound opens another file.
    func couper() {
        verrou.withLock {
            fichier = nil
            _niveau = 0
            // The device that comes has its own time to give a first sound.
            _reçu = Date()
        }
    }

    func finir() {
        verrou.withLock {
            fichier = nil
            fini = true
            _niveau = 0
        }
    }

    private func ouvrir(_ format: AVAudioFormat, à instant: Date) throws {
        fichier = nil
        var ms = Int(instant.timeIntervalSince(début) * 1000)
        var url = dossier.appendingPathComponent(Morceau(côté: côté, décalage: ms).nom)
        while FileManager.default.fileExists(atPath: url.path) {
            ms = max(0, ms) + 1
            url = dossier.appendingPathComponent(Morceau(côté: côté, décalage: ms).nom)
        }
        fichier = try AVAudioFile(
            forWriting: url,
            settings: [
                AVFormatIDKey: kAudioFormatLinearPCM,
                AVSampleRateKey: format.sampleRate,
                AVNumberOfChannelsKey: 1,
                AVLinearPCMBitDepthKey: 16,
                AVLinearPCMIsFloatKey: false,
                AVLinearPCMIsBigEndianKey: false,
            ],
            commonFormat: .pcmFormatFloat32,
            interleaved: false
        )
    }
}

private extension AVAudioPCMBuffer {
    /// One channel, in a buffer of its own: the bytes given by Core Audio are
    /// only lent. Two channels are averaged; more than two are the separate
    /// microphones of a device, and the first is enough.
    func mono() -> AVAudioPCMBuffer? {
        guard let données = floatChannelData,
              let voix = AVAudioFormat(standardFormatWithSampleRate: format.sampleRate, channels: 1),
              let copie = AVAudioPCMBuffer(pcmFormat: voix, frameCapacity: max(1, frameLength)),
              let sortie = copie.floatChannelData?[0]
        else { return nil }
        let n = Int(frameLength)
        let deux = format.channelCount == 2
        let gauche = données[0]
        let droite = deux ? (format.isInterleaved ? données[0] + 1 : données[1]) : données[0]
        for i in 0..<n {
            sortie[i] = deux ? (gauche[i * stride] + droite[i * stride]) / 2 : gauche[i * stride]
        }
        copie.frameLength = frameLength
        return copie
    }

    func force() -> Float {
        guard let données = floatChannelData?[0], frameLength > 0 else { return 0 }
        var somme: Float = 0
        for i in 0..<Int(frameLength) { somme += données[i] * données[i] }
        return (somme / Float(frameLength)).squareRoot()
    }
}

/// What gives a side its sound. Held by reference: stopping it must reach the
/// one that runs.
protocol Source: AnyObject {
    func démarrer(vers piste: Piste) throws
    func arrêter()
    /// The device or the apps are not the ones it started on.
    var dépassée: Bool { get }
}

/// This Mac's microphone.
final class SourceMicro: Source {
    private var moteur: AVAudioEngine?
    private var écoute: NSObjectProtocol?
    private let verrou = NSLock()
    private var changé = false

    var dépassée: Bool { verrou.withLock { changé } }

    func démarrer(vers piste: Piste) throws {
        // A new engine each time: it takes the microphone chosen now.
        let moteur = AVAudioEngine()
        let entrée = moteur.inputNode
        let format = entrée.outputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else { throw ErreurDeSon.micro }
        entrée.installTap(onBus: 0, bufferSize: 4096, format: format) { tampon, _ in
            piste.prendre(tampon)
        }
        verrou.withLock { changé = false }
        écoute = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: moteur, queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            verrou.withLock { self.changé = true }
        }
        self.moteur = moteur
        moteur.prepare()
        do { try moteur.start() } catch {
            arrêter()
            throw ErreurDeSon.micro
        }
    }

    func arrêter() {
        if let écoute { NotificationCenter.default.removeObserver(écoute) }
        écoute = nil
        moteur?.inputNode.removeTap(onBus: 0)
        moteur?.stop()
        moteur = nil
    }
}

/// The sound the others make: what the apps of the call play, or the whole
/// Mac but this app when no call is known. macOS asks the person the first
/// time; refused, it gives silence, and says nothing.
final class SourceAppel: Source {
    private let app: AppDAppel?
    private var robinet = AudioObjectID(kAudioObjectUnknown)
    private var appareil = AudioObjectID(kAudioObjectUnknown)
    private var lecteur: AudioDeviceIOProcID?
    private var visés: Set<AudioObjectID> = []
    private var sortie = ""

    init(app: AppDAppel?) {
        self.app = app
    }

    var dépassée: Bool {
        if let sortie = SonDuMac.sortie(), sortie != self.sortie { return true }
        guard let app else { return false }
        // Another process of the call speaks now: a helper that started late.
        return SonDuMac.processus(app).contains { !visés.contains($0) && SonDuMac.joue($0) }
    }

    func démarrer(vers piste: Piste) throws {
        do { try ouvrir(vers: piste) } catch {
            arrêter()
            throw error
        }
    }

    private func ouvrir(vers piste: Piste) throws {
        let processus = app.map(SonDuMac.processus) ?? []
        visés = Set(processus)
        let description = processus.isEmpty
            ? CATapDescription(stereoGlobalTapButExcludeProcesses: SonDuMac.lesNôtres())
            : CATapDescription(stereoMixdownOfProcesses: processus)
        description.uuid = UUID()
        description.muteBehavior = .unmuted
        description.isPrivate = true
        try vérifier(AudioHardwareCreateProcessTap(description, &robinet), "tap")

        guard var format = SonDuMac.lire(
            robinet, kAudioTapPropertyFormat, AudioStreamBasicDescription()
        ) else { throw ErreurDeSon.appel("format") }
        guard let sortie = SonDuMac.sortie() else { throw ErreurDeSon.appel("output") }
        self.sortie = sortie
        let réglages: [String: Any] = [
            kAudioAggregateDeviceNameKey: "Loculus Scribe",
            kAudioAggregateDeviceUIDKey: UUID().uuidString,
            kAudioAggregateDeviceMainSubDeviceKey: sortie,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceIsStackedKey: false,
            kAudioAggregateDeviceTapAutoStartKey: true,
            kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: sortie]],
            kAudioAggregateDeviceTapListKey: [[
                kAudioSubTapDriftCompensationKey: true,
                kAudioSubTapUIDKey: description.uuid.uuidString,
            ]],
        ]
        try vérifier(AudioHardwareCreateAggregateDevice(réglages as CFDictionary, &appareil), "device")
        // The sound comes at the rate of the device that reads it, which can
        // differ from the tap's: labelled with the tap's, a meeting lasted
        // longer than it had.
        if let cadence = SonDuMac.lire(appareil, kAudioDevicePropertyNominalSampleRate, Float64(0)), cadence > 0 {
            format.mSampleRate = cadence
        }
        guard let lu = AVAudioFormat(streamDescription: &format), lu.commonFormat == .pcmFormatFloat32
        else { throw ErreurDeSon.appel("format") }
        let file = DispatchQueue(label: "dev.scribe.loculus-scribe.appel", qos: .userInitiated)
        try vérifier(AudioDeviceCreateIOProcIDWithBlock(&lecteur, appareil, file) { _, entrée, _, _, _ in
            guard let tampon = AVAudioPCMBuffer(pcmFormat: lu, bufferListNoCopy: entrée, deallocator: nil) else { return }
            piste.prendre(tampon)
        }, "reader")
        try vérifier(AudioDeviceStart(appareil, lecteur), "start")
    }

    func arrêter() {
        if appareil != kAudioObjectUnknown {
            if let lecteur {
                AudioDeviceStop(appareil, lecteur)
                AudioDeviceDestroyIOProcID(appareil, lecteur)
            }
            AudioHardwareDestroyAggregateDevice(appareil)
        }
        if robinet != kAudioObjectUnknown { AudioHardwareDestroyProcessTap(robinet) }
        appareil = AudioObjectID(kAudioObjectUnknown)
        robinet = AudioObjectID(kAudioObjectUnknown)
        lecteur = nil
    }

    private func vérifier(_ état: OSStatus, _ étape: String) throws {
        if état != noErr { throw ErreurDeSon.appel("\(étape) \(état)") }
    }
}

/// The few reads of Core Audio a call needs.
enum SonDuMac {
    private static let système = AudioObjectID(kAudioObjectSystemObject)

    static func lire<T>(_ objet: AudioObjectID, _ propriété: AudioObjectPropertySelector, _ vide: T) -> T? {
        var adresse = adresse(propriété)
        var valeur = vide
        var taille = UInt32(MemoryLayout<T>.size)
        let état = withUnsafeMutablePointer(to: &valeur) {
            AudioObjectGetPropertyData(objet, &adresse, 0, nil, &taille, $0)
        }
        return état == noErr ? valeur : nil
    }

    private static func texte(_ objet: AudioObjectID, _ propriété: AudioObjectPropertySelector) -> String? {
        let valeur: Unmanaged<CFString>?? = lire(objet, propriété, nil)
        return valeur??.takeRetainedValue() as String?
    }

    private static func adresse(_ propriété: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(
            mSelector: propriété,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain
        )
    }

    private static func tous() -> [AudioObjectID] {
        var adresse = adresse(kAudioHardwarePropertyProcessObjectList)
        var taille: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(système, &adresse, 0, nil, &taille) == noErr, taille > 0 else { return [] }
        var ids = [AudioObjectID](repeating: 0, count: Int(taille) / MemoryLayout<AudioObjectID>.size)
        guard AudioObjectGetPropertyData(système, &adresse, 0, nil, &taille, &ids) == noErr else { return [] }
        return Array(ids.prefix(Int(taille) / MemoryLayout<AudioObjectID>.size))
    }

    static func identifiant(_ processus: AudioObjectID) -> String? {
        texte(processus, kAudioProcessPropertyBundleID)
    }

    static func joue(_ processus: AudioObjectID) -> Bool {
        lire(processus, kAudioProcessPropertyIsRunningOutput, UInt32(0)) == 1
    }

    static func processus(_ app: AppDAppel) -> [AudioObjectID] {
        tous().filter { identifiant($0).map(app.est) == true }
    }

    static func lesNôtres() -> [AudioObjectID] {
        let nous = Bundle.main.bundleIdentifier ?? "-"
        return tous().filter { identifiant($0)?.hasPrefix(nous) == true }
    }

    /// Who holds the microphone now, this app left out.
    static func tenants() -> [String] {
        let nous = Bundle.main.bundleIdentifier ?? "-"
        return tous()
            .filter { lire($0, kAudioProcessPropertyIsRunningInput, UInt32(0)) == 1 }
            .compactMap(identifiant)
            .filter { !$0.hasPrefix(nous) }
    }

    /// Where the Mac's sound goes, which gives the reading its clock.
    static func sortie() -> String? {
        guard let appareil = lire(système, kAudioHardwarePropertyDefaultSystemOutputDevice, AudioObjectID(0)),
              appareil != kAudioObjectUnknown
        else { return nil }
        return texte(appareil, kAudioDevicePropertyDeviceUID)
    }
}

#if DEBUG
/// The trials' sound: no microphone, no call, nothing to allow. A written
/// voice when SCRIBE_FAKE_VOICE names one, a tone otherwise, at the pace of a
/// real device.
final class SourceFactice: Source {
    static var mode: String? { ProcessInfo.processInfo.environment["SCRIBE_FAKE_MIC"] }

    /// The disk of a trial: too full to start, or that fills up on the way.
    static var libre: Int64? {
        switch mode {
        case "disque-plein": 2_000_000_000
        case "disque-se-remplit": commencé.map { Date().timeIntervalSince($0) > 6 } == true ? 0 : 50_000_000_000
        default: nil
        }
    }

    nonisolated(unsafe) private static var commencé: Date?

    private var tâche: Task<Void, Never>?
    let dépassée = false

    func démarrer(vers piste: Piste) throws {
        let voix = ProcessInfo.processInfo.environment["SCRIBE_FAKE_VOICE"]
        let côté = piste.côté
        if côté == .moi { Self.commencé = Date() }
        // What macOS gives when the person said no: silence, and no error.
        let muet = côté == .appel && Self.mode == "son-refuse"
        if côté == .moi, CommandLine.arguments.contains("-tuee-en-reunion") {
            DispatchQueue.global().asyncAfter(deadline: .now() + 6) { kill(getpid(), SIGKILL) }
        }
        tâche = Task.detached(priority: .userInitiated) {
            let lue = côté == .appel ? voix.flatMap { try? AVAudioFile(forReading: URL(fileURLWithPath: $0)) } : nil
            let format = lue?.processingFormat
                ?? AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1)!
            let n = AVAudioFrameCount(format.sampleRate / 10)
            while !Task.isCancelled {
                guard let tampon = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: n) else { return }
                if let lue {
                    try? lue.read(into: tampon, frameCount: n)
                } else if let données = tampon.floatChannelData?[0] {
                    for i in 0..<Int(n) { données[i] = voix == nil && !muet ? 0.1 * sin(Float(i) * 0.17) : 0 }
                }
                if tampon.frameLength == 0 {
                    tampon.frameLength = n
                    for c in 0..<Int(format.channelCount) where lue != nil {
                        if let données = tampon.floatChannelData?[c] { données.update(repeating: 0, count: Int(n)) }
                    }
                }
                piste.prendre(tampon)
                try? await Task.sleep(for: .milliseconds(100))
            }
        }
    }

    func arrêter() {
        tâche?.cancel()
    }

    /// What a Mac that stops leaves of a meeting: a file whose header still
    /// says its size is unknown, and the sound that just ends.
    static func laisserUneRéunionCoupée() {
        func octets<T: FixedWidthInteger>(_ valeur: T) -> Data {
            withUnsafeBytes(of: valeur.bigEndian) { Data($0) }
        }
        var caf = Data("caff".utf8) + octets(UInt16(1)) + octets(UInt16(0))
        caf += Data("desc".utf8) + octets(Int64(32)) + octets(Double(16_000).bitPattern) + Data("lpcm".utf8)
        for champ: UInt32 in [0, 2, 1, 1, 16] { caf += octets(champ) }
        caf += Data("data".utf8) + octets(Int64(-1)) + octets(UInt32(0))
        // Two seconds of a tone, and half a sample.
        for i in 0..<32_000 { caf += octets(Int16(3_000 * sin(Double(i) * 0.17))) }
        caf.append(0x11)
        let début = Date(timeIntervalSinceNow: -3_600)
        let dossier = Endroit.enregistrements.appendingPathComponent("\(Int(début.timeIntervalSince1970))-0000abcd", isDirectory: true)
        try? FileManager.default.createDirectory(at: dossier, withIntermediateDirectories: true)
        try? Fiche(titre: Fiche.nommer(nil, début), début: début).écrire(dossier)
        try? caf.write(to: dossier.appendingPathComponent("moi-0.caf"))
    }
}
#endif

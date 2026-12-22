// SPDX-License-Identifier: AGPL-3.0-only
// The audio's changes of form: a recording's files into one, and an audio
// into what the speech model reads. Never on the main thread.

import AVFoundation

enum Mixage {
    /// Both sides at their own time, in one AAC file made for voices: some
    /// 22 MB an hour. `cible` only appears whole.
    static func mixer(_ dossier: URL, début: Date, vers cible: URL) async throws {
        let montage = AVMutableComposition()
        var illisibles = 0
        let noms = (try? FileManager.default.contentsOfDirectory(atPath: dossier.path)) ?? []
        for nom in noms.sorted() {
            guard let morceau = Morceau(nom) else { continue }
            let url = dossier.appendingPathComponent(nom)
            let lu = AVURLAsset(url: url, options: [AVURLAssetPreferPreciseDurationAndTimingKey: true])
            guard let source = try? await lu.loadTracks(withMediaType: .audio).first,
                  let durée = try? await lu.load(.duration), durée.seconds > 0
            else {
                // Opened and never written: nothing was in it.
                if (taille(url) ?? 0) > 8_192 { illisibles += 1 }
                continue
            }
            guard let piste = montage.addMutableTrack(withMediaType: .audio, preferredTrackID: kCMPersistentTrackID_Invalid)
            else { throw ErreurDeSon.illisible }
            let étendue = CMTimeRange(start: .zero, duration: durée)
            try piste.insertTimeRange(étendue, of: source, at: .zero)
            let décalage = Double(morceau.décalage) / 1000
            // A file written live cannot last longer than the time it was
            // written in: when it does, its rate is wrong, and it is brought
            // back to its real length.
            if let fin = try? url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate {
                let réelle = fin.timeIntervalSince(début) - décalage
                if réelle > 10, durée.seconds > réelle * 1.05 {
                    piste.scaleTimeRange(étendue, toDuration: CMTime(seconds: réelle, preferredTimescale: 48_000))
                }
            }
            if décalage > 0 {
                piste.insertEmptyTimeRange(CMTimeRange(start: .zero, duration: CMTime(seconds: décalage, preferredTimescale: 48_000)))
            }
        }
        let pistes = montage.tracks(withMediaType: .audio)
        guard !pistes.isEmpty else { throw illisibles > 0 ? ErreurDeSon.illisible : ErreurDeSon.vide }

        let lecteur = try AVAssetReader(asset: montage)
        let sortie = AVAssetReaderAudioMixOutput(audioTracks: pistes, audioSettings: pcm(cadence: 24_000, bits: 16))
        // Brought back to its length, a voice finds its pitch again.
        sortie.audioTimePitchAlgorithm = .varispeed
        lecteur.add(sortie)

        // `.m4a` stays the suffix: the writer looks at it.
        let provisoire = dossier.appendingPathComponent("mixage.m4a")
        try? FileManager.default.removeItem(at: provisoire)
        let écrivain = try AVAssetWriter(outputURL: provisoire, fileType: .m4a)
        let entrée = AVAssetWriterInput(mediaType: .audio, outputSettings: [
            AVFormatIDKey: kAudioFormatMPEG4AAC,
            AVSampleRateKey: 24_000,
            AVNumberOfChannelsKey: 1,
            AVEncoderBitRateKey: 48_000,
        ])
        entrée.expectsMediaDataInRealTime = false
        écrivain.add(entrée)
        guard lecteur.startReading() else { throw lecteur.error ?? ErreurDeSon.illisible }
        guard écrivain.startWriting() else { throw écrivain.error ?? ErreurDeSon.illisible }
        écrivain.startSession(atSourceTime: .zero)
        while let son = sortie.copyNextSampleBuffer() {
            while !entrée.isReadyForMoreMediaData {
                guard écrivain.status == .writing else { throw écrivain.error ?? ErreurDeSon.illisible }
                try await Task.sleep(for: .milliseconds(5))
            }
            guard entrée.append(son) else { throw écrivain.error ?? ErreurDeSon.illisible }
        }
        guard lecteur.status == .completed else { throw lecteur.error ?? ErreurDeSon.illisible }
        entrée.markAsFinished()
        await écrivain.finishWriting()
        guard écrivain.status == .completed else { throw écrivain.error ?? ErreurDeSon.illisible }
        try? FileManager.default.removeItem(at: cible)
        try FileManager.default.moveItem(at: provisoire, to: cible)
    }

    /// An audio as the speech model reads it: 16 kHz, one channel, 32-bit
    /// float, no header.
    static func pourLeModèle(_ audio: URL, vers cible: URL) async throws {
        let lu = AVURLAsset(url: audio)
        guard let piste = try await lu.loadTracks(withMediaType: .audio).first else { throw ErreurDeSon.illisible }
        let lecteur = try AVAssetReader(asset: lu)
        let sortie = AVAssetReaderTrackOutput(track: piste, outputSettings: pcm(cadence: 16_000, bits: 32))
        lecteur.add(sortie)
        guard lecteur.startReading() else { throw lecteur.error ?? ErreurDeSon.illisible }
        guard FileManager.default.createFile(atPath: cible.path, contents: nil) else { throw ErreurDeSon.illisible }
        let écrit = try FileHandle(forWritingTo: cible)
        defer { try? écrit.close() }
        while let son = sortie.copyNextSampleBuffer() {
            guard let bloc = CMSampleBufferGetDataBuffer(son) else { continue }
            try écrit.write(contentsOf: bloc.dataBytes())
        }
        guard lecteur.status == .completed else { throw lecteur.error ?? ErreurDeSon.illisible }
    }

    private static func pcm(cadence: Int, bits: Int) -> [String: Any] {
        [
            AVFormatIDKey: kAudioFormatLinearPCM,
            AVSampleRateKey: cadence,
            AVNumberOfChannelsKey: 1,
            AVLinearPCMBitDepthKey: bits,
            AVLinearPCMIsFloatKey: bits == 32,
            AVLinearPCMIsBigEndianKey: false,
            AVLinearPCMIsNonInterleaved: false,
        ]
    }

    private static func taille(_ url: URL) -> Int? {
        try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize
    }
}

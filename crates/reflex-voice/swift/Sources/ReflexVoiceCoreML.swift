// reflex-voice-coreml: the Core ML shim behind reflex-voice.
//
// A helper process, not a library: the Rust side spawns it and talks over
// stdin/stdout. This keeps Swift concurrency, Core ML, AVAudioEngine and
// FluidAudio out of the Rust process and needs no C ABI.
//
// Models are loaded only from local directories given on the command line.
// This program never downloads anything and opens no network connection; it
// never calls FluidAudio's download paths (`loadModels(to:)`, `fromHub`,
// `downloadAndLoad`). It writes nothing to disk. Logs go to stderr, and
// FluidAudio's own logging is cut to warnings so no transcript text reaches
// the unified log.
//
// Frames are read on their own thread from the moment the process starts, and
// queued in order. Audio that arrives (or is captured) while the models are
// still loading is transcribed once they are ready, not dropped.
//
// Protocol (all integers little endian):
//   Rust -> helper, on stdin, binary frames: [tag u8][len u32][payload len bytes]
//     'B' begin utterance (key down) with audio fed through 'A'. Payload empty,
//         or a u64: Unix ms of the first sample.
//     'A' audio. Payload is f32 samples, 16 kHz mono, in [-1, 1].
//     'E' end of input (key up). Flush, emit what is left, then {"ev":"done"}.
//     'M' open the default microphone and begin an utterance (key down; --live only).
//         Asks for microphone permission if it was never asked.
//     'S' key up (--live only): the utterance ends with the buffer that holds the key-up
//         instant (at most 300 ms later), then the microphone closes. Between presses
//         the audio engine is kept prepared but not started, so the microphone is closed.
//     'P' + UTF-8 JSON array of strings: the caller's phrases (app names, routine
//         triggers). Replaces the previous list at once (strings are only normalised).
//         Each final is compared with them (two-model, needs RNNTJoint.mlmodelc).
//     'C' + UTF-8 JSON array of strings: context phrases (for example yes/no while a
//         prompt is open), compared together with the P list until replaced.
//     'F' + UTF-8 JSON array of strings: the front app's phrases ("close Slack"),
//         always scored and preferred a little more (Phrases.swift), until replaced.
//     'U' usage request. Emits {"ev":"usage",...}.
//     'Q' quit.
//   helper -> Rust, on stdout, one JSON object per line:
//     {"ev":"mic","status":"authorized|denied|restricted|not_determined"}  (--live only:
//                                     at start, and after a permission request)
//     {"ev":"ready","load_ms":N}
//     {"ev":"partial","text":"...","at_unix_ms":N}  the whole utterance so far, replaces
//                                     the previous one
//     {"ev":"eou","at_unix_ms":N}     end of utterance (model token or key up)
//     {"ev":"final","text":"...","at_unix_ms":N,"audio_ms":N}  transcript of the segment that
//                                     just ended; audio_ms: audio of the press up to its end
//     {"ev":"clip","started_unix_ms":N,"pcm16":"<base64 i16 LE>"}  (--live only) the
//                                     audio of the whole held utterance, sent at key up
//                                     before the last final
//     {"ev":"done"}                   all events for this utterance were sent
//     {"ev":"sound","encoder":"...","utterance":[F...],"words":[{"word","start_ms","end_ms",
//      "vector":[F...]}],"frames":N,"compute_ms":F}  (--live only) one per key press, after
//                                     done: the final model's encoder output mean-pooled over
//                                     the utterance and over each word (word times from the
//                                     final model's token times). No utterance field when
//                                     there was no audio; "error" when it failed.
//     {"ev":"capture","first_sample_ms":F,"start_ms":F,"prepared":B,"held_ms":F,"tail_ms":F,
//      "tail_complete":B}  (--live only) one per microphone press, before its clip: time
//                                     from key down to the first captured sample, engine
//                                     start time, whether the engine was prepared ahead,
//                                     and how far past key up the captured audio reaches
//                                     (0 when the key-up buffer arrived; tail_complete false
//                                     when it did not within 300 ms)
//     A final line also carries "heard" (the transcript before any phrase replaced it:
//     the final model's, or the streaming partial when that was empty) and "partial"
//     (the streaming model's last partial of the segment).
//     {"ev":"hypotheses","heard":"...","chosen":"...","candidates":[{"text","score",
//      "similarity"}],"compute_ms":F,"shortlist_ms":F,"encode_ms":F,"search_ms":F,"listed":N,
//      "lead":F,"short":true,"low_confidence":true}  lead: how far the best phrase led the
//                                     next (absent with fewer than two); short and
//                                     low_confidence: short-utterance mode (absent if not)
//                                     just before a final, when phrases are set and what was
//                                     heard is not empty: the greedy transcript, the phrase
//                                     that replaced it (absent if none), and the shortlisted
//                                     phrases with their score (log-probability relative to
//                                     the greedy transcript) and text similarity
//     {"ev":"phrases","count":N,"build_ms":F}  the last P list is in use
//     {"ev":"trace",...}              diagnostics sent just before a new partial: audio_ms
//                                     (audio received since key down), proc_ms (model time
//                                     for the last step) and, for two-model, where the model
//                                     aligned its first and newest tokens in the audio
//     {"ev":"usage","user_s":F,"sys_s":F,"max_rss_bytes":N,"phys_footprint_bytes":N,"peak_phys_footprint_bytes":N}
//     {"ev":"error","message":"...","kind":"not_permitted|permission_requested|no_input|load|runtime"}
//                                     not_permitted, permission_requested and no_input end a
//                                     key press that recorded nothing; done follows.
//     at_unix_ms is the end of the audio the event reflects: utterance start plus
//     the audio received so far.
//
// Modes:
//   --mode two-model --eou-dir <dir with streaming_encoder.mlmodelc ...> --tdt-dir <dir with Encoder.mlmodelc ...>
//       Partials and end of utterance from parakeet_realtime_eou_120m-v1 (160 ms chunks);
//       each final from Parakeet TDT 0.6B v2 run on the whole segment.
//   --mode unified --unified-dir <dir>
//       Partials from Parakeet Unified 0.6B streaming ([70,2,2] int8 encoder, 320 ms);
//       the final is the same streaming session flushed at key up.
//   Optional: --eou-debounce-ms N (two-model only, default 1280, FluidAudio's default).
//   Optional: --live: microphone frames, mic status and clip events (used by the
//       reflex-voice library; the benchmark runs without it).
//   Optional: --phrase-margin F (two-model): how much lower (log-probability) than the
//       greedy transcript a phrase may score and still replace it (default 8).
//   Optional: --phrase-gap F (two-model): how much the best phrase must beat the next
//       one to replace the transcript (default 3).
//   Optional: --short-mode-ms N (two-model): short-utterance mode for segments of less
//       than N ms of audio (default 0, off; Phrases.swift). --short-gap F: the lead
//       it needs (default 3).
//   Optional: --final-tail-ms N (two-model): silence appended after each segment
//       before the final model reads it (default 500).
//   Optional: --tail-quiet-ms N: at key up, speech has ended (no release tail)
//       when the model ended the utterance, or the last N ms (default 60) are all
//       below the speech threshold (12 dB over the press's noise floor, at least
//       -50 dBFS).
//   Optional: --no-mic (with --live): audio comes in A frames only; the audio engine
//       is not prepared ahead.
//   Optional: --encoder-id ID: echoed in sound lines, so vectors of different encoders
//       are never compared.
//   --shortlist-check: reads one JSON object on stdin, {"phrases","context","front":
//       [String], "heard","partial": String, optional "scores": {phrase: F} and
//       "margin","gap": F, and "audio_ms","short_mode_ms": F for short-utterance mode},
//       prints the shortlist ({"exact","confusable","shortlist",
//       "ms"}) and, with scores, the phrase the rules would choose ("chosen"). No
//       model, no audio: for tests of the shortlist and the choice rules.
//   --check-mic: print the microphone permission status as one mic line and exit.
//       Never prompts and never opens the microphone.
//   --probe-input [--runs N]: times what a key press does before the microphone
//       starts (permission check, engine, input format, converter, tap, prepare)
//       N times (default 5), and whether the input device is running before and
//       after prepare(). Never starts the engine: nothing is recorded.
//   --self-test [--seconds N]: records N s (default 3) from the default input, prints
//       partials, final, timings, input device and permission, and exits. Writes nothing
//       to disk. Models from $REFLEX_MODELS_DIR or ~/Library/Caches/Reflex/models.

import AVFoundation
@preconcurrency import CoreML
import Darwin
import FluidAudio
import Foundation

// MARK: - Output

func unixMs() -> Double { Date().timeIntervalSince1970 * 1000 }

/// Where the current utterance is in time: when its first sample was taken and
/// how much audio has been received since.
final class Clock: @unchecked Sendable {
    private let lock = NSLock()
    private var startUnixMs = 0.0
    private var samples = 0
    func begin(_ start: Double) { lock.withLock { startUnixMs = start; samples = 0 } }
    func add(_ n: Int) { lock.withLock { samples += n } }
    var startMs: Double { lock.withLock { startUnixMs } }
    /// End of the audio received so far, in Unix ms.
    var atMs: Int { lock.withLock { Int(startUnixMs + Double(samples) / 16.0) } }
}

let clock = Clock()

final class Out: @unchecked Sendable {
    private let lock = NSLock()
    /// When set (self-test), events go here instead of stdout.
    var hook: (([String: Any]) -> Void)?
    func send(_ obj: [String: Any]) {
        var obj = obj
        if let ev = obj["ev"] as? String, ["partial", "eou", "final"].contains(ev), obj["at_unix_ms"] == nil {
            obj["at_unix_ms"] = clock.atMs
        }
        if let hook {
            hook(obj)
            return
        }
        guard let data = try? JSONSerialization.data(withJSONObject: obj, options: [.sortedKeys]) else { return }
        lock.lock()
        defer { lock.unlock() }
        FileHandle.standardOutput.write(data)
        FileHandle.standardOutput.write(Data([0x0A]))
    }
}

let out = Out()

/// Whether speech had ended in the press so far, for the release tail: at
/// key up, a press whose speech has ended gets no tail, so normal presses
/// pay nothing. Fed the press's audio as it arrives (microphone or `A`
/// frames) and told by the streaming model when it ends an utterance.
///
/// Speech has ended when the streaming model said so (end of utterance,
/// no new partial since), or when the last `quietMs` of the press are all
/// below the speech threshold: `aboveFloorDb` over the press's noise floor
/// (its 10th percentile 20 ms level), and at least `minLevelDb` (the
/// library's `SpeechDetector` rule). Anything else (a word still going, a
/// noisy room) gets the tail: a cut word costs more than a short wait.
final class SpeechState: @unchecked Sendable {
    private let lock = NSLock()
    private var levels: [Float] = []
    private var partial: [Float] = []
    private var modelEnded = false
    var quietMs = 60
    var aboveFloorDb: Float = 12
    var minLevelDb: Float = -50

    func reset() {
        lock.withLock {
            levels.removeAll()
            partial.removeAll()
            modelEnded = false
        }
    }

    func add(_ samples: [Float]) {
        lock.withLock {
            partial += samples
            var k = 0
            while partial.count - k >= 320 {
                var sum: Float = 0
                for x in partial[k..<(k + 320)] { sum += x * x }
                levels.append(10 * log10(max(sum / 320, 1e-12)))
                k += 320
            }
            partial.removeFirst(k)
            if levels.count > 4096 { levels.removeFirst(levels.count - 4096) }
        }
    }

    func modelSaysEnded() { lock.withLock { modelEnded = true } }
    func modelHeardMore() { lock.withLock { modelEnded = false } }

    /// Whether speech had ended, and why (for the trace line).
    func ended() -> (Bool, String) {
        lock.withLock {
            if modelEnded { return (true, "model") }
            let n = max(1, quietMs / 20)
            guard levels.count >= n else { return (false, "short") }
            let sorted = levels.sorted()
            let rank = Int((0.1 * Double(sorted.count)).rounded(.up))
            let threshold = max(sorted[max(rank, 1) - 1] + aboveFloorDb, minLevelDb)
            if levels.suffix(n).allSatisfy({ $0 < threshold }) { return (true, "quiet end") }
            return (false, "sound at key up")
        }
    }
}

let speech = SpeechState()

func log(_ s: String) {
    FileHandle.standardError.write(Data("reflex-voice-coreml: \(s)\n".utf8))
}

func usage() -> [String: Any] {
    var ru = rusage()
    getrusage(RUSAGE_SELF, &ru)
    let user = Double(ru.ru_utime.tv_sec) + Double(ru.ru_utime.tv_usec) / 1e6
    let sys = Double(ru.ru_stime.tv_sec) + Double(ru.ru_stime.tv_usec) / 1e6
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
    let kr = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
            task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
        }
    }
    var obj: [String: Any] = [
        "ev": "usage", "user_s": user, "sys_s": sys,
        // On macOS ru_maxrss is in bytes.
        "max_rss_bytes": Int(ru.ru_maxrss),
    ]
    if kr == KERN_SUCCESS {
        obj["phys_footprint_bytes"] = Int(info.phys_footprint)
        obj["peak_phys_footprint_bytes"] = Int(info.ledger_phys_footprint_peak)
    }
    return obj
}

// MARK: - Input

func readExactly(_ n: Int) -> Data? {
    var buf = Data()
    while buf.count < n {
        guard let chunk = try? FileHandle.standardInput.read(upToCount: n - buf.count), !chunk.isEmpty else {
            return nil
        }
        buf.append(chunk)
    }
    return buf
}

func readFrame() -> (UInt8, Data)? {
    guard let head = readExactly(5) else { return nil }
    let tag = head[head.startIndex]
    let len = head.subdata(in: (head.startIndex + 1)..<(head.startIndex + 5)).withUnsafeBytes {
        $0.loadUnaligned(as: UInt32.self).littleEndian
    }
    if len == 0 { return (tag, Data()) }
    guard let body = readExactly(Int(len)) else { return nil }
    return (tag, body)
}

/// A frame's `u32` little-endian payload; 0 when shorter.
func u32(_ d: Data) -> UInt32 {
    guard d.count >= 4 else { return 0 }
    return d.withUnsafeBytes { $0.loadUnaligned(as: UInt32.self).littleEndian }
}

func floats(_ d: Data) -> [Float] {
    d.withUnsafeBytes { raw in
        Array(raw.bindMemory(to: Float.self))
    }
}

func pcmBuffer(_ samples: [Float]) -> AVAudioPCMBuffer? {
    guard
        let fmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false),
        let buf = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: AVAudioFrameCount(samples.count))
    else { return nil }
    buf.frameLength = AVAudioFrameCount(samples.count)
    samples.withUnsafeBufferPointer { src in
        buf.floatChannelData![0].update(from: src.baseAddress!, count: samples.count)
    }
    return buf
}

// MARK: - Engines

protocol Engine {
    func begin() async throws
    func audio(_ samples: [Float]) async throws
    func end() async throws
    /// Pooled encoder vectors of the held utterance (live mode), computed
    /// after its final. `nil` when the engine has none.
    func sound(clip: [Float]) throws -> [String: Any]?
    /// The caller's phrases, preferred over the greedy transcript when the
    /// audio supports them about as well. Ignored by engines without it.
    func setPhrases(_ list: [String])
    /// Phrases for the coming presses only (for example yes/no while a
    /// prompt is open), scored with the global list.
    func setContext(_ list: [String])
    /// The front app's phrases: always scored, preferred a little more.
    func setFront(_ list: [String])
}

extension Engine {
    func sound(clip: [Float]) throws -> [String: Any]? { nil }
    func setPhrases(_ list: [String]) {}
    func setContext(_ list: [String]) {}
    func setFront(_ list: [String]) {}
}

/// Encoder frames of the final model: 80 ms each (10 ms mel hop, 8x subsampling).
let encoderFrameMs = 80.0
/// The final model's encoder takes at most 15 s (1501 mel frames) per call.
let encoderWindowSamples = 240_000
let encoderMelFrames = 1501

func soundError(_ m: String) -> NSError {
    NSError(domain: "reflex.sound", code: 1, userInfo: [NSLocalizedDescriptionKey: m])
}

/// Copies `mel` [1, 128, T] into a zero-filled [1, 128, frames] array.
func padMel(_ mel: MLMultiArray, frames: Int) throws -> MLMultiArray {
    guard mel.shape.count == 3, mel.dataType == .float32 else { throw soundError("unexpected mel layout") }
    let rows = mel.shape[1].intValue
    let t = min(mel.shape[2].intValue, frames)
    let out = try MLMultiArray(shape: [1, NSNumber(value: rows), NSNumber(value: frames)], dataType: .float32)
    let dst = out.dataPointer.bindMemory(to: Float.self, capacity: out.count)
    dst.update(repeating: 0, count: out.count)
    let src = mel.dataPointer.bindMemory(to: Float.self, capacity: mel.count)
    let (sr, sc) = (mel.strides[1].intValue, mel.strides[2].intValue)
    let (dr, dc) = (out.strides[1].intValue, out.strides[2].intValue)
    for r in 0..<rows {
        for c in 0..<t { dst[r * dr + c * dc] = src[r * sr + c * sc] }
    }
    return out
}

/// The first `count` frames of an encoder output [1, dim, frames], one array per frame.
func encoderFrames(_ e: MLMultiArray, count: Int) throws -> [[Float]] {
    guard e.shape.count == 3, e.dataType == .float32 else { throw soundError("unexpected encoder output layout") }
    let dim = e.shape[1].intValue
    let n = min(count, e.shape[2].intValue)
    let p = e.dataPointer.bindMemory(to: Float.self, capacity: e.count)
    let (sd, sf) = (e.strides[1].intValue, e.strides[2].intValue)
    return (0..<n).map { f in (0..<dim).map { d in p[d * sd + f * sf] } }
}

func meanPool(_ frames: ArraySlice<[Float]>) -> [Float]? {
    guard let first = frames.first else { return nil }
    var sum = [Double](repeating: 0, count: first.count)
    for f in frames { for i in 0..<f.count { sum[i] += Double(f[i]) } }
    return sum.map { Float($0 / Double(frames.count)) }
}

/// Partials and end of utterance from the streaming EOU model, finals from TDT v2.
final class TwoModelEngine: Engine, @unchecked Sendable {
    let eou: StreamingEouAsrManager
    let tdt: AsrManager
    // Audio of the current segment (since begin or the last end of utterance).
    var segment: [Float] = []
    var lastPartial = ""
    // Samples received since key down, and the value at the last streaming reset
    // (token timestamps from FluidAudio count from that reset).
    var utteranceSamples = 0
    var streamStartSamples = 0
    var finalsThisUtterance = 0
    var lastTokenCount = 0
    let state = NSLock()
    var eouFired = false
    // The final model's own Core ML models, for the sound vectors.
    let tdtModels: AsrModels
    // Where the open segment starts in the utterance, and the words the final
    // model found so far, with times in the utterance (ms).
    var segmentStartSamples = 0
    var words: [(word: String, startMs: Double, endMs: Double)] = []
    /// Scores the caller's phrases on each final; nil without RNNTJoint.mlmodelc.
    var scorer: PhraseScorer?
    /// How much lower (log-probability) than the greedy transcript a phrase
    /// may score and still replace it, and by how much it must beat the next
    /// phrase. Tuned on synthetic speech (README, "Preferring known phrases").
    var phraseMargin: Float = 8
    /// 3, not 1: on kept real speech, a misheard "close chrome" became
    /// another "close ..." phrase with a lead of 1.6 over the next, while
    /// every right replacement led by 3.8 or more (README).
    var phraseGap: Float = 3

    init(eouDir: URL, tdtDir: URL, debounceMs: Int) async throws {
        let cfg = MLModelConfiguration()
        cfg.computeUnits = .cpuAndNeuralEngine
        eou = StreamingEouAsrManager(configuration: cfg, chunkSize: .ms160, eouDebounceMs: debounceMs)
        try await eou.loadModels(from: eouDir)
        let models = try AsrModels.loadLocal(from: tdtDir, version: .v2)
        tdt = AsrManager(config: .default)
        try await tdt.loadModels(models)
        tdtModels = models
        do {
            scorer = try PhraseScorer(tdtDir: tdtDir)
        } catch {
            log("phrases off: \(error.localizedDescription)")
        }
        await eou.setPartialCallback { [weak self] text in
            guard let self else { return }
            let changed = self.state.withLock {
                let c = text != self.lastPartial && !text.isEmpty
                if c { self.lastPartial = text }
                return c
            }
            if changed {
                speech.modelHeardMore()
                out.send(["ev": "partial", "text": text])
            }
        }
        await eou.setEouCallback { [weak self] _ in
            guard let self else { return }
            self.state.withLock { self.eouFired = true }
            speech.modelSaysEnded()
        }
    }

    /// Silence fed to the streaming model before each key press (live mode
    /// only). Without it, a word that starts at the very first sample was
    /// missing from the partials in one run on synthetic speech; the final
    /// model gets only the real audio.
    var leadInSamples = 0
    /// Silence appended after each segment's audio for the final model
    /// (`--final-tail-ms`, default 500 ms): see `finalizeSegment`.
    var finalTailSamples = 8000

    func begin() async throws {
        await eou.reset()
        segment.removeAll()
        utteranceSamples = 0
        segmentStartSamples = 0
        words.removeAll()
        streamStartSamples = -leadInSamples
        if leadInSamples > 0, let buf = pcmBuffer([Float](repeating: 0, count: leadInSamples)) {
            _ = try await eou.process(audioBuffer: buf)
        }
        finalsThisUtterance = 0
        lastTokenCount = 0
        state.withLock {
            lastPartial = ""
            eouFired = false
        }
    }

    func finalizeSegment() async throws {
        out.send(["ev": "eou"])
        let samples = segment
        segment.removeAll()
        let partial = state.withLock { () -> String in
            let p = lastPartial
            lastPartial = ""
            return p
        }
        var text = ""
        // What the models heard, before any phrase: sent with the final so
        // the library can refuse a replacement and the app can read it.
        var heard = ""
        var timings: [TokenTiming] = []
        if !samples.isEmpty {
            // The final model reads a word cut off at the very end of its input
            // worse than the same word followed by silence: on 10 kept presses
            // of real speech, the audio as cut at key up (about 100 ms after the
            // last word) gave a wrong app name in two commands where the same
            // audio with 600 ms of silence after it gave one right and the
            // other close enough for the phrases (`replay --tail-ms 100`
            // against `--tail-ms 600`, README "Preferring known phrases").
            // So silence is appended.
            var padded = samples
            if finalTailSamples > 0 { padded.append(contentsOf: [Float](repeating: 0, count: finalTailSamples)) }
            // TDT needs at least one second of audio; pad short segments with silence.
            if padded.count < 16000 { padded.append(contentsOf: [Float](repeating: 0, count: 16000 - padded.count)) }
            var decoderState = try TdtDecoderState()
            // With phrases, the encoder pass they may need starts now, beside
            // the final model, instead of after it.
            var early: Task<[[Float]], Error>? = nil
            if let scorer, !scorer.isEmpty, padded.count <= encoderWindowSamples {
                let audio = padded
                early = Task.detached { try self.encode(audio) }
            }
            let result = try await tdt.transcribe(padded, decoderState: &decoderState)
            text = result.text
            heard = text
            timings = result.tokenTimings ?? []
            if let scorer, let early {
                text = try await preferPhrase(
                    scorer, frames: { try await early.value }, heard: text, partial: partial,
                    tokens: timings.map { $0.tokenId }, audioMs: Double(samples.count) / 16)
            }
            // The final model sometimes returns nothing for a short segment
            // whose start was cut, while the streaming model heard words
            // (synthetic speech with 120 ms clipped off: 3 of 5 empty finals).
            // Its words are better than an empty final.
            if heard.trimmingCharacters(in: .whitespaces).isEmpty, !partial.isEmpty {
                heard = partial
                if text.trimmingCharacters(in: .whitespaces).isEmpty { text = partial }
                out.send(["ev": "trace", "final_from_partial": true])
            }
        }
        // Audio of the press up to the end of this segment: the final's
        // `audio_ms` (the library calls a press short by it).
        let audioMs = (segmentStartSamples + samples.count) / 16
        out.send(["ev": "final", "text": text, "heard": heard, "partial": partial, "audio_ms": audioMs])
        finalsThisUtterance += 1
        // After the final is out: the final model's per-token times, merged
        // into words and moved from segment time to utterance time.
        let offsetMs = Double(segmentStartSamples) / 16.0
        for w in buildWordTimings(from: timings) {
            words.append((w.word, offsetMs + w.startTime * 1000, offsetMs + w.endTime * 1000))
        }
        segmentStartSamples += samples.count
    }

    func setPhrases(_ list: [String]) {
        guard let scorer else {
            if !list.isEmpty { log("phrases ignored: RNNTJoint.mlmodelc missing") }
            return
        }
        let ms = scorer.setPhrases(list)
        out.send(["ev": "phrases", "count": list.count, "build_ms": ms])
    }

    func setContext(_ list: [String]) { scorer?.setContext(list) }
    func setFront(_ list: [String]) { scorer?.setFront(list) }

    /// Compares what was heard with the phrases (see Phrases.swift), sends a
    /// hypotheses line when any phrase was close, and returns the text of
    /// the final: the chosen phrase, or what was heard.
    func preferPhrase(
        _ scorer: PhraseScorer, frames: () async throws -> [[Float]], heard: String, partial: String, tokens: [Int],
        audioMs: Double
    ) async throws -> String {
        let t = Date()
        guard let d = try await scorer.decide(
            heard: heard, partial: partial, tokens: tokens, margin: phraseMargin, gap: phraseGap, audioMs: audioMs,
            encode: frames)
        else { return heard }
        var obj: [String: Any] = [
            "ev": "hypotheses", "heard": heard,
            "candidates": d.candidates.prefix(5).map {
                ["text": $0.text, "score": Double($0.score), "similarity": Double($0.similarity)]
            },
            "compute_ms": Date().timeIntervalSince(t) * 1000, "shortlist_ms": d.shortlistMs,
            "encode_ms": d.encodeMs, "search_ms": d.searchMs, "listed": d.listed,
        ]
        if let chosen = d.chosen { obj["chosen"] = chosen }
        if let lead = d.lead { obj["lead"] = Double(lead) }
        if d.short { obj["short"] = true }
        if d.lowConfidence { obj["low_confidence"] = true }
        out.send(obj)
        return d.chosen ?? heard
    }

    /// The final model's encoder frames for `clip`, 15 s windows.
    func encode(_ clip: [Float]) throws -> [[Float]] {
        guard let encoder = tdtModels.encoder else { throw soundError("no encoder") }
        var frames: [[Float]] = []
        var start = 0
        while start < clip.count {
            let n = min(encoderWindowSamples, clip.count - start)
            let audio = try MLMultiArray(shape: [1, NSNumber(value: n)], dataType: .float32)
            let dst = audio.dataPointer.bindMemory(to: Float.self, capacity: n)
            clip.withUnsafeBufferPointer { dst.update(from: $0.baseAddress! + start, count: n) }
            let len = try MLMultiArray(shape: [1], dataType: .int32)
            len[0] = NSNumber(value: n)
            let pre = try tdtModels.preprocessor.prediction(
                from: MLDictionaryFeatureProvider(dictionary: ["audio_signal": audio, "audio_length": len]))
            guard let mel = pre.featureValue(for: "mel")?.multiArrayValue,
                let melLen = pre.featureValue(for: "mel_length")?.multiArrayValue
            else { throw soundError("preprocessor gave no mel") }
            let enc = try encoder.prediction(
                from: MLDictionaryFeatureProvider(dictionary: [
                    "mel": try padMel(mel, frames: encoderMelFrames), "mel_length": melLen,
                ]))
            guard let e = enc.featureValue(for: "encoder")?.multiArrayValue,
                let el = enc.featureValue(for: "encoder_length")?.multiArrayValue
            else { throw soundError("encoder gave no output") }
            frames += try encoderFrames(e, count: el[0].intValue)
            start += n
        }
        return frames
    }

    /// Runs the final model's preprocessor and encoder on the held utterance
    /// (15 s windows), and mean-pools the encoder frames over the utterance
    /// and over each word's time span.
    func sound(clip: [Float]) throws -> [String: Any]? {
        guard tdtModels.encoder != nil, !clip.isEmpty else { return nil }
        let frames = try encode(clip)
        guard let utterance = meanPool(frames[...]) else { return nil }
        var wordList: [[String: Any]] = []
        for w in words {
            let lo = max(0, min(frames.count - 1, Int(w.startMs / encoderFrameMs)))
            let hi = max(lo + 1, min(frames.count, Int((w.endMs / encoderFrameMs).rounded(.up))))
            guard let v = meanPool(frames[lo..<hi]) else { continue }
            wordList.append([
                "word": w.word, "start_ms": Int(w.startMs.rounded()), "end_ms": Int(w.endMs.rounded()), "vector": v,
            ])
        }
        return ["utterance": utterance, "words": wordList, "frames": frames.count]
    }

    func audio(_ samples: [Float]) async throws {
        segment.append(contentsOf: samples)
        utteranceSamples += samples.count
        guard let buf = pcmBuffer(samples) else { throw NSError(domain: "reflex", code: 1) }
        let t = Date()
        _ = try await eou.process(audioBuffer: buf)
        let procMs = Date().timeIntervalSince(t) * 1000
        // Trace where partial latency goes: audio received so far, compute time of this
        // step, and where the model aligned the newest token in the audio.
        let ts = await eou.getTokenTimestampsMs()
        if ts.count != lastTokenCount {
            lastTokenCount = ts.count
            var trace: [String: Any] = [
                "ev": "trace", "audio_ms": Double(utteranceSamples) / 16.0, "proc_ms": procMs, "tokens": ts.count,
            ]
            let offset = Double(streamStartSamples) / 16.0
            if let first = ts.first { trace["first_token_audio_ms"] = offset + Double(first) }
            if let last = ts.last { trace["last_token_audio_ms"] = offset + Double(last) }
            out.send(trace)
        }
        let fired = state.withLock {
            let f = eouFired
            eouFired = false
            return f
        }
        if fired {
            try await finalizeSegment()
            // The next utterance while the key is held starts from fresh streaming state.
            await eou.reset()
            streamStartSamples = utteranceSamples
            lastTokenCount = 0
        }
    }

    func end() async throws {
        // Flush the streaming model so the last partial covers all audio.
        if !segment.isEmpty { _ = try await eou.finish() }
        // Finalize the open segment unless an end-of-utterance token already
        // finalized this utterance and nothing was said since (only silence
        // before key up): that would send a second, empty final. A key tap
        // with no audio at all still gets its end of utterance and an empty final.
        let saidMore = state.withLock { !lastPartial.isEmpty }
        if finalsThisUtterance == 0 || saidMore {
            try await finalizeSegment()
        }
        await eou.reset()
    }
}

/// Partials and final from one Parakeet Unified streaming session.
final class UnifiedEngine: Engine, @unchecked Sendable {
    let mgr: StreamingUnifiedAsrManager
    var lastPartial = ""
    var utteranceSamples = 0

    init(dir: URL) async throws {
        let cfg = MLModelConfiguration()
        cfg.computeUnits = .cpuAndNeuralEngine
        mgr = StreamingUnifiedAsrManager(
            configuration: cfg, config: UnifiedConfig(leftFrames: 70, chunkFrames: 2, rightFrames: 2),
            encoderPrecision: .int8)
        try await mgr.loadModels(from: dir)
    }

    func begin() async throws {
        try await mgr.reset()
        lastPartial = ""
        utteranceSamples = 0
    }

    func audio(_ samples: [Float]) async throws {
        guard let buf = pcmBuffer(samples) else { throw NSError(domain: "reflex", code: 1) }
        utteranceSamples += samples.count
        let t = Date()
        try await mgr.appendAudio(buf)
        try await mgr.processBufferedAudio()
        let procMs = Date().timeIntervalSince(t) * 1000
        let text = await mgr.getPartialTranscript()
        if text != lastPartial && !text.isEmpty {
            lastPartial = text
            out.send(["ev": "trace", "audio_ms": Double(utteranceSamples) / 16.0, "proc_ms": procMs])
            out.send(["ev": "partial", "text": text])
        }
    }

    func end() async throws {
        let text = try await mgr.finish()
        out.send(["ev": "eou"])
        out.send(["ev": "final", "text": text, "audio_ms": utteranceSamples / 16])
        try await mgr.reset()
    }
}

// MARK: - Microphone

/// Microphone permission as TCC reports it. Never prompts.
func micStatus() -> String {
    switch AVCaptureDevice.authorizationStatus(for: .audio) {
    case .authorized: return "authorized"
    case .denied: return "denied"
    case .restricted: return "restricted"
    case .notDetermined: return "not_determined"
    @unknown default: return "unknown"
    }
}

/// The permission as a fresh process sees it. TCC answers each process
/// itself; this guards against a status this long-running helper read before
/// the user changed it in System Settings. Costs one short process launch,
/// only when this process does not see "authorized".
func freshMicStatus() -> String {
    guard let exe = Bundle.main.executableURL else { return micStatus() }
    let p = Process()
    p.executableURL = exe
    p.arguments = ["--check-mic"]
    let pipe = Pipe()
    p.standardOutput = pipe
    p.standardError = FileHandle.nullDevice
    do { try p.run() } catch { return micStatus() }
    p.waitUntilExit()
    let data = pipe.fileHandleForReading.readDataToEndOfFile()
    guard let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
        let status = obj["status"] as? String
    else { return micStatus() }
    return status
}

enum MicAccess {
    case allowed
    /// The macOS prompt was just shown; this press cannot record.
    case requested
    /// Denied or restricted.
    case refused(String)
}

/// Whether the microphone may be used now. Never blocks on the user: if
/// permission was never asked, the macOS prompt is shown (in the name of
/// the responsible app: the app that launched this helper, or the terminal
/// in development) and this key press fails at once with "requested"; the
/// next press records once the user clicked Allow. No restart is needed:
/// the status is read again at every key press.
func micAccess() -> MicAccess {
    var status = micStatus()
    if status != "authorized" { status = freshMicStatus() }
    out.send(["ev": "mic", "status": status])
    switch status {
    case "authorized": return .allowed
    case "not_determined":
        AVCaptureDevice.requestAccess(for: .audio) { _ in
            out.send(["ev": "mic", "status": micStatus()])
        }
        return .requested
    default: return .refused(status)
    }
}


enum Cmd {
    case begin(Double)
    case audio([Float])
    case end
    case usage
    /// The caller's phrase list (frame P).
    case phrases([String])
    /// The caller's context phrases (frame C).
    case context([String])
    /// The front app's phrases (frame F).
    case front([String])
    /// The utterance could not start; report it and close it.
    case failed(kind: String, message: String)
}

/// The default input device's id, or 0.
func defaultInputDevice() -> AudioDeviceID {
    var dev = AudioDeviceID(0)
    var size = UInt32(MemoryLayout<AudioDeviceID>.size)
    var addr = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyDefaultInputDevice,
        mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    guard AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size, &dev) == noErr
    else { return 0 }
    return dev
}

/// The input device asked for with `--mic-device <uid>` (a Core Audio
/// device UID, the same as `AVCaptureDevice.uniqueID`); `nil`: the system
/// default.
let micDeviceUID = arg("--mic-device")

/// The device with Core Audio UID `uid`, if present and able to record.
func inputDevice(uid: String) -> AudioDeviceID? {
    var dev = AudioDeviceID(0)
    var size = UInt32(MemoryLayout<AudioDeviceID>.size)
    var cf = uid as CFString
    var addr = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyTranslateUIDToDevice,
        mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    let status = withUnsafeMutablePointer(to: &cf) { q in
        AudioObjectGetPropertyData(
            AudioObjectID(kAudioObjectSystemObject), &addr,
            UInt32(MemoryLayout<CFString>.size), q, &size, &dev)
    }
    guard status == noErr, dev != kAudioObjectUnknown else { return nil }
    // Input channels: an output-only device cannot be recorded from.
    var streams = AudioObjectPropertyAddress(
        mSelector: kAudioDevicePropertyStreams,
        mScope: kAudioDevicePropertyScopeInput, mElement: kAudioObjectPropertyElementMain)
    var bytes = UInt32(0)
    guard AudioObjectGetPropertyDataSize(dev, &streams, 0, nil, &bytes) == noErr, bytes > 0
    else { return nil }
    return dev
}

/// Whether the missing device was already reported, so a run logs it once
/// (again only after the device was seen in between).
private var micDeviceMissingLogged = false

/// The input device to capture from: the one asked for when present, else
/// the system default (one stderr line; the press goes on).
func chosenInputDevice() -> AudioDeviceID {
    guard let uid = micDeviceUID else { return defaultInputDevice() }
    if let dev = inputDevice(uid: uid) {
        micDeviceMissingLogged = false
        return dev
    }
    if !micDeviceMissingLogged {
        micDeviceMissingLogged = true
        log("input device \(uid) is not present; using the system default input")
    }
    return defaultInputDevice()
}

func hostMs(_ from: UInt64, _ to: UInt64) -> Double {
    (AVAudioTime.seconds(forHostTime: to) - AVAudioTime.seconds(forHostTime: from)) * 1000
}

/// An engine with its input tap installed and `prepare()` done, but not
/// started: the input device is not running, so the microphone is closed.
private struct Prepared {
    let engine: AVAudioEngine
    let device: AudioDeviceID
    let conv: AVAudioConverter
    let observer: NSObjectProtocol
}

/// Captures the chosen input device (`--mic-device`, else the system
/// default) with AVAudioEngine, converted to 16 kHz
/// mono f32, only between `start` and `stop`.
///
/// Between presses the engine is kept prepared but stopped (`warmUp`), so a key
/// down only starts it. The microphone runs only from `start` until the
/// buffer that holds the end instant has arrived (at most `tailWaitMs`
/// after it); the audio after that instant is cut. The end instant is key
/// up plus the release tail (`stop(tailMs:)`), or key up when speech had
/// already ended (`speech`). A cancel or a key down during the tail ends
/// the press at once. The engine is
/// made again when the default input device or the engine's configuration
/// changes. After each press a `capture` line reports the time from key down
/// to the first captured sample.
final class Mic: @unchecked Sendable {
    static let tailWaitMs = 300
    private let sink: AsyncStream<Cmd>.Continuation
    /// Owns `prepared`; engine work happens here, off the audio thread.
    private let queue = DispatchQueue(label: "reflex-voice.mic")
    private var prepared: Prepared?

    private let lock = NSLock()
    // Under `lock`: the press in progress.
    private var press = 0
    private var active = false
    private var begun = false
    private var pending: [Float] = []
    private var keyDownHost: UInt64 = 0
    private var keyUpHost: UInt64?
    /// Key up plus the release tail granted: where the audio is cut.
    private var endHost: UInt64?
    private var tailGranted = 0
    /// The tail asked at key up, and whether it was decided (see `decide`).
    private var tailAsked = 0
    private var decided = true
    private var firstHost: UInt64?
    private var lastEndHost: UInt64?
    private var startMs = 0.0
    private var wasPrepared = false

    init(sink: AsyncStream<Cmd>.Continuation) { self.sink = sink }

    /// Prepares the engine ahead of the first key press, if the microphone is
    /// already allowed (never prompts). Does not start it.
    func warmUp() {
        queue.async { self.prepareIfAllowed() }
    }

    /// `warmUp`, waiting for it (self-test).
    func warmUpNow() {
        queue.sync { self.prepareIfAllowed() }
    }

    private func prepareIfAllowed() {
        guard prepared == nil, micStatus() == "authorized" else { return }
        prepared = build()
    }

    /// On `queue`.
    private func build() -> Prepared? {
        let engine = AVAudioEngine()
        var device = chosenInputDevice()
        let input = engine.inputNode
        if device != defaultInputDevice(), let unit = input.audioUnit {
            // Before the format is read and the tap installed.
            var id = device
            let status = AudioUnitSetProperty(
                unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0,
                &id, UInt32(MemoryLayout<AudioDeviceID>.size))
            if status != noErr {
                log("cannot select input device \(micDeviceUID ?? "?") (\(status)); using the system default input")
                device = defaultInputDevice()
            }
        }
        let inFmt = input.outputFormat(forBus: 0)
        guard inFmt.sampleRate > 0, inFmt.channelCount > 0,
            let outFmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false),
            let conv = AVAudioConverter(from: inFmt, to: outFmt)
        else { return nil }
        conv.downmix = true
        let rate = inFmt.sampleRate
        input.installTap(onBus: 0, bufferSize: 1600, format: inFmt) { [weak self] buf, when in
            self?.captured(buf, when, conv: conv, outFmt: outFmt, rate: rate)
        }
        engine.prepare()
        let observer = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil
        ) { [weak self] _ in
            guard let self else { return }
            self.queue.async { self.drop(engine) }
        }
        return Prepared(engine: engine, device: device, conv: conv, observer: observer)
    }

    /// On `queue`.
    private func teardown(_ p: Prepared) {
        NotificationCenter.default.removeObserver(p.observer)
        p.engine.inputNode.removeTap(onBus: 0)
        p.engine.stop()
    }

    /// The engine's configuration changed (device or format): ends any press
    /// and makes the engine again. On `queue`.
    private func drop(_ engine: AVAudioEngine) {
        guard let p = prepared, p.engine === engine else { return }
        prepared = nil
        teardown(p)
        if !finish(press: nil, complete: false) { prepareIfAllowed() }
    }

    func start() {
        let down = mach_absolute_time()
        // A press still waiting for its tail ends now.
        finish(press: nil, complete: false)
        switch micAccess() {
        case .allowed: break
        case .requested:
            sink.yield(.failed(
                kind: "permission_requested",
                message: "macOS is asking for microphone permission: click Allow, then press the talk key again"))
            return
        case .refused(let status):
            sink.yield(.failed(
                kind: "not_permitted",
                message: "microphone permission is \(status): turn it on in System Settings > Privacy & Security > Microphone"))
            return
        }
        queue.sync {
            var ready = true
            if let p = prepared, p.device != chosenInputDevice() {
                prepared = nil
                teardown(p)
            }
            if prepared == nil {
                ready = false
                prepared = build()
            }
            guard let p = prepared else {
                sink.yield(.failed(kind: "no_input", message: "no audio input device"))
                return
            }
            p.conv.reset()
            speech.reset()
            lock.withLock {
                press += 1
                active = true
                begun = false
                pending = []
                keyDownHost = down
                keyUpHost = nil
                endHost = nil
                tailGranted = 0
                tailAsked = 0
                decided = true
                firstHost = nil
                lastEndHost = nil
                wasPrepared = ready
            }
            let t = mach_absolute_time()
            do {
                try p.engine.start()
            } catch {
                lock.withLock { active = false }
                prepared = nil
                teardown(p)
                sink.yield(.failed(kind: "no_input", message: "cannot start audio input: \(error.localizedDescription)"))
                return
            }
            let started = mach_absolute_time()
            // The utterance starts when the engine has started; audio that
            // arrived meanwhile follows at once.
            lock.withLock {
                startMs = hostMs(t, started)
                sink.yield(.begin(unixMs()))
                begun = true
                if !pending.isEmpty {
                    sink.yield(.audio(pending))
                    pending = []
                }
            }
        }
    }

    /// Key up, with a release tail of up to `tailMs`. Whether speech had
    /// ended is decided on the audio up to key up, when the buffer holding
    /// key up arrives (or `tailWaitMs` after key up at the latest): if it
    /// had, the press ends at key up as without a tail; otherwise it ends
    /// when the buffer holding key up plus the tail has arrived, or
    /// `tailWaitMs` after that instant. A second call with 0 during the
    /// tail (a cancel) ends the press now.
    func stop(tailMs: Int = 0) {
        let up = mach_absolute_time()
        let tail = max(0, tailMs)
        let (n, cut): (Int?, Bool) = lock.withLock {
            guard active else { return (nil, false) }
            if keyUpHost != nil { return (tail == 0 && (tailGranted > 0 || !decided) ? press : nil, true) }
            keyUpHost = up
            if tail > 0 {
                tailAsked = tail
                decided = false
            } else {
                endHost = up
            }
            return (press, false)
        }
        guard let n else { return }
        if cut {
            finish(press: n, complete: false)
            return
        }
        if tail == 0 {
            queue.asyncAfter(deadline: .now() + .milliseconds(Mic.tailWaitMs)) { [weak self] in
                self?.finish(press: n, complete: false)
            }
            return
        }
        // The key-up buffer is late: decide on what arrived.
        queue.asyncAfter(deadline: .now() + .milliseconds(Mic.tailWaitMs)) { [weak self] in
            guard let self, let granted = self.decide(press: n) else { return }
            if granted == 0 {
                self.finish(press: n, complete: false)
            } else {
                self.queue.asyncAfter(deadline: .now() + .milliseconds(granted)) { [weak self] in
                    self?.finish(press: n, complete: false)
                }
            }
        }
    }

    /// Decides the release tail of press `n` from the audio so far, once:
    /// the tail granted, or nil when already decided (or another press).
    /// Sets where the audio is cut and reports the tail.
    private func decide(press n: Int) -> Int? {
        let claimed: (up: UInt64, asked: Int)? = lock.withLock {
            guard active, press == n, !decided, let up = keyUpHost else { return nil }
            decided = true
            return (up, tailAsked)
        }
        guard let claimed else { return nil }
        let (done, why) = speech.ended()
        let tail = done ? 0 : claimed.asked
        lock.withLock {
            tailGranted = tail
            endHost = claimed.up + AVAudioTime.hostTime(forSeconds: Double(tail) / 1000)
        }
        out.send(["ev": "trace", "release_tail_ms": tail, "why": why])
        out.send(["ev": "tail", "ms": tail])
        return tail
    }

    /// Audio thread.
    private func captured(
        _ buf: AVAudioPCMBuffer, _ when: AVAudioTime, conv: AVAudioConverter, outFmt: AVAudioFormat, rate: Double
    ) {
        let frames = Double(buf.frameLength)
        let bufHost = when.isHostTimeValid
            ? when.hostTime
            : mach_absolute_time() - min(mach_absolute_time(), AVAudioTime.hostTime(forSeconds: frames / rate))
        let (n, cutHost, upHost, undecided): (Int?, UInt64?, UInt64?, Bool) = lock.withLock {
            (active ? press : nil, endHost, keyUpHost, !decided)
        }
        guard let n else { return }
        // Frames of this buffer before `host`, if it falls in this buffer.
        func framesBefore(_ host: UInt64) -> Double? {
            let k = hostMs(bufHost, host) / 1000 * rate
            return k < frames ? max(0, k) : nil
        }
        // The buffer that holds the end instant (key up plus the release
        // tail) is the last one; what follows is cut.
        var last = false
        if let cutHost, let keep = framesBefore(cutHost) {
            buf.frameLength = AVAudioFrameCount(keep)
            last = true
        }
        var samples: [Float] = []
        if buf.frameLength > 0 {
            let cap = AVAudioFrameCount(Double(buf.frameLength) * 16000 / rate) + 64
            if let outBuf = AVAudioPCMBuffer(pcmFormat: outFmt, frameCapacity: cap) {
                var fed = false
                var err: NSError?
                conv.convert(to: outBuf, error: &err) { _, status in
                    if fed {
                        status.pointee = .noDataNow
                        return nil
                    }
                    fed = true
                    status.pointee = .haveData
                    return buf
                }
                if err == nil, outBuf.frameLength > 0, let ch = outBuf.floatChannelData {
                    samples = Array(UnsafeBufferPointer(start: ch[0], count: Int(outBuf.frameLength)))
                }
            }
        }
        var keptFrames = Double(buf.frameLength)
        var granted: Int?
        if undecided, let upHost, let atUp = framesBefore(upHost) {
            // The key-up buffer: decide the tail on the audio up to key up.
            let k = min(samples.count, Int(atUp * 16000 / rate))
            speech.add(Array(samples[..<k]))
            granted = decide(press: n)
            let end: UInt64? = lock.withLock { endHost }
            if let end, let keep = framesBefore(end) {
                // No tail (or one ending in this buffer): cut here.
                let m = min(samples.count, Int(keep * 16000 / rate))
                speech.add(Array(samples[k..<max(k, m)]))
                samples = Array(samples[..<m])
                keptFrames = keep
                last = true
            } else {
                speech.add(Array(samples[k...]))
            }
        } else {
            speech.add(samples)
        }
        // Under the lock so no audio is queued after the end of the utterance.
        lock.withLock {
            guard active, press == n else { return }
            if firstHost == nil { firstHost = bufHost }
            lastEndHost = bufHost + AVAudioTime.hostTime(forSeconds: keptFrames / rate)
            guard !samples.isEmpty else { return }
            if begun { sink.yield(.audio(samples)) } else { pending += samples }
        }
        if last {
            queue.async { [weak self] in self?.finish(press: n, complete: true) }
        } else if let granted, granted > 0 {
            queue.asyncAfter(deadline: .now() + .milliseconds(granted + Mic.tailWaitMs)) { [weak self] in
                self?.finish(press: n, complete: false)
            }
        }
    }

    /// Ends press `n` (or whichever is open): a `capture` line, then the end
    /// of the utterance; the engine is then stopped and prepared again for
    /// the next press. Any thread but the audio thread. False when no press
    /// was open.
    @discardableResult
    private func finish(press n: Int?, complete: Bool) -> Bool {
        let ended: Bool = lock.withLock {
            guard active, n == nil || n == press else { return false }
            active = false
            guard begun else { return true }
            var obj: [String: Any] = [
                "ev": "capture", "prepared": wasPrepared, "start_ms": startMs, "tail_complete": complete,
            ]
            if let firstHost { obj["first_sample_ms"] = hostMs(keyDownHost, firstHost) }
            if let keyUpHost {
                obj["held_ms"] = hostMs(keyDownHost, keyUpHost)
                obj["release_tail_ms"] = tailGranted
                if let lastEndHost { obj["tail_ms"] = hostMs(keyUpHost, lastEndHost) }
            }
            out.send(obj)
            sink.yield(.end)
            return true
        }
        guard ended else { return false }
        // Queued, so a key down right after waits for it (`start` uses queue.sync).
        queue.async { [self] in
            prepared?.engine.stop()
            if let p = prepared { p.engine.prepare() } else { prepareIfAllowed() }
        }
        return true
    }
}

// MARK: - Input probe

/// Whether any process has the default input device's IO running, and its
/// IO buffer size in frames.
func inputDeviceState() -> (running: Bool?, bufferFrames: UInt32?, name: String) {
    let dev = defaultInputDevice()
    guard dev != 0 else { return (nil, nil, "none") }
    var addr = AudioObjectPropertyAddress(
        mSelector: kAudioDevicePropertyDeviceIsRunningSomewhere,
        mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var running = UInt32(0)
    var size = UInt32(MemoryLayout<UInt32>.size)
    let r = AudioObjectGetPropertyData(dev, &addr, 0, nil, &size, &running) == noErr ? running != 0 : nil
    var frames = UInt32(0)
    size = UInt32(MemoryLayout<UInt32>.size)
    addr.mSelector = kAudioDevicePropertyBufferFrameSize
    addr.mScope = kAudioDevicePropertyScopeInput
    let f = AudioObjectGetPropertyData(dev, &addr, 0, nil, &size, &frames) == noErr ? frames : nil
    return (r, f, AVCaptureDevice.default(for: .audio)?.localizedName ?? "unknown")
}

/// `--probe-input [--runs N]`: the steps of `Mic.start` up to, not including,
/// `engine.start()`, timed. Exit 0, or 4 without an input device.
func probeInput() -> Int32 {
    let runs = max(1, Int(arg("--runs") ?? "") ?? 5)
    func ms(_ t0: DispatchTime) -> String {
        String(format: "%.2f", Double(DispatchTime.now().uptimeNanoseconds - t0.uptimeNanoseconds) / 1e6)
    }
    let before = inputDeviceState()
    say("input device: \(before.name), io buffer \(before.bufferFrames.map(String.init) ?? "?") frames, running somewhere: \(before.running.map(String.init) ?? "?")")
    for run in 1...runs {
        var line = "run \(run):"
        var t = DispatchTime.now()
        let status = micStatus()
        line += " micStatus \(ms(t)) ms (\(status))"
        t = DispatchTime.now()
        let fresh = freshMicStatus()
        line += ", check-mic subprocess \(ms(t)) ms (\(fresh))"
        t = DispatchTime.now()
        let engine = AVAudioEngine()
        line += ", AVAudioEngine() \(ms(t))"
        t = DispatchTime.now()
        let input = engine.inputNode
        line += ", inputNode \(ms(t))"
        t = DispatchTime.now()
        let inFmt = input.outputFormat(forBus: 0)
        line += ", outputFormat \(ms(t)) (\(Int(inFmt.sampleRate)) Hz x\(inFmt.channelCount))"
        guard inFmt.sampleRate > 0, inFmt.channelCount > 0,
            let outFmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false)
        else {
            say(line + ": no input format")
            return 4
        }
        t = DispatchTime.now()
        let conv = AVAudioConverter(from: inFmt, to: outFmt)
        line += ", converter \(ms(t))"
        _ = conv
        t = DispatchTime.now()
        input.installTap(onBus: 0, bufferSize: 1600, format: inFmt) { _, _ in }
        line += ", installTap \(ms(t))"
        t = DispatchTime.now()
        engine.prepare()
        line += ", prepare \(ms(t))"
        let after = inputDeviceState().running
        line += "; running after prepare: \(after.map(String.init) ?? "?")"
        t = DispatchTime.now()
        input.removeTap(onBus: 0)
        engine.stop()
        line += ", teardown \(ms(t)) ms"
        say(line)
    }
    let end = inputDeviceState()
    say("running somewhere at exit: \(end.running.map(String.init) ?? "?")")
    return 0
}

// MARK: - Self-test

/// The outermost app bundle among this process's ancestors (the app that
/// launchd started): the app macOS most likely attributes microphone
/// permission to (the responsible process). A guess; macOS does not tell a
/// process who is responsible for it.
func responsibleAppGuess() -> String? {
    func parent(_ pid: pid_t) -> pid_t? {
        var info = kinfo_proc()
        var size = MemoryLayout<kinfo_proc>.stride
        var mib: [Int32] = [CTL_KERN, KERN_PROC, KERN_PROC_PID, pid]
        guard sysctl(&mib, 4, &info, &size, nil, 0) == 0, size > 0 else { return nil }
        return info.kp_eproc.e_ppid
    }
    func path(_ pid: pid_t) -> String? {
        var buf = [CChar](repeating: 0, count: 4096)
        return proc_pidpath(pid, &buf, UInt32(buf.count)) > 0 ? String(cString: buf) : nil
    }
    var pid = getppid()
    var outermost: String?
    for _ in 0..<32 {
        guard let p = path(pid) else { break }
        if let r = p.range(of: ".app/") { outermost = String(p[..<r.lowerBound]) + ".app" }
        guard let pp = parent(pid), pp > 1 else { break }
        pid = pp
    }
    return outermost
}

func say(_ s: String) { FileHandle.standardOutput.write(Data((s + "\n").utf8)) }

/// `--self-test [--seconds N]`: records N seconds (default 3) from the
/// default input device, prints the partials, the final, the timings and
/// the device, and exits. Writes nothing to disk; the audio lives in memory
/// until the process exits. Exit codes: 0 done, 2 no microphone permission,
/// 3 models missing, 4 no input device or capture failed, 5 load failed.
func selfTest() async -> Int32 {
    let seconds = max(0.5, Double(arg("--seconds") ?? "") ?? 3)
    let app = responsibleAppGuess() ?? "the app or terminal that ran this command"
    let device = AVCaptureDevice.default(for: .audio)
    say("reflex-voice-coreml self-test")
    say("input device: \(device?.localizedName ?? "none found")")
    say("permission is attributed to (probably): \(app)")
    var status = micStatus()
    if status == "not_determined" {
        say("macOS will now ask for microphone access; click Allow.")
        _ = await AVCaptureDevice.requestAccess(for: .audio)
        status = micStatus()
    }
    say("microphone permission: \(status)")
    guard status == "authorized" else {
        say("""
            To grant it: System Settings > Privacy & Security > Microphone, turn on \(app).
            If it is not listed, run this test again from that app so macOS asks.
            """)
        return 2
    }
    guard device != nil else {
        say("no audio input device: connect or enable a microphone")
        return 4
    }

    let root = ProcessInfo.processInfo.environment["REFLEX_MODELS_DIR"]
        ?? (NSHomeDirectory() + "/Library/Caches/Reflex/models")
    let eouDir = arg("--eou-dir") ?? root + "/parakeet-eou-120m-coreml/160ms"
    let tdtDir = arg("--tdt-dir") ?? root + "/parakeet-tdt-0.6b-v2-coreml"
    for d in [eouDir + "/streaming_encoder.mlmodelc", tdtDir + "/Encoder.mlmodelc"]
    where !FileManager.default.fileExists(atPath: d) {
        say("speech models missing: \(d)\nInstall them with crates/reflex-voice/scripts/download-models.sh eou tdt")
        return 3
    }
    AppLogger.minimumLevel = .warning
    let t0 = Date()
    let engine: TwoModelEngine
    do {
        engine = try await TwoModelEngine(
            eouDir: URL(fileURLWithPath: eouDir), tdtDir: URL(fileURLWithPath: tdtDir), debounceMs: 320)
    } catch {
        say("model load failed: \(error.localizedDescription)")
        return 5
    }
    engine.leadInSamples = 5120
    say(String(format: "models loaded in %.0f ms", Date().timeIntervalSince(t0) * 1000))

    // Times relative to the moment the microphone was asked to open.
    let times = SelfTestTimes()
    out.hook = { obj in times.event(obj) }
    let (stream, sink) = AsyncStream<Cmd>.makeStream()
    let mic = Mic(sink: sink)
    mic.warmUpNow()
    say(String(format: "recording %.1f s: speak now", seconds))
    times.down = Date()
    mic.start()
    Task.detached {
        try? await Task.sleep(nanoseconds: UInt64(seconds * 1e9))
        times.up = Date()
        mic.stop()
    }
    var captured = 0
    for await cmd in stream {
        do {
            switch cmd {
            case .begin(let start):
                clock.begin(start)
                try await engine.begin()
            case .audio(let s):
                clock.add(s.count)
                captured += s.count
                try await engine.audio(s)
            case .end:
                try await engine.end()
                times.report(captured: Double(captured) / 16000, held: seconds)
                return 0
            case .failed(_, let message):
                say("capture failed: \(message)")
                return message.contains("permission") ? 2 : 4
            case .usage, .phrases, .context, .front: break
            }
        } catch {
            say("speech failed: \(error)")
            return 5
        }
    }
    return 5
}

final class SelfTestTimes: @unchecked Sendable {
    private let lock = NSLock()
    var down = Date()
    var up: Date?
    private var firstPartial: Double?
    private var finalAfterUp: Double?
    private var finals: [String] = []

    func event(_ obj: [String: Any]) {
        lock.withLock {
            let ms = Date().timeIntervalSince(down) * 1000
            switch obj["ev"] as? String {
            case "partial":
                if firstPartial == nil { firstPartial = ms }
                say(String(format: "  partial %6.0f ms  %@", ms, obj["text"] as? String ?? ""))
            case "eou":
                say(String(format: "  -- end of utterance %6.0f ms", ms))
            case "final":
                let text = obj["text"] as? String ?? ""
                finals.append(text)
                if let up { finalAfterUp = Date().timeIntervalSince(up) * 1000 }
                say(String(format: "  FINAL   %6.0f ms  \"%@\"", ms, text))
            case "capture":
                say(captureLine(obj))
            default: break
            }
        }
    }

    func report(captured: Double, held: Double) {
        lock.withLock {
            say("transcript: \"\(finals.joined(separator: " "))\"")
            say(String(format: "audio captured: %.2f s of %.2f s held (see the capture line for where the rest went)", captured, held))
            say("first partial: " + (firstPartial.map { String(format: "%.0f ms after the microphone was asked to open", $0) } ?? "none"))
            say("key up to final: " + (finalAfterUp.map { String(format: "%.0f ms", $0) } ?? "no final after key up"))
            if finals.joined().trimmingCharacters(in: .whitespaces).isEmpty {
                say("no speech recognised: check the input device and its level in System Settings > Sound > Input")
            }
        }
    }
}

/// The capture line in words.
func captureLine(_ o: [String: Any]) -> String {
    func f(_ k: String) -> String { (o[k] as? Double).map { String(format: "%.0f ms", $0) } ?? "none" }
    return "capture: key down to first captured sample \(f("first_sample_ms")) (engine start \(f("start_ms")), "
        + "engine \((o["prepared"] as? Bool ?? false) ? "prepared ahead" : "made at key down")); "
        + "audio after key up \(f("tail_ms"))\((o["tail_complete"] as? Bool ?? false) ? "" : ", key-up buffer not seen")"
}

// MARK: - Main

func arg(_ name: String) -> String? {
    let a = CommandLine.arguments
    guard let i = a.firstIndex(of: name), i + 1 < a.count else { return nil }
    return a[i + 1]
}

/// Keeps the audio of the held utterance for the clip event, at most 5 minutes.
final class ClipBuffer {
    static let maxSamples = 16000 * 300
    var samples: [Float] = []
    func reset() { samples.removeAll(keepingCapacity: true) }
    func add(_ s: [Float]) {
        let room = ClipBuffer.maxSamples - samples.count
        if room > 0 { samples.append(contentsOf: s.prefix(room)) }
    }
    func pcm16Base64() -> String {
        var d = Data(capacity: samples.count * 2)
        for x in samples {
            let v = Int16(max(-1, min(1, x)) * 32767).littleEndian
            withUnsafeBytes(of: v) { d.append(contentsOf: $0) }
        }
        return d.base64EncodedString()
    }
}

/// `--shortlist-check` (see the top of this file).
func shortlistCheck() -> Int32 {
    let data = FileHandle.standardInput.readDataToEndOfFile()
    guard let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else {
        say("--shortlist-check: stdin is not a JSON object")
        return 2
    }
    let list = { (k: String) in PhraseList(obj[k] as? [String] ?? []) }
    let (g, c, f) = (list("phrases"), list("context"), list("front"))
    let heard = obj["heard"] as? String ?? ""
    let partial = obj["partial"] as? String ?? ""
    var rules = ShortlistRules()
    rules.shortModeMs = obj["short_mode_ms"] as? Double ?? 0
    let audioMs = obj["audio_ms"] as? Double ?? .infinity
    let t = Date()
    var sl = rules.make(heard: heard, partial: partial, global: g, context: c, front: f) ?? Shortlist()
    let isShort = rules.isShort(audioMs: audioMs, exact: sl.exact != nil)
    if isShort { sl.items = rules.withShortSet(sl.items, global: g, context: c, front: f) }
    let ms = Date().timeIntervalSince(t) * 1000
    let item = { (c: Candidate) -> [String: Any] in ["text": c.text, "similarity": Double(c.sim), "front": c.front] }
    var res: [String: Any] = [
        "shortlist": sl.items.map(item), "confusable": sl.confusable.map(item), "ms": ms, "short": isShort,
    ]
    if let e = sl.exact { res["exact"] = e }
    if let scores = obj["scores"] as? [String: Double] {
        let pool = sl.exact.map { [Candidate(text: $0, sim: 1, front: false)] + sl.confusable } ?? sl.items
        let scored = pool.compactMap { c in scores[c.text].map { Scored(text: c.text, score: Float($0), front: c.front) } }
        var chosen: String?
        if let exact = sl.exact {
            let e = scored.first { $0.text == exact }
            chosen = e.map { e in rules.chooseOverExact(exact: e.score, rivals: scored.filter { $0.text != exact }) ?? exact } ?? exact
        } else {
            let gap = Float(obj["gap"] as? Double ?? 3)
            chosen = rules.choose(
                scored, heard: heard, margin: Float(obj["margin"] as? Double ?? 8),
                gap: isShort ? max(gap, rules.shortGap) : gap)
        }
        if let chosen { res["chosen"] = chosen }
        if let lead = rules.lead(scored, heard: heard) { res["lead"] = Double(lead) }
        res["low_confidence"] = isShort && chosen == nil
    }
    guard let line = try? JSONSerialization.data(withJSONObject: res) else { return 2 }
    FileHandle.standardOutput.write(line + Data("\n".utf8))
    return 0
}

@main
struct Main {
    static func main() async {
        if CommandLine.arguments.contains("--check-mic") {
            out.send(["ev": "mic", "status": micStatus()])
            exit(0)
        }
        if CommandLine.arguments.contains("--shortlist-check") {
            exit(shortlistCheck())
        }
        if CommandLine.arguments.contains("--check-phrases") {
            // Diagnostics: the prediction network run in Swift against the Core ML decoder.
            let dir = URL(fileURLWithPath: arg("--tdt-dir") ?? "")
            do {
                let s = try PhraseScorer(tdtDir: dir)
                let worst = try s.checkAgainst(decoderURL: dir.appendingPathComponent("Decoder.mlmodelc"))
                say("prediction network: largest difference from Core ML \(worst)")
                exit(worst < 0.05 ? 0 : 1)
            } catch {
                say("check failed: \(error.localizedDescription)")
                exit(1)
            }
        }
        if CommandLine.arguments.contains("--probe-input") {
            exit(probeInput())
        }
        if CommandLine.arguments.contains("--self-test") {
            exit(await selfTest())
        }
        // Keep FluidAudio's info and debug lines, some of which carry transcript
        // text, out of the unified log and the console.
        AppLogger.minimumLevel = .warning
        let live = CommandLine.arguments.contains("--live")
        let mode = arg("--mode") ?? ""
        let t0 = Date()

        let (stream, sink) = AsyncStream<Cmd>.makeStream()
        let mic = Mic(sink: sink)
        if live {
            out.send(["ev": "mic", "status": micStatus()])
            // Engine allocated and prepared, not started: the microphone stays closed.
            if !CommandLine.arguments.contains("--no-mic") { mic.warmUp() }
        }
        // Read frames from the start, so key down and audio during model
        // loading are queued, not lost.
        let reader = Thread {
            while let (tag, body) = readFrame() {
                switch tag {
                case UInt8(ascii: "B"):
                    var start = unixMs()
                    if body.count == 8 {
                        start = Double(body.withUnsafeBytes { $0.loadUnaligned(as: UInt64.self).littleEndian })
                    }
                    speech.reset()
                    sink.yield(.begin(start))
                case UInt8(ascii: "A"):
                    let f = floats(body)
                    speech.add(f)
                    sink.yield(.audio(f))
                case UInt8(ascii: "T"):
                    // Fed audio, key up: how much of the release tail to feed.
                    let (done, why) = speech.ended()
                    let ms = done ? 0 : Int(u32(body))
                    out.send(["ev": "trace", "release_tail_ms": ms, "why": why])
                    out.send(["ev": "tail", "ms": ms])
                case UInt8(ascii: "E"): sink.yield(.end)
                case UInt8(ascii: "U"): sink.yield(.usage)
                case UInt8(ascii: "P"):
                    let list = (try? JSONSerialization.jsonObject(with: body)) as? [String] ?? []
                    sink.yield(.phrases(list))
                case UInt8(ascii: "C"):
                    let list = (try? JSONSerialization.jsonObject(with: body)) as? [String] ?? []
                    sink.yield(.context(list))
                case UInt8(ascii: "F"):
                    let list = (try? JSONSerialization.jsonObject(with: body)) as? [String] ?? []
                    sink.yield(.front(list))
                case UInt8(ascii: "M") where live: mic.start()
                case UInt8(ascii: "S") where live: mic.stop(tailMs: Int(min(u32(body), 500)))
                case UInt8(ascii: "Q"):
                    mic.stop()
                    exit(0)
                default: out.send(["ev": "error", "kind": "runtime", "message": "unknown frame tag \(tag)"])
                }
            }
            // The Rust side is gone: close the microphone and leave.
            mic.stop()
            exit(0)
        }
        reader.start()

        let engine: Engine
        do {
            switch mode {
            case "two-model":
                guard let e = arg("--eou-dir"), let t = arg("--tdt-dir") else {
                    throw NSError(domain: "reflex", code: 2, userInfo: [NSLocalizedDescriptionKey: "two-model needs --eou-dir and --tdt-dir"])
                }
                let debounce = Int(arg("--eou-debounce-ms") ?? "") ?? 1280
                let two = try await TwoModelEngine(
                    eouDir: URL(fileURLWithPath: e), tdtDir: URL(fileURLWithPath: t), debounceMs: debounce)
                if live { two.leadInSamples = 5120 }
                if let m = Float(arg("--phrase-margin") ?? "") { two.phraseMargin = m }
                if let g = Float(arg("--phrase-gap") ?? "") { two.phraseGap = g }
                if let ms = Int(arg("--final-tail-ms") ?? "") { two.finalTailSamples = max(0, ms) * 16 }
                if let ms = Int(arg("--tail-quiet-ms") ?? "") { speech.quietMs = max(20, ms) }
                if let ms = Double(arg("--short-mode-ms") ?? "") { two.scorer?.rules.shortModeMs = ms }
                if let g = Float(arg("--short-gap") ?? "") { two.scorer?.rules.shortGap = g }
                engine = two
            case "unified":
                guard let d = arg("--unified-dir") else {
                    throw NSError(domain: "reflex", code: 2, userInfo: [NSLocalizedDescriptionKey: "unified needs --unified-dir"])
                }
                engine = try await UnifiedEngine(dir: URL(fileURLWithPath: d))
            default:
                throw NSError(domain: "reflex", code: 2, userInfo: [NSLocalizedDescriptionKey: "unknown --mode '\(mode)', expected two-model or unified"])
            }
        } catch {
            mic.stop()
            out.send(["ev": "error", "kind": "load", "message": "load failed: \(error.localizedDescription)"])
            exit(1)
        }
        out.send(["ev": "ready", "load_ms": Int(Date().timeIntervalSince(t0) * 1000)])

        let clip = ClipBuffer()
        let encoderId = arg("--encoder-id") ?? "unknown"
        for await cmd in stream {
            var ending = false
            // Live mode: the held audio of a press that just ended, for its sound vectors.
            var soundClip: [Float]? = nil
            do {
                switch cmd {
                case .begin(let start):
                    clock.begin(start)
                    clip.reset()
                    try await engine.begin()
                case .audio(let s):
                    clock.add(s.count)
                    if live { clip.add(s) }
                    try await engine.audio(s)
                case .end:
                    ending = true
                    // The clip goes first, so the caller holds it by the time the final arrives.
                    if live {
                        out.send(["ev": "clip", "started_unix_ms": Int(clock.startMs), "pcm16": clip.pcm16Base64()])
                        soundClip = clip.samples
                        clip.reset()
                    }
                    try await engine.end()
                    out.send(["ev": "done"])
                case .usage: out.send(usage())
                case .phrases(let list): engine.setPhrases(list)
                case .context(let list): engine.setContext(list)
                case .front(let list): engine.setFront(list)
                case .failed(let kind, let message):
                    out.send(["ev": "error", "kind": kind, "message": message])
                    out.send(["ev": "done"])
                    if live { soundClip = [] }
                }
            } catch {
                out.send(["ev": "error", "kind": "runtime", "message": "\(error)"])
                if ending { out.send(["ev": "done"]) }
            }
            // After done, off the path of the final: one sound line per press
            // in live mode, empty when there is nothing to pool.
            if let held = soundClip {
                let t = Date()
                var obj: [String: Any] = ["ev": "sound", "encoder": encoderId]
                do {
                    if !held.isEmpty, let r = try engine.sound(clip: held) {
                        obj.merge(r) { a, _ in a }
                    }
                } catch {
                    obj["error"] = "\(error)"
                }
                obj["compute_ms"] = Date().timeIntervalSince(t) * 1000
                out.send(obj)
            }
        }
        exit(0)
    }
}

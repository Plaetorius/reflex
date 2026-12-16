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
//     'S' close the microphone and end the utterance (key up; --live only).
//     'U' usage request. Emits {"ev":"usage",...}.
//     'Q' quit.
//   helper -> Rust, on stdout, one JSON object per line:
//     {"ev":"mic","status":"authorized|denied|restricted|not_determined"}  (--live only:
//                                     at start, and after a permission request)
//     {"ev":"ready","load_ms":N}
//     {"ev":"partial","text":"...","at_unix_ms":N}  the whole utterance so far, replaces
//                                     the previous one
//     {"ev":"eou","at_unix_ms":N}     end of utterance (model token or key up)
//     {"ev":"final","text":"...","at_unix_ms":N}  transcript of the segment that just ended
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
//     {"ev":"trace",...}              diagnostics sent just before a new partial: audio_ms
//                                     (audio received since key down), proc_ms (model time
//                                     for the last step) and, for two-model, where the model
//                                     aligned its first and newest tokens in the audio
//     {"ev":"usage","user_s":F,"sys_s":F,"max_rss_bytes":N,"phys_footprint_bytes":N,"peak_phys_footprint_bytes":N}
//     {"ev":"error","message":"...","kind":"not_permitted|no_input|runtime"}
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
//   Optional: --encoder-id ID: echoed in sound lines, so vectors of different encoders
//       are never compared.
//   --check-mic: print the microphone permission status as one mic line and exit.
//       Never prompts and never opens the microphone.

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
    func send(_ obj: [String: Any]) {
        var obj = obj
        if let ev = obj["ev"] as? String, ["partial", "eou", "final"].contains(ev), obj["at_unix_ms"] == nil {
            obj["at_unix_ms"] = clock.atMs
        }
        guard let data = try? JSONSerialization.data(withJSONObject: obj, options: [.sortedKeys]) else { return }
        lock.lock()
        defer { lock.unlock() }
        FileHandle.standardOutput.write(data)
        FileHandle.standardOutput.write(Data([0x0A]))
    }
}

let out = Out()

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
}

extension Engine {
    func sound(clip: [Float]) throws -> [String: Any]? { nil }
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

    init(eouDir: URL, tdtDir: URL, debounceMs: Int) async throws {
        let cfg = MLModelConfiguration()
        cfg.computeUnits = .cpuAndNeuralEngine
        eou = StreamingEouAsrManager(configuration: cfg, chunkSize: .ms160, eouDebounceMs: debounceMs)
        try await eou.loadModels(from: eouDir)
        let models = try AsrModels.loadLocal(from: tdtDir, version: .v2)
        tdt = AsrManager(config: .default)
        try await tdt.loadModels(models)
        tdtModels = models
        await eou.setPartialCallback { [weak self] text in
            guard let self else { return }
            let changed = self.state.withLock {
                let c = text != self.lastPartial && !text.isEmpty
                if c { self.lastPartial = text }
                return c
            }
            if changed { out.send(["ev": "partial", "text": text]) }
        }
        await eou.setEouCallback { [weak self] _ in
            guard let self else { return }
            self.state.withLock { self.eouFired = true }
        }
    }

    /// Silence fed to the streaming model before each key press (live mode
    /// only). Without it, a word that starts at the very first sample was
    /// missing from the partials in one run on synthetic speech; the final
    /// model gets only the real audio.
    var leadInSamples = 0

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
        state.withLock { lastPartial = "" }
        var text = ""
        var timings: [TokenTiming] = []
        if !samples.isEmpty {
            // TDT needs at least one second of audio; pad short segments with silence.
            var padded = samples
            if padded.count < 16000 { padded.append(contentsOf: [Float](repeating: 0, count: 16000 - padded.count)) }
            var decoderState = try TdtDecoderState()
            let result = try await tdt.transcribe(padded, decoderState: &decoderState)
            text = result.text
            timings = result.tokenTimings ?? []
        }
        out.send(["ev": "final", "text": text])
        finalsThisUtterance += 1
        // After the final is out: the final model's per-token times, merged
        // into words and moved from segment time to utterance time.
        let offsetMs = Double(segmentStartSamples) / 16.0
        for w in buildWordTimings(from: timings) {
            words.append((w.word, offsetMs + w.startTime * 1000, offsetMs + w.endTime * 1000))
        }
        segmentStartSamples += samples.count
    }

    /// Runs the final model's preprocessor and encoder on the held utterance
    /// (15 s windows), and mean-pools the encoder frames over the utterance
    /// and over each word's time span.
    func sound(clip: [Float]) throws -> [String: Any]? {
        guard let encoder = tdtModels.encoder, !clip.isEmpty else { return nil }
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
        out.send(["ev": "final", "text": text])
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

/// True when the microphone may be used. Asks the user once if they were never
/// asked; macOS shows the prompt in the name of the responsible app (the app
/// that launched this helper, or the terminal in development).
func micAllowed() -> Bool {
    switch AVCaptureDevice.authorizationStatus(for: .audio) {
    case .authorized: return true
    case .notDetermined:
        let done = DispatchSemaphore(value: 0)
        let granted = Flag()
        AVCaptureDevice.requestAccess(for: .audio) { ok in
            granted.set(ok)
            done.signal()
        }
        done.wait()
        out.send(["ev": "mic", "status": micStatus()])
        return granted.get()
    default: return false
    }
}

final class Flag: @unchecked Sendable {
    private let lock = NSLock()
    private var v = false
    func set(_ x: Bool) { lock.withLock { v = x } }
    func get() -> Bool { lock.withLock { v } }
}

enum Cmd {
    case begin(Double)
    case audio([Float])
    case end
    case usage
    /// The utterance could not start; report it and close it.
    case failed(kind: String, message: String)
}

/// Captures the default input device with AVAudioEngine, converted to 16 kHz
/// mono f32, only between `start` and `stop`. A new engine is made for each
/// utterance so a change of default device is picked up at the next key down.
final class Mic: @unchecked Sendable {
    private let lock = NSLock()
    private var engine: AVAudioEngine?
    private var active = false
    private let sink: AsyncStream<Cmd>.Continuation

    init(sink: AsyncStream<Cmd>.Continuation) { self.sink = sink }

    func start() {
        stop()
        guard micAllowed() else {
            sink.yield(.failed(kind: "not_permitted", message: "microphone permission is not granted (status: \(micStatus()))"))
            return
        }
        let engine = AVAudioEngine()
        let input = engine.inputNode
        let inFmt = input.outputFormat(forBus: 0)
        guard inFmt.sampleRate > 0, inFmt.channelCount > 0,
            let outFmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false),
            let conv = AVAudioConverter(from: inFmt, to: outFmt)
        else {
            sink.yield(.failed(kind: "no_input", message: "no audio input device"))
            return
        }
        conv.downmix = true
        let ratio = 16000 / inFmt.sampleRate
        lock.withLock {
            active = true
            self.engine = engine
            sink.yield(.begin(unixMs()))
        }
        input.installTap(onBus: 0, bufferSize: 1600, format: inFmt) { [weak self] buf, _ in
            guard let self else { return }
            let cap = AVAudioFrameCount(Double(buf.frameLength) * ratio) + 64
            guard let outBuf = AVAudioPCMBuffer(pcmFormat: outFmt, frameCapacity: cap) else { return }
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
            guard err == nil, outBuf.frameLength > 0, let ch = outBuf.floatChannelData else { return }
            let samples = Array(UnsafeBufferPointer(start: ch[0], count: Int(outBuf.frameLength)))
            // Under the lock so no audio is queued after the end of the utterance.
            self.lock.withLock {
                if self.active { self.sink.yield(.audio(samples)) }
            }
        }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            input.removeTap(onBus: 0)
            lock.withLock {
                active = false
                self.engine = nil
                sink.yield(.failed(kind: "no_input", message: "cannot start audio input: \(error.localizedDescription)"))
            }
        }
    }

    func stop() {
        let e: AVAudioEngine? = lock.withLock {
            guard active else { return nil }
            active = false
            sink.yield(.end)
            let e = engine
            engine = nil
            return e
        }
        guard let e else { return }
        e.inputNode.removeTap(onBus: 0)
        e.stop()
    }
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

@main
struct Main {
    static func main() async {
        if CommandLine.arguments.contains("--check-mic") {
            out.send(["ev": "mic", "status": micStatus()])
            exit(0)
        }
        // Keep FluidAudio's info and debug lines, some of which carry transcript
        // text, out of the unified log and the console.
        AppLogger.minimumLevel = .warning
        let live = CommandLine.arguments.contains("--live")
        let mode = arg("--mode") ?? ""
        let t0 = Date()

        let (stream, sink) = AsyncStream<Cmd>.makeStream()
        let mic = Mic(sink: sink)
        if live { out.send(["ev": "mic", "status": micStatus()]) }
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
                    sink.yield(.begin(start))
                case UInt8(ascii: "A"): sink.yield(.audio(floats(body)))
                case UInt8(ascii: "E"): sink.yield(.end)
                case UInt8(ascii: "U"): sink.yield(.usage)
                case UInt8(ascii: "M") where live: mic.start()
                case UInt8(ascii: "S") where live: mic.stop()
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

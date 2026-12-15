// reflex-voice-coreml: the Core ML shim behind reflex-voice.
//
// A helper process, not a library: the Rust side spawns it and talks over
// stdin/stdout. This keeps Swift concurrency, Core ML and FluidAudio out of the
// Rust process and needs no C ABI.
//
// Models are loaded only from local directories given on the command line.
// This program never downloads anything and opens no network connection; it
// never calls FluidAudio's download paths (`loadModels(to:)`, `fromHub`,
// `downloadAndLoad`). It writes nothing to disk. Logs go to stderr.
//
// Protocol (all integers little endian):
//   Rust -> helper, on stdin, binary frames: [tag u8][len u32][payload len bytes]
//     'B' begin utterance (key down). Empty payload.
//     'A' audio. Payload is f32 samples, 16 kHz mono, in [-1, 1].
//     'E' end of input (key up). Flush, emit what is left, then {"ev":"done"}.
//     'U' usage request. Emits {"ev":"usage",...}.
//     'Q' quit.
//   helper -> Rust, on stdout, one JSON object per line:
//     {"ev":"ready","load_ms":N}
//     {"ev":"partial","text":"..."}   the whole utterance so far, replaces the previous one
//     {"ev":"eou"}                    end of utterance (model token or key up)
//     {"ev":"final","text":"..."}     transcript of the segment that just ended
//     {"ev":"done"}                   all events for this utterance were sent
//     {"ev":"trace",...}              diagnostics sent just before a new partial: audio_ms
//                                     (audio received since key down), proc_ms (model time
//                                     for the last step) and, for two-model, where the model
//                                     aligned its first and newest tokens in the audio
//     {"ev":"usage","user_s":F,"sys_s":F,"max_rss_bytes":N,"phys_footprint_bytes":N,"peak_phys_footprint_bytes":N}
//     {"ev":"error","message":"..."}
//
// Modes:
//   --mode two-model --eou-dir <dir with streaming_encoder.mlmodelc ...> --tdt-dir <dir with Encoder.mlmodelc ...>
//       Partials and end of utterance from parakeet_realtime_eou_120m-v1 (160 ms chunks);
//       each final from Parakeet TDT 0.6B v2 run on the whole segment.
//   --mode unified --unified-dir <dir>
//       Partials from Parakeet Unified 0.6B streaming ([70,2,2] int8 encoder, 320 ms);
//       the final is the same streaming session flushed at key up.
//   Optional: --eou-debounce-ms N (two-model only, default 1280, FluidAudio's default).

import AVFoundation
@preconcurrency import CoreML
import Darwin
import FluidAudio
import Foundation

// MARK: - Output

final class Out: @unchecked Sendable {
    private let lock = NSLock()
    func send(_ obj: [String: Any]) {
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

    init(eouDir: URL, tdtDir: URL, debounceMs: Int) async throws {
        let cfg = MLModelConfiguration()
        cfg.computeUnits = .cpuAndNeuralEngine
        eou = StreamingEouAsrManager(configuration: cfg, chunkSize: .ms160, eouDebounceMs: debounceMs)
        try await eou.loadModels(from: eouDir)
        let models = try AsrModels.loadLocal(from: tdtDir, version: .v2)
        tdt = AsrManager(config: .default)
        try await tdt.loadModels(models)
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

    func begin() async throws {
        await eou.reset()
        segment.removeAll()
        utteranceSamples = 0
        streamStartSamples = 0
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
        if !samples.isEmpty {
            // TDT needs at least one second of audio; pad short segments with silence.
            var padded = samples
            if padded.count < 16000 { padded.append(contentsOf: [Float](repeating: 0, count: 16000 - padded.count)) }
            var decoderState = try TdtDecoderState()
            text = try await tdt.transcribe(padded, decoderState: &decoderState).text
        }
        out.send(["ev": "final", "text": text])
        finalsThisUtterance += 1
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
        _ = try await eou.finish()
        // Finalize the open segment unless an end-of-utterance token already
        // finalized this utterance and nothing was said since (only silence
        // before key up): that would send a second, empty final.
        let saidMore = state.withLock { !lastPartial.isEmpty }
        if !segment.isEmpty && (finalsThisUtterance == 0 || saidMore) {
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

// MARK: - Main

func arg(_ name: String) -> String? {
    let a = CommandLine.arguments
    guard let i = a.firstIndex(of: name), i + 1 < a.count else { return nil }
    return a[i + 1]
}

@main
struct Main {
    static func main() async {
        let mode = arg("--mode") ?? ""
        let t0 = Date()
        let engine: Engine
        do {
            switch mode {
            case "two-model":
                guard let e = arg("--eou-dir"), let t = arg("--tdt-dir") else {
                    throw NSError(domain: "reflex", code: 2, userInfo: [NSLocalizedDescriptionKey: "two-model needs --eou-dir and --tdt-dir"])
                }
                let debounce = Int(arg("--eou-debounce-ms") ?? "") ?? 1280
                engine = try await TwoModelEngine(
                    eouDir: URL(fileURLWithPath: e), tdtDir: URL(fileURLWithPath: t), debounceMs: debounce)
            case "unified":
                guard let d = arg("--unified-dir") else {
                    throw NSError(domain: "reflex", code: 2, userInfo: [NSLocalizedDescriptionKey: "unified needs --unified-dir"])
                }
                engine = try await UnifiedEngine(dir: URL(fileURLWithPath: d))
            default:
                throw NSError(domain: "reflex", code: 2, userInfo: [NSLocalizedDescriptionKey: "unknown --mode '\(mode)', expected two-model or unified"])
            }
        } catch {
            out.send(["ev": "error", "message": "load failed: \(error.localizedDescription)"])
            exit(1)
        }
        out.send(["ev": "ready", "load_ms": Int(Date().timeIntervalSince(t0) * 1000)])

        while let (tag, body) = readFrame() {
            do {
                switch tag {
                case UInt8(ascii: "B"): try await engine.begin()
                case UInt8(ascii: "A"): try await engine.audio(floats(body))
                case UInt8(ascii: "E"):
                    try await engine.end()
                    out.send(["ev": "done"])
                case UInt8(ascii: "U"): out.send(usage())
                case UInt8(ascii: "Q"): exit(0)
                default: out.send(["ev": "error", "message": "unknown frame tag \(tag)"])
                }
            } catch {
                out.send(["ev": "error", "message": "\(error)"])
                if tag == UInt8(ascii: "E") { out.send(["ev": "done"]) }
            }
        }
        exit(0)
    }
}

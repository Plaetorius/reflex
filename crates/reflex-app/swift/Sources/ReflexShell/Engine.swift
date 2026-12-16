// The engine child process: `reflex serve`, JSON lines on its stdin and
// stdout. Nothing typed or heard is written to disk here; lines that cannot
// be decoded are dropped without being logged.

import Foundation
import ReflexProtocol

final class Engine {
    private let onMessage: (EngineMessage) -> Void
    private let onExit: (Int32) -> Void
    private var process: Process?
    private var input: FileHandle?

    init(onMessage: @escaping (EngineMessage) -> Void, onExit: @escaping (Int32) -> Void) {
        self.onMessage = onMessage
        self.onExit = onExit
    }

    /// The engine binary: `$REFLEX_ENGINE` in development, else `reflex`
    /// next to this executable inside Reflex.app (Contents/MacOS).
    static func executableURL() -> URL? {
        if let p = ProcessInfo.processInfo.environment["REFLEX_ENGINE"], !p.isEmpty {
            return URL(fileURLWithPath: p)
        }
        let beside = Bundle.main.executableURL?.deletingLastPathComponent()
            .appendingPathComponent("reflex")
        guard let beside, FileManager.default.isExecutableFile(atPath: beside.path) else { return nil }
        return beside
    }

    var isRunning: Bool { process?.isRunning ?? false }

    func start() throws {
        guard let url = Engine.executableURL() else {
            throw NSError(domain: "Reflex", code: 1, userInfo: [
                NSLocalizedDescriptionKey: "the engine (reflex) is not inside the app bundle"])
        }
        let p = Process()
        p.executableURL = url
        p.arguments = ["serve"]
        let toEngine = Pipe()
        let fromEngine = Pipe()
        p.standardInput = toEngine
        p.standardOutput = fromEngine
        // stderr is inherited: the engine's own warnings, never request text.
        p.terminationHandler = { [weak self] proc in
            let status = proc.terminationStatus
            DispatchQueue.main.async { self?.onExit(status) }
        }
        try p.run()
        process = p
        input = toEngine.fileHandleForWriting
        let reader = fromEngine.fileHandleForReading
        let deliver = onMessage
        let thread = Thread {
            var buffer = Data()
            while true {
                let chunk = reader.availableData
                if chunk.isEmpty { return }
                buffer.append(chunk)
                while let nl = buffer.firstIndex(of: 0x0A) {
                    let line = String(decoding: buffer[buffer.startIndex..<nl], as: UTF8.self)
                    buffer.removeSubrange(buffer.startIndex...nl)
                    if let msg = try? EngineMessage.decode(line) {
                        DispatchQueue.main.async { deliver(msg) }
                    }
                }
            }
        }
        thread.name = "reflex-engine-reader"
        thread.start()
        send(.hello)
    }

    func send(_ m: ShellMessage) {
        guard let input else { return }
        try? input.write(contentsOf: Data((m.encoded() + "\n").utf8))
    }

    /// Asks the engine to quit and closes its stdin (which also stops it).
    func stop() {
        send(.quit)
        try? input?.close()
        input = nil
    }

    /// Stops the engine and waits up to `timeout` seconds for it to exit
    /// (before Reflex quits to reopen).
    func stopAndWait(timeout: TimeInterval) {
        stop()
        let deadline = Date().addingTimeInterval(timeout)
        while process?.isRunning == true && Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
        if process?.isRunning == true { process?.terminate() }
    }
}

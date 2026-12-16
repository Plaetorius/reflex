// Scores the caller's phrases against the audio of a final, with the final
// model's own encoder, prediction network and full joint (RNNTJoint.mlmodelc,
// log-probabilities over 1024 tokens + blank and 5 durations).
//
// For each final: the encoder runs on the segment, then a Viterbi search over
// a trie of the phrases (several spellings each: as given and lower case,
// capitalised or not, with and without a final period) finds each phrase's best TDT alignment score.
// The greedy transcript is scored the same way. A phrase whose score is
// close enough to the greedy transcript's, and clearly above the next phrase,
// replaces it (TwoModelEngine.preferPhrase); every phrase close
// enough is reported with its score, so the caller can also choose.
//
// Nothing here is written to disk; the phrase list lives in memory.

import Accelerate
@preconcurrency import CoreML
import Foundation

let blankToken = 1024
let durationBins = [0, 1, 2, 3, 4]
let jointWidth = 640
let encoderWidth = 1024
let jointOutputs = 1030

func phraseError(_ m: String) -> NSError {
    NSError(domain: "reflex.phrases", code: 1, userInfo: [NSLocalizedDescriptionKey: m])
}

/// A fp16 constant of a compiled Core ML model, read from its weight file:
/// `offset` (from model.mil) points at a 64-byte blob header that gives the
/// data's size and offset.
func readBlob(_ data: Data, offset: Int, count: Int) throws -> [Float] {
    try data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> [Float] in
        guard offset + 64 <= raw.count, raw.loadUnaligned(fromByteOffset: offset, as: UInt32.self) == 0xDEAD_BEEF
        else { throw phraseError("bad weight blob header at \(offset)") }
        let size = Int(raw.loadUnaligned(fromByteOffset: offset + 8, as: UInt64.self))
        let start = Int(raw.loadUnaligned(fromByteOffset: offset + 16, as: UInt64.self))
        guard size == count * 2, start + size <= raw.count else { throw phraseError("unexpected weight size at \(offset)") }
        return (0..<count).map { i in
            Float(Float16(bitPattern: raw.loadUnaligned(fromByteOffset: start + 2 * i, as: UInt16.self)))
        }
    }
}

/// Row-major [rows x cols] to [cols x rows].
func transpose(_ m: [Float], rows: Int, cols: Int) -> [Float] {
    var out = [Float](repeating: 0, count: m.count)
    vDSP_mtrans(m, 1, &out, 1, vDSP_Length(cols), vDSP_Length(rows))
    return out
}

/// The SentencePiece BPE tokenizer of the final model, from its vocabulary:
/// a lower id is an earlier merge.
final class Bpe: @unchecked Sendable {
    let ids: [String: Int]

    init(vocabURL: URL) throws {
        let obj = try JSONSerialization.jsonObject(with: Data(contentsOf: vocabURL)) as? [String: String] ?? [:]
        var ids: [String: Int] = [:]
        for (k, v) in obj {
            guard let i = Int(k), i < blankToken, i > 0 else { continue }
            if let old = ids[v], old < i { continue }
            ids[v] = i
        }
        self.ids = ids
    }

    /// Token ids of `text`, or nil if a character is not in the vocabulary.
    func encode(_ text: String) -> [Int]? {
        var out: [Int] = []
        for word in text.split(separator: " ") {
            var syms = ["\u{2581}"] + word.map { String($0) }
            while syms.count > 1 {
                var best: (rank: Int, at: Int)? = nil
                for i in 0..<(syms.count - 1) {
                    if let r = ids[syms[i] + syms[i + 1]], best == nil || r < best!.rank { best = (r, i) }
                }
                guard let b = best else { break }
                syms[b.at] += syms[b.at + 1]
                syms.remove(at: b.at + 1)
            }
            for s in syms {
                guard let id = ids[s] else { return nil }
                out.append(id)
            }
        }
        return out
    }
}

/// Token-prefix trie with the projected prediction-network output of each
/// node (what the joint adds for "these tokens so far").
final class PhraseTrie {
    var token: [Int] = [-1]
    var parent: [Int] = [-1]
    var children: [[Int: Int]] = [[:]]
    /// Phrase indices that end at the node.
    var terminal: [[Int]] = [[]]
    /// Projected decoder output, jointWidth per node.
    var g: [Float] = []

    func insert(_ tokens: [Int], phrase: Int) {
        var n = 0
        for t in tokens {
            if let c = children[n][t] {
                n = c
            } else {
                token.append(t)
                parent.append(n)
                children.append([:])
                terminal.append([])
                children[n][t] = token.count - 1
                n = token.count - 1
            }
        }
        terminal[n].append(phrase)
    }

    var count: Int { token.count }
}

/// The phrases the caller gave, with their trie.
final class PhraseSet: @unchecked Sendable {
    let phrases: [String]
    let trie: PhraseTrie
    init(phrases: [String], trie: PhraseTrie) {
        self.phrases = phrases
        self.trie = trie
    }
}

final class PhraseScorer: @unchecked Sendable {
    let bpe: Bpe
    let decoder: MLModel
    let encWT: [Float]  // [1024 x 640]
    let encB: [Float]
    let predWT: [Float]  // [640 x 640]
    let predB: [Float]
    let jointWT: [Float]  // [640 x 1030]
    let jointB: [Float]
    /// Viterbi beam: nodes kept per frame, and the score window.
    var beam = 64
    var window: Float = 25
    private let lock = NSLock()
    private var current: PhraseSet?
    private let queue = DispatchQueue(label: "reflex-voice.phrases")
    private var generation = 0

    /// Needs `RNNTJoint.mlmodelc`, `Decoder.mlmodelc` and `parakeet_vocab.json`
    /// in `tdtDir`.
    init(tdtDir: URL) throws {
        let joint = tdtDir.appendingPathComponent("RNNTJoint.mlmodelc")
        let mil = try String(contentsOf: joint.appendingPathComponent("model.mil"), encoding: .utf8)
        let weights = try Data(
            contentsOf: joint.appendingPathComponent("weights/weight.bin"), options: .alwaysMapped)
        func offset(_ name: String) throws -> Int {
            guard let line = mil.split(separator: "\n").first(where: { $0.contains(" \(name) = const()") }),
                let r = line.range(of: "offset = tensor<uint64, []>("),
                let end = line[r.upperBound...].firstIndex(of: ")"),
                let o = Int(line[r.upperBound..<end])
            else { throw phraseError("RNNTJoint: no constant \(name)") }
            return o
        }
        func tensor(_ name: String, _ count: Int) throws -> [Float] {
            try readBlob(weights, offset: try offset(name), count: count)
        }
        encWT = transpose(try tensor("joint_enc_weight_to_fp16", jointWidth * encoderWidth), rows: jointWidth, cols: encoderWidth)
        encB = try tensor("joint_enc_bias_to_fp16", jointWidth)
        predWT = transpose(try tensor("joint_pred_weight_to_fp16", jointWidth * jointWidth), rows: jointWidth, cols: jointWidth)
        predB = try tensor("joint_pred_bias_to_fp16", jointWidth)
        jointWT = transpose(
            try tensor("joint_joint_net_2_weight_to_fp16", jointOutputs * jointWidth), rows: jointOutputs, cols: jointWidth)
        jointB = try tensor("joint_joint_net_2_bias_to_fp16", jointOutputs)
        let cfg = MLModelConfiguration()
        cfg.computeUnits = .cpuOnly
        decoder = try MLModel(contentsOf: tdtDir.appendingPathComponent("Decoder.mlmodelc"), configuration: cfg)
        bpe = try Bpe(vocabURL: tdtDir.appendingPathComponent("parakeet_vocab.json"))
    }

    var phrases: PhraseSet? { lock.withLock { current } }

    /// Replaces the phrase list. The trie and its decoder outputs are built
    /// in the background; until then the previous list stays in use.
    func setPhrases(_ list: [String]) {
        let gen = lock.withLock { () -> Int in
            generation += 1
            return generation
        }
        queue.async {
            let t = Date()
            let set = list.isEmpty ? nil : try? self.build(list)
            self.lock.withLock {
                if self.generation == gen { self.current = set }
            }
            if self.lock.withLock({ self.generation == gen }) {
                out.send(["ev": "phrases", "count": set?.phrases.count ?? 0, "nodes": set?.trie.count ?? 0,
                          "build_ms": Date().timeIntervalSince(t) * 1000])
            }
        }
    }

    /// The spellings scored for a phrase.
    static func variants(_ p: String) -> [String] {
        var out: [String] = []
        let given = p.trimmingCharacters(in: .whitespaces)
        // Names written as they are not said: "iTerm" is also tried as
        // "i Term", "T3" as "T 3" and "T three".
        var spoken = ""
        var prev: Character? = nil
        for ch in given {
            if let p = prev, (p.isLowercase && ch.isUppercase) || (p.isLetter && ch.isNumber) { spoken.append(" ") }
            spoken.append(ch)
            prev = ch
        }
        let digits = ["0": "zero", "1": "one", "2": "two", "3": "three", "4": "four", "5": "five",
                      "6": "six", "7": "seven", "8": "eight", "9": "nine"]
        let words = spoken.split(separator: " ").map { digits[String($0)] ?? String($0) }.joined(separator: " ")
        var bases: [String] = []
        for b in [given, spoken, words] where !bases.contains(b) { bases.append(b) }
        // As given and all lower case (the model often writes "Close slack."),
        // each capitalised or not, with and without a final period.
        for s in bases.flatMap({ [$0, $0.lowercased()] }) {
            guard let first = s.first else { continue }
            let cap = first.uppercased() + s.dropFirst()
            for v in [cap + ".", cap, s + ".", s] where !out.contains(v) { out.append(v) }
        }
        return out
    }

    func build(_ list: [String]) throws -> PhraseSet {
        let trie = PhraseTrie()
        for (i, p) in list.enumerated() {
            for v in PhraseScorer.variants(p) {
                if let toks = bpe.encode(v), !toks.isEmpty { trie.insert(toks, phrase: i) }
            }
        }
        try project(trie)
        return PhraseSet(phrases: list, trie: trie)
    }

    /// Runs the prediction network down the trie (blank as start symbol,
    /// zero state) and projects each node's output for the joint.
    func project(_ trie: PhraseTrie) throws {
        let n = trie.count
        var outs = [Float](repeating: 0, count: n * jointWidth)
        var states = [(h: MLMultiArray, c: MLMultiArray)?](repeating: nil, count: n)
        let h0 = try MLMultiArray(shape: [2, 1, 640], dataType: .float32)
        let c0 = try MLMultiArray(shape: [2, 1, 640], dataType: .float32)
        for a in [h0, c0] { a.dataPointer.bindMemory(to: Float.self, capacity: a.count).update(repeating: 0, count: a.count) }
        // Nodes are numbered parents first.
        for i in 0..<n {
            let (tok, h, c) = i == 0 ? (blankToken, h0, c0) : (trie.token[i], states[trie.parent[i]]!.h, states[trie.parent[i]]!.c)
            let (out, h2, c2) = try step(token: tok, h: h, c: c)
            states[i] = (h2, c2)
            out.withUnsafeBufferPointer { o in
                outs.withUnsafeMutableBufferPointer { dst in
                    _ = memcpy(dst.baseAddress! + i * jointWidth, o.baseAddress!, jointWidth * 4)
                }
            }
            // Children are created after their parent, so a parent's state
            // can be dropped once all its children are done; kept for simplicity.
        }
        var g = [Float](repeating: 0, count: n * jointWidth)
        vDSP_mmul(outs, 1, predWT, 1, &g, 1, vDSP_Length(n), vDSP_Length(jointWidth), vDSP_Length(jointWidth))
        for i in 0..<n {
            g.withUnsafeMutableBufferPointer { p in
                vDSP_vadd(p.baseAddress! + i * jointWidth, 1, predB, 1, p.baseAddress! + i * jointWidth, 1, vDSP_Length(jointWidth))
            }
        }
        trie.g = g
    }

    func step(token: Int, h: MLMultiArray, c: MLMultiArray) throws -> ([Float], MLMultiArray, MLMultiArray) {
        let t = try MLMultiArray(shape: [1, 1], dataType: .int32)
        t[0] = NSNumber(value: token)
        let len = try MLMultiArray(shape: [1], dataType: .int32)
        len[0] = 1
        let r = try decoder.prediction(from: MLDictionaryFeatureProvider(dictionary: [
            "targets": t, "target_length": len, "h_in": h, "c_in": c,
        ]))
        guard let d = r.featureValue(for: "decoder")?.multiArrayValue,
            let h2 = r.featureValue(for: "h_out")?.multiArrayValue,
            let c2 = r.featureValue(for: "c_out")?.multiArrayValue
        else { throw phraseError("decoder gave no output") }
        let p = d.dataPointer.bindMemory(to: Float.self, capacity: d.count)
        let s = d.strides[1].intValue
        let out = (0..<jointWidth).map { p[$0 * s] }
        return (out, try copy(h2), try copy(c2))
    }

    func copy(_ a: MLMultiArray) throws -> MLMultiArray {
        let b = try MLMultiArray(shape: a.shape, dataType: .float32)
        b.dataPointer.copyMemory(from: a.dataPointer, byteCount: a.count * 4)
        return b
    }

    /// Encoder frames [T x 1024], row-major, projected to [T x 640].
    func projectFrames(_ frames: [[Float]]) -> [Float] {
        let t = frames.count
        let flat = frames.flatMap { $0 }
        var f = [Float](repeating: 0, count: t * jointWidth)
        vDSP_mmul(flat, 1, encWT, 1, &f, 1, vDSP_Length(t), vDSP_Length(jointWidth), vDSP_Length(encoderWidth))
        for i in 0..<t {
            f.withUnsafeMutableBufferPointer { p in
                vDSP_vadd(p.baseAddress! + i * jointWidth, 1, encB, 1, p.baseAddress! + i * jointWidth, 1, vDSP_Length(jointWidth))
            }
        }
        return f
    }

    /// Log-probabilities (tokens normalised over 1025, durations over 5) of
    /// `nodes` at frame `t`: [nodes.count x 1030].
    func joint(_ f: [Float], t: Int, trie: PhraseTrie, nodes: [Int]) -> [Float] {
        let n = nodes.count
        var h = [Float](repeating: 0, count: n * jointWidth)
        var zero: Float = 0
        f.withUnsafeBufferPointer { fp in
            trie.g.withUnsafeBufferPointer { gp in
                h.withUnsafeMutableBufferPointer { hp in
                    for (k, node) in nodes.enumerated() {
                        let dst = hp.baseAddress! + k * jointWidth
                        vDSP_vadd(fp.baseAddress! + t * jointWidth, 1, gp.baseAddress! + node * jointWidth, 1, dst, 1, vDSP_Length(jointWidth))
                        vDSP_vthres(dst, 1, &zero, dst, 1, vDSP_Length(jointWidth))
                    }
                }
            }
        }
        var out = [Float](repeating: 0, count: n * jointOutputs)
        vDSP_mmul(h, 1, jointWT, 1, &out, 1, vDSP_Length(n), vDSP_Length(jointOutputs), vDSP_Length(jointWidth))
        out.withUnsafeMutableBufferPointer { op in
            for k in 0..<n {
                let row = op.baseAddress! + k * jointOutputs
                vDSP_vadd(row, 1, jointB, 1, row, 1, vDSP_Length(jointOutputs))
                logSoftmax(row, 1025)
                logSoftmax(row + 1025, 5)
            }
        }
        return out
    }

    func logSoftmax(_ p: UnsafeMutablePointer<Float>, _ n: Int) {
        var m: Float = 0
        vDSP_maxv(p, 1, &m, vDSP_Length(n))
        var e = [Float](repeating: 0, count: n)
        var neg = -m
        vDSP_vsadd(p, 1, &neg, &e, 1, vDSP_Length(n))
        var count = Int32(n)
        vvexpf(&e, e, &count)
        var s: Float = 0
        vDSP_sve(e, 1, &s, vDSP_Length(n))
        var lse = -(m + log(s))
        vDSP_vsadd(p, 1, &lse, p, 1, vDSP_Length(n))
    }

    /// Best TDT alignment score of each terminal node of `trie` over the
    /// projected frames `f` (T frames): node -> log-probability.
    func viterbi(_ f: [Float], frames: Int, trie: PhraseTrie) -> [Int: Float] {
        var alpha = [[Int: Float]](repeating: [:], count: frames)
        alpha[0][0] = 0
        var best: [Int: Float] = [:]
        func end(_ node: Int, _ s: Float) {
            if !trie.terminal[node].isEmpty, s > (best[node] ?? -.infinity) { best[node] = s }
        }
        for t in 0..<frames {
            var done = Set<Int>()
            while true {
                let open = alpha[t].filter { !done.contains($0.key) }
                guard !open.isEmpty else { break }
                let top = alpha[t].values.max() ?? 0
                let nodes = open.filter { $0.value >= top - window }
                    .sorted { $0.value > $1.value }.prefix(beam).map { $0.key }
                for k in open.keys { done.insert(k) }
                guard !nodes.isEmpty else { break }
                let lp = joint(f, t: t, trie: trie, nodes: nodes)
                for (k, node) in nodes.enumerated() {
                    let a = alpha[t][node]!
                    let row = k * jointOutputs
                    let blank = lp[row + blankToken]
                    for (di, d) in durationBins.enumerated() where d > 0 {
                        let s = a + blank + lp[row + 1025 + di]
                        if t + d >= frames { end(node, s) } else if s > (alpha[t + d][node] ?? -.infinity) { alpha[t + d][node] = s }
                    }
                    for (tok, child) in trie.children[node] {
                        let lt = lp[row + tok]
                        for (di, d) in durationBins.enumerated() {
                            let s = a + lt + lp[row + 1025 + di]
                            if t + d >= frames {
                                end(child, s)
                            } else if s > (alpha[t + d][child] ?? -.infinity) {
                                alpha[t + d][child] = s
                                if d == 0 { done.remove(child) }
                            }
                        }
                    }
                }
            }
        }
        return best
    }

    struct Result {
        var candidates: [(text: String, score: Float)]
        var greedyScore: Float
        var tokenizerAgrees: Bool
    }

    /// Scores every phrase against `frames` (encoder output of the segment),
    /// relative to the greedy transcript (`greedyTokens`, its `text`).
    func score(frames: [[Float]], greedyTokens: [Int], text: String, set: PhraseSet) throws -> Result {
        let f = projectFrames(frames)
        let g = PhraseTrie()
        g.insert(greedyTokens, phrase: 0)
        try project(g)
        let greedy = viterbi(f, frames: frames.count, trie: g).values.max() ?? -.infinity
        var perPhrase = [Float](repeating: -.infinity, count: set.phrases.count)
        for (node, s) in viterbi(f, frames: frames.count, trie: set.trie) {
            for p in set.trie.terminal[node] where s > perPhrase[p] { perPhrase[p] = s }
        }
        let cands = perPhrase.enumerated().filter { $0.element.isFinite }
            .map { (text: set.phrases[$0.offset], score: $0.element - greedy) }
            .sorted { $0.score > $1.score }
        return Result(candidates: cands, greedyScore: greedy, tokenizerAgrees: bpe.encode(text) == greedyTokens)
    }
}

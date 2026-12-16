// Prefers the caller's phrases (app names, routine triggers, and per-press
// context words such as yes/no) over what the final model heard, when the
// audio supports them about as well.
//
// Per final, in order (`ShortlistRules` holds the numbers):
// 1. Exact match: a phrase equal to the heard text (letters and digits)
//    replaces it. If another phrase differs from it by one similar word
//    only ("open drive" and "open brave"), both are scored with the joint
//    (step 3) and the other replaces it only if it wins by
//    `confusableGap`; otherwise no model runs.
// 2. Shortlist, three sources, no model, a few microseconds per phrase:
//    - by text: each phrase is compared with what was heard (the final, and
//      the streaming model's last partial) by edit similarity over letters
//      and digits; the best `shortlist` at least `minSimilarity` close;
//    - by verb: when two or more words were heard, every phrase whose first
//      word is the heard first word or looks like it (a misheard "close" keeps
//      every "close ..." phrase), up to `verbGroup`. At 2000 phrases about
//      180 begin with "close", and the text shortlist alone dropped "close
//      slack" for a misheard one behind "close time" and "close slides";
//    - the front-app phrases (set by the caller), always.
//    If none, nothing else runs.
// 3. Otherwise the encoder runs on the segment, and a Viterbi search over a
//    trie of the shortlisted phrases (a few spellings each) finds each one's
//    best TDT alignment with the final model's prediction network (an LSTM
//    run here with Accelerate, cached by token prefix across presses) and
//    full joint (RNNTJoint.mlmodelc). The heard tokens are scored the same
//    way. The best phrase replaces the transcript if it scores within
//    `margin` of it (`fewerWordsMargin` if it has fewer words than was
//    heard) and `gap` above the next phrase. A front-app phrase counts
//    `frontBonus` higher in both tests when two or more words were heard.
//
// Setting a list only normalises its strings: nothing goes through a model.
// Nothing here is written to disk.

import Accelerate
@preconcurrency import CoreML
import Foundation

let blankToken = 1024
let durationBins = [0, 1, 2, 3, 4]
let jointWidth = 640
let encoderWidth = 1024
let jointOutputs = 1030
let gateWidth = 4 * jointWidth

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

/// The fp16 constants of a compiled model, by name.
struct ModelWeights {
    let mil: String
    let data: Data
    init(_ bundle: URL) throws {
        mil = try String(contentsOf: bundle.appendingPathComponent("model.mil"), encoding: .utf8)
        data = try Data(contentsOf: bundle.appendingPathComponent("weights/weight.bin"), options: .alwaysMapped)
    }
    func tensor(_ name: String, _ count: Int) throws -> [Float] {
        guard let line = mil.split(separator: "\n").first(where: { $0.contains(" \(name) = const()") }),
            let r = line.range(of: "offset = tensor<uint64, []>("),
            let end = line[r.upperBound...].firstIndex(of: ")"),
            let o = Int(line[r.upperBound..<end])
        else { throw phraseError("no constant \(name)") }
        return try readBlob(data, offset: o, count: count)
    }
}

/// Row-major [rows x cols] to [cols x rows].
func transpose(_ m: [Float], rows: Int, cols: Int) -> [Float] {
    var out = [Float](repeating: 0, count: m.count)
    vDSP_mtrans(m, 1, &out, 1, vDSP_Length(cols), vDSP_Length(rows))
    return out
}

/// Lower-case letters and digits only, as bytes: what the text similarity
/// compares ("Switchback." and "switch back" are equal).
func letters(_ s: String) -> [UInt8] {
    var out: [UInt8] = []
    for u in s.lowercased().unicodeScalars where CharacterSet.alphanumerics.contains(u) {
        out.append(contentsOf: Array(String(u).utf8))
    }
    return out
}

/// 1 - edit distance / longer length.
func similarity(_ a: [UInt8], _ b: [UInt8]) -> Float {
    if a.isEmpty || b.isEmpty { return 0 }
    let longer = max(a.count, b.count)
    // A length difference alone bounds the similarity.
    if Float(abs(a.count - b.count)) / Float(longer) > 0.6 { return 0 }
    var prev = Array(0...b.count)
    var cur = [Int](repeating: 0, count: b.count + 1)
    for i in 1...a.count {
        cur[0] = i
        for j in 1...b.count {
            cur[j] = min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (a[i - 1] == b[j - 1] ? 0 : 1))
        }
        swap(&prev, &cur)
    }
    return 1 - Float(prev[b.count]) / Float(longer)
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

/// Token-prefix trie; each node has the projected prediction-network output
/// for "these tokens so far" (what the joint adds).
final class PhraseTrie {
    var token: [Int] = [-1]
    var parent: [Int] = [-1]
    var depth: [Int] = [0]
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
                depth.append(depth[n] + 1)
                children.append([:])
                terminal.append([])
                children[n][t] = token.count - 1
                n = token.count - 1
            }
        }
        terminal[n].append(phrase)
    }

    var count: Int { token.count }

    /// Token sequence from the root to `node`.
    func prefix(_ node: Int) -> [Int] {
        var out: [Int] = []
        var n = node
        while n > 0 {
            out.append(token[n])
            n = parent[n]
        }
        return out.reversed()
    }
}

/// The letters and digits of each word.
func wordLetters(_ s: String) -> [[UInt8]] {
    s.split(whereSeparator: { !($0.isLetter || $0.isNumber) }).map { letters(String($0)) }.filter { !$0.isEmpty }
}

/// A phrase list: the strings, and their letters (whole and per word) for
/// the shortlist.
struct PhraseList {
    let phrases: [String]
    let keys: [[UInt8]]
    let words: [[[UInt8]]]
    init(_ phrases: [String]) {
        self.phrases = phrases
        keys = phrases.map(letters)
        words = phrases.map(wordLetters)
    }
}

/// A shortlisted phrase: its text similarity to what was heard, and whether
/// it concerns the front app.
struct Candidate {
    let text: String
    let sim: Float
    let front: Bool
}

/// What step 1 and 2 give: an exact phrase (and the phrases one similar
/// word away from it), or the phrases to score.
struct Shortlist {
    var exact: String? = nil
    var confusable: [Candidate] = []
    var items: [Candidate] = []
}

/// A scored phrase: joint score relative to what was heard.
struct Scored {
    let text: String
    let score: Float
    let front: Bool
}

/// The numbers of the shortlist and of the choice (see the top of this file).
struct ShortlistRules {
    /// Phrases kept by text similarity, at most.
    var shortlist = 16
    /// Text similarity (0...1) to what was heard below which a phrase is not
    /// kept by text; higher for short phrases (`shortLetters` letters or
    /// fewer), which resemble anything short ("Yeah." and "yes").
    var minSimilarity: Float = 0.5
    var minSimilarityShort: Float = 0.75
    var shortLetters = 5
    /// Phrases kept by their first word, at most; how close the first words
    /// must be (they must also start with the same letter; "clues" and
    /// "close" are 0.4); the whole-text similarity they still need. A phrase
    /// with more than one word beyond what was heard is not kept this way.
    var verbGroup = 256
    var verbSimilarity: Float = 0.35
    var verbMinSimilarity: Float = 0.3
    /// Front-app phrases scored, at most, and how much higher they count.
    var front = 64
    var frontBonus: Float = 3
    /// An exact phrase's rivals: one word differs, by at least this text
    /// similarity, both of 3 letters or more; at most `confusables` of them;
    /// one replaces the exact phrase only when it scores `confusableGap`
    /// higher.
    var confusableSimilarity: Float = 0.5
    var confusables = 8
    var confusableGap: Float = 3
    /// The margin for a phrase with fewer words than what was heard: it
    /// would drop words the model heard ("Switch back to Safari" is not
    /// "switch to Safari"), so it must explain the audio nearly as well.
    var fewerWordsMargin: Float = 3
    /// The margin when only a verb was heard ("Close.") and the phrase
    /// adds what it acts on ("close time"): the object is a guess. On real
    /// speech, a press cut short after "close" scored "close time" 7.6 and
    /// 8.2 below what was heard in two replays, against `margin` 8.
    var guessedObjectMargin: Float = 5
    /// Short-utterance mode, off at 0 (`--short-mode-ms N`): when the
    /// segment holds less than this much audio and what was heard is no
    /// phrase, every phrase of at most `shortMaxWords` words (global, front
    /// and context lists, at most `shortMax`) is scored as well, and the best
    /// must lead the next by `shortGap`. Otherwise the plain transcript stays
    /// and the decision is marked low confidence.
    var shortModeMs: Double = 0
    var shortMaxWords = 2
    var shortGap: Float = 3
    var shortMax = 1000

    /// Whether short-utterance mode applies to a segment of `audioMs`.
    func isShort(audioMs: Double, exact: Bool) -> Bool { shortModeMs > 0 && audioMs < shortModeMs && !exact }

    /// `items` plus every phrase of at most `shortMaxWords` words.
    func withShortSet(_ items: [Candidate], global g: PhraseList, context c: PhraseList, front f: PhraseList) -> [Candidate] {
        var out = items
        var seen = Set(items.map(\.text))
        for (list, isFront) in [(c, false), (f, true), (g, false)] {
            for (i, w) in list.words.enumerated() where !w.isEmpty && w.count <= shortMaxWords {
                guard out.count < items.count + shortMax else { return out }
                if seen.insert(list.phrases[i]).inserted { out.append(Candidate(text: list.phrases[i], sim: 0, front: isFront)) }
            }
        }
        return out
    }

    func minSim(_ key: [UInt8]) -> Float { key.count <= shortLetters ? minSimilarityShort : minSimilarity }

    /// Steps 1 and 2. `nil` when nothing was heard.
    func make(heard: String, partial: String, global g: PhraseList, context c: PhraseList, front f: PhraseList) -> Shortlist? {
        let heardKey = letters(heard)
        let partialKey = letters(partial)
        if heardKey.isEmpty && partialKey.isEmpty { return nil }
        // 1. Exact match; rivals only for phrases of the global and front
        // lists (yes/no context words are never second-guessed).
        if !heardKey.isEmpty {
            for (li, list) in [c, f, g].enumerated() {
                guard let i = list.keys.firstIndex(of: heardKey) else { continue }
                var out = Shortlist(exact: list.phrases[i])
                if li > 0 { out.confusable = rivals(of: list.words[i], key: heardKey, lists: [f, g], front: f) }
                return out
            }
        }
        func sim(_ key: [UInt8]) -> Float { max(similarity(heardKey, key), similarity(partialKey, key)) }
        // 2a. By text.
        var byText: [Candidate] = []
        for (list, isFront) in [(c, false), (f, true), (g, false)] {
            for (i, key) in list.keys.enumerated() {
                let s = sim(key)
                if s >= minSim(key) { byText.append(Candidate(text: list.phrases[i], sim: s, front: isFront)) }
            }
        }
        byText.sort { $0.sim > $1.sim }
        var items = Array(byText.prefix(shortlist))
        // 2b. By verb.
        let heardWords = wordLetters(heard)
        let partialWords = wordLetters(partial)
        let most = max(heardWords.count, partialWords.count)
        if most >= 2 {
            let firsts = [heardWords.first, partialWords.first].compactMap { $0 }
            func sameVerb(_ w: [UInt8]) -> Bool {
                firsts.contains { $0 == w || ($0.first == w.first && similarity($0, w) >= verbSimilarity) }
            }
            var group: [Candidate] = []
            for (list, isFront) in [(f, true), (g, false)] {
                for (i, words) in list.words.enumerated() where words.count >= 2 && words.count <= most + 1 {
                    guard let first = words.first, sameVerb(first) else { continue }
                    let s = sim(list.keys[i])
                    if s >= verbMinSimilarity { group.append(Candidate(text: list.phrases[i], sim: s, front: isFront)) }
                }
            }
            group.sort { $0.sim > $1.sim }
            items += group.prefix(verbGroup)
        }
        // 2c. The front app's phrases, always.
        items += f.phrases.prefix(front).enumerated().map { Candidate(text: $0.element, sim: sim(f.keys[$0.offset]), front: true) }
        // One entry per text; front if any source says so.
        var at: [String: Int] = [:]
        var merged: [Candidate] = []
        for cand in items {
            if let k = at[cand.text] {
                if cand.front && !merged[k].front { merged[k] = Candidate(text: cand.text, sim: merged[k].sim, front: true) }
            } else {
                at[cand.text] = merged.count
                merged.append(cand)
            }
        }
        return Shortlist(items: merged)
    }

    /// Phrases one similar word away from an exact phrase's `words`.
    func rivals(of words: [[UInt8]], key: [UInt8], lists: [PhraseList], front: PhraseList) -> [Candidate] {
        guard words.count >= 2 else { return [] }
        var out: [Candidate] = []
        var seen = Set<[UInt8]>([key])
        for list in lists {
            let isFront = list.phrases == front.phrases && !front.phrases.isEmpty
            for (i, other) in list.words.enumerated() where other.count == words.count {
                var differ: Int? = nil
                var ok = true
                for k in 0..<words.count where words[k] != other[k] {
                    if differ != nil { ok = false; break }
                    differ = k
                }
                guard ok, let d = differ, words[d].count >= 3, other[d].count >= 3 else { continue }
                let s = similarity(words[d], other[d])
                guard s >= confusableSimilarity, seen.insert(list.keys[i]).inserted else { continue }
                out.append(Candidate(text: list.phrases[i], sim: s, front: isFront))
            }
        }
        return Array(out.sorted { $0.sim > $1.sim }.prefix(confusables))
    }

    /// Step 3's choice among scored phrases, or nil.
    func ranked(_ cands: [Scored], heard: String) -> [(c: Scored, eff: Float)] {
        let bonus = wordLetters(heard).count >= 2 ? frontBonus : 0
        return cands.map { (c: $0, eff: $0.score + ($0.front ? bonus : 0)) }.sorted { $0.eff > $1.eff }
    }

    /// How far the best phrase leads the next (front bonus included), nil
    /// with fewer than two.
    func lead(_ cands: [Scored], heard: String) -> Float? {
        let r = ranked(cands, heard: heard)
        return r.count < 2 ? nil : r[0].eff - r[1].eff
    }

    func choose(_ cands: [Scored], heard: String, margin: Float, gap: Float) -> String? {
        let heardWords = wordLetters(heard)
        let ranked = ranked(cands, heard: heard)
        guard let best = ranked.first else { return nil }
        let words = wordLetters(best.c.text)
        var allowed = words.count < heardWords.count ? min(margin, fewerWordsMargin) : margin
        if heardWords.count == 1, words.count >= 2, let h = heardWords.first, let v = words.first,
            h.first == v.first, similarity(h, v) >= verbSimilarity
        {
            allowed = min(allowed, guessedObjectMargin)
        }
        guard best.eff >= -allowed, ranked.count < 2 || best.eff - ranked[1].eff >= gap else { return nil }
        return best.c.text
    }

    /// Step 1's choice: a rival replaces the exact phrase only when it
    /// scores `confusableGap` higher. Scores are relative to anything.
    func chooseOverExact(exact: Float, rivals: [Scored]) -> String? {
        guard let best = rivals.max(by: { $0.score < $1.score }), best.score - exact >= confusableGap else { return nil }
        return best.text
    }
}


/// What the prediction network leaves after a token prefix.
struct PredState {
    let h: [Float]  // 2 x 640
    let c: [Float]  // 2 x 640
    let g: [Float]  // projected output, 640
}

/// A `PredState` as cached, in half precision (the weights are fp16
/// already): 6.4 kB a prefix instead of 12.8 kB.
struct StoredState {
    let h: [Float16]
    let c: [Float16]
    let g: [Float16]
    init(_ s: PredState) {
        h = s.h.map { Float16($0) }
        c = s.c.map { Float16($0) }
        g = s.g.map { Float16($0) }
    }
    var state: PredState { PredState(h: h.map { Float($0) }, c: c.map { Float($0) }, g: g.map { Float($0) }) }
}

/// The final model's prediction network: embedding, then two LSTM layers
/// (Core ML gate order: input, forget, output, cell).
final class Predictor {
    let embed: [Float]  // [1025 x 640]
    let wihT: [[Float]]  // per layer [640 x 2560]
    let whhT: [[Float]]
    let bias: [[Float]]  // per layer [2560]

    init(_ w: ModelWeights) throws {
        embed = try w.tensor("module_prediction_embed_weight_to_fp16", 1025 * jointWidth)
        wihT = [
            transpose(try w.tensor("concat_1_to_fp16", gateWidth * jointWidth), rows: gateWidth, cols: jointWidth),
            transpose(try w.tensor("concat_4_to_fp16", gateWidth * jointWidth), rows: gateWidth, cols: jointWidth),
        ]
        whhT = [
            transpose(try w.tensor("concat_2_to_fp16", gateWidth * jointWidth), rows: gateWidth, cols: jointWidth),
            transpose(try w.tensor("concat_5_to_fp16", gateWidth * jointWidth), rows: gateWidth, cols: jointWidth),
        ]
        bias = [try w.tensor("concat_0_to_fp16", gateWidth), try w.tensor("concat_3_to_fp16", gateWidth)]
    }

    /// One step for `n` sequences at once. `h`, `c`: [n x 2 x 640] row-major
    /// (layer-major per sequence). Returns the new h, c and the outputs
    /// [n x 640].
    func step(tokens: [Int], h: [Float], c: [Float]) -> (h: [Float], c: [Float], out: [Float]) {
        let n = tokens.count
        let w = jointWidth
        var x = [Float](repeating: 0, count: n * w)
        for (k, t) in tokens.enumerated() {
            for i in 0..<w { x[k * w + i] = embed[t * w + i] }
        }
        var newH = h
        var newC = c
        for layer in 0..<2 {
            var hl = [Float](repeating: 0, count: n * w)
            for k in 0..<n { for i in 0..<w { hl[k * w + i] = h[(k * 2 + layer) * w + i] } }
            var gates = [Float](repeating: 0, count: n * gateWidth)
            var rec = [Float](repeating: 0, count: n * gateWidth)
            vDSP_mmul(x, 1, wihT[layer], 1, &gates, 1, vDSP_Length(n), vDSP_Length(gateWidth), vDSP_Length(w))
            vDSP_mmul(hl, 1, whhT[layer], 1, &rec, 1, vDSP_Length(n), vDSP_Length(gateWidth), vDSP_Length(w))
            vDSP_vadd(gates, 1, rec, 1, &gates, 1, vDSP_Length(n * gateWidth))
            var out = [Float](repeating: 0, count: n * w)
            for k in 0..<n {
                for i in 0..<w {
                    let base = k * gateWidth
                    let gi = gates[base + i] + bias[layer][i]
                    let gf = gates[base + w + i] + bias[layer][w + i]
                    let go = gates[base + 2 * w + i] + bias[layer][2 * w + i]
                    let gz = gates[base + 3 * w + i] + bias[layer][3 * w + i]
                    let si = 1 / (1 + exp(-gi)), sf = 1 / (1 + exp(-gf)), so = 1 / (1 + exp(-go))
                    let cc = sf * c[(k * 2 + layer) * w + i] + si * tanh(gz)
                    let hh = so * tanh(cc)
                    newC[(k * 2 + layer) * w + i] = cc
                    newH[(k * 2 + layer) * w + i] = hh
                    out[k * w + i] = hh
                }
            }
            x = out
        }
        return (newH, newC, x)
    }
}

final class PhraseScorer: @unchecked Sendable {
    let bpe: Bpe
    let predictor: Predictor
    let encWT: [Float]  // [1024 x 640]
    let encB: [Float]
    let predWT: [Float]  // [640 x 640]
    let predB: [Float]
    let jointWT: [Float]  // [640 x 1030]
    let jointB: [Float]
    /// Viterbi beam: nodes kept per frame, and the score window.
    var beam = 64
    var window: Float = 25
    var rules = ShortlistRules()
    private let lock = NSLock()
    private var global = PhraseList([])
    private var context = PhraseList([])
    private var frontList = PhraseList([])
    /// Prediction-network states by token prefix, kept across presses.
    private var cache: [[Int]: StoredState] = [:]
    /// About 190 MB at most; 2000 phrases measured 19,485 prefixes.
    private let maxCache = 30_000

    /// Needs `RNNTJoint.mlmodelc`, `Decoder.mlmodelc` and `parakeet_vocab.json`
    /// in `tdtDir`.
    init(tdtDir: URL) throws {
        let joint = try ModelWeights(tdtDir.appendingPathComponent("RNNTJoint.mlmodelc"))
        encWT = transpose(try joint.tensor("joint_enc_weight_to_fp16", jointWidth * encoderWidth), rows: jointWidth, cols: encoderWidth)
        encB = try joint.tensor("joint_enc_bias_to_fp16", jointWidth)
        predWT = transpose(try joint.tensor("joint_pred_weight_to_fp16", jointWidth * jointWidth), rows: jointWidth, cols: jointWidth)
        predB = try joint.tensor("joint_pred_bias_to_fp16", jointWidth)
        jointWT = transpose(
            try joint.tensor("joint_joint_net_2_weight_to_fp16", jointOutputs * jointWidth), rows: jointOutputs, cols: jointWidth)
        jointB = try joint.tensor("joint_joint_net_2_bias_to_fp16", jointOutputs)
        predictor = try Predictor(ModelWeights(tdtDir.appendingPathComponent("Decoder.mlmodelc")))
        bpe = try Bpe(vocabURL: tdtDir.appendingPathComponent("parakeet_vocab.json"))
    }

    /// Replaces the global list. Only normalises the strings.
    func setPhrases(_ list: [String]) -> Double {
        let t = Date()
        let l = PhraseList(list)
        let generation = lock.withLock { () -> Int in
            global = l
            listGeneration += 1
            return listGeneration
        }
        // The verb shortlist can bring 200 phrases at once, whose prediction-
        // network states a first press would compute (126 ms once, measured
        // with `replay` on real speech). They are computed here instead, in
        // the background, 100 phrases at a time, and dropped if a newer list
        // arrives. The list is in use at once all the same.
        Task.detached(priority: .utility) { [weak self] in self?.warm(l, generation: generation) }
        return Date().timeIntervalSince(t) * 1000
    }

    private var listGeneration = 0

    /// Fills the prediction-network cache for every spelling of `list`.
    func warm(_ list: PhraseList, generation: Int) {
        let t = Date()
        var nodes = 0
        var start = 0
        while start < list.phrases.count {
            if lock.withLock({ listGeneration != generation }) { return }
            let trie = PhraseTrie()
            for (i, p) in list.phrases[start..<min(start + 100, list.phrases.count)].enumerated() {
                for v in PhraseScorer.variants(p) {
                    if let toks = bpe.encode(v), !toks.isEmpty { trie.insert(toks, phrase: i) }
                }
            }
            project(trie)
            nodes += trie.count
            start += 100
        }
        log(String(format: "phrases: prediction states for %d phrases ready in %.0f ms (%d trie nodes)",
                   list.phrases.count, Date().timeIntervalSince(t) * 1000, nodes))
    }

    /// Replaces the context list (for example yes/no while a prompt is
    /// open), scored together with the global list.
    func setContext(_ list: [String]) {
        let l = PhraseList(list)
        lock.withLock { context = l }
    }

    /// Replaces the front-app phrases: always shortlisted, `frontBonus`
    /// higher (see the top of this file).
    func setFront(_ list: [String]) {
        let l = PhraseList(list)
        lock.withLock { frontList = l }
    }

    var isEmpty: Bool {
        lock.withLock { global.phrases.isEmpty && context.phrases.isEmpty && frontList.phrases.isEmpty }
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

    /// Fills `trie.g`, from the cache or by running the prediction network
    /// level by level (blank as start symbol, zero state).
    func project(_ trie: PhraseTrie) {
        let n = trie.count
        var states = [PredState?](repeating: nil, count: n)
        let order = (0..<n).sorted { trie.depth[$0] < trie.depth[$1] }
        var level = 0
        var i = 0
        while i < order.count {
            var batch: [Int] = []
            while i < order.count, trie.depth[order[i]] == level {
                batch.append(order[i])
                i += 1
            }
            level += 1
            var todo: [(node: Int, key: [Int])] = []
            for node in batch {
                let key = trie.prefix(node)
                if let s = lock.withLock({ cache[key] }) { states[node] = s.state } else { todo.append((node, key)) }
            }
            if todo.isEmpty { continue }
            let w = jointWidth
            var h = [Float](repeating: 0, count: todo.count * 2 * w)
            var c = h
            var toks: [Int] = []
            for (k, t) in todo.enumerated() {
                if t.node == 0 {
                    toks.append(blankToken)
                } else {
                    let p = states[trie.parent[t.node]]!
                    for j in 0..<(2 * w) {
                        h[k * 2 * w + j] = p.h[j]
                        c[k * 2 * w + j] = p.c[j]
                    }
                    toks.append(trie.token[t.node])
                }
            }
            let r = predictor.step(tokens: toks, h: h, c: c)
            var g = [Float](repeating: 0, count: todo.count * w)
            vDSP_mmul(r.out, 1, predWT, 1, &g, 1, vDSP_Length(todo.count), vDSP_Length(w), vDSP_Length(w))
            for (k, t) in todo.enumerated() {
                var gk = Array(g[(k * w)..<((k + 1) * w)])
                vDSP_vadd(gk, 1, predB, 1, &gk, 1, vDSP_Length(w))
                let s = PredState(
                    h: Array(r.h[(k * 2 * w)..<((k + 1) * 2 * w)]), c: Array(r.c[(k * 2 * w)..<((k + 1) * 2 * w)]), g: gk)
                states[t.node] = s
                let stored = StoredState(s)
                lock.withLock {
                    if cache.count >= maxCache { cache.removeAll(keepingCapacity: true) }
                    cache[t.key] = stored
                }
            }
        }
        var g = [Float](repeating: 0, count: n * jointWidth)
        for k in 0..<n { for j in 0..<jointWidth { g[k * jointWidth + j] = states[k]!.g[j] } }
        trie.g = g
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

    struct Decision {
        /// The phrase that replaces the transcript, if any.
        var chosen: String?
        /// Shortlisted phrases with their joint score relative to the heard
        /// transcript (0 when chosen by exact match), best first, and their
        /// text similarity.
        var candidates: [(text: String, score: Float, similarity: Float)]
        var shortlistMs: Double
        var encodeMs: Double
        var searchMs: Double
        var listed: Int
        /// Short-utterance mode applied to this final.
        var short = false
        /// How far the best phrase led the next, when two were scored.
        var lead: Float? = nil
        /// Short-utterance mode found no phrase clearly best: the plain
        /// transcript stands and should not be trusted much.
        var lowConfidence = false
    }

    /// Decides for one final. `encode` gives the encoder frames of the
    /// segment (the caller may have started it early); it is awaited only
    /// when a phrase is close enough to need it.
    func decide(
        heard: String, partial: String, tokens: [Int], margin: Float, gap: Float, audioMs: Double = .infinity,
        encode: () async throws -> [[Float]]
    ) async throws -> Decision? {
        let t0 = Date()
        let (g, c, f) = lock.withLock { (global, context, frontList) }
        let listed = g.phrases.count + c.phrases.count + f.phrases.count
        if listed == 0 { return nil }
        guard let sl = rules.make(heard: heard, partial: partial, global: g, context: c, front: f) else { return nil }
        let t1 = Date()
        let shortlistMs = t1.timeIntervalSince(t0) * 1000
        var short = sl.items
        let isShort = rules.isShort(audioMs: audioMs, exact: sl.exact != nil)
        if isShort { short = rules.withShortSet(short, global: g, context: c, front: f) }
        if let exact = sl.exact {
            if sl.confusable.isEmpty {
                // Exact match and no rival: no model.
                return Decision(
                    chosen: exact, candidates: [(exact, 0, 1)], shortlistMs: shortlistMs, encodeMs: 0, searchMs: 0,
                    listed: listed)
            }
            short = [Candidate(text: exact, sim: 1, front: false)] + sl.confusable
        }
        if short.isEmpty {
            return Decision(
                chosen: nil, candidates: [], shortlistMs: shortlistMs, encodeMs: 0, searchMs: 0, listed: listed,
                short: isShort, lowConfidence: isShort)
        }
        // 3. Joint scoring of the shortlist. The prediction network runs on
        // the CPU while the encoder (started by the caller) may still run.
        let gt = PhraseTrie()
        gt.insert(tokens, phrase: 0)
        project(gt)
        let trie = PhraseTrie()
        for (i, p) in short.enumerated() {
            for v in PhraseScorer.variants(p.text) {
                if let toks = bpe.encode(v), !toks.isEmpty { trie.insert(toks, phrase: i) }
            }
        }
        project(trie)
        let tp = Date()
        let frames = try await encode()
        let t2 = Date()
        let fr = projectFrames(frames)
        let greedy = viterbi(fr, frames: frames.count, trie: gt).values.max() ?? -.infinity
        var per = [Float](repeating: -.infinity, count: short.count)
        for (node, s) in viterbi(fr, frames: frames.count, trie: trie) {
            for p in trie.terminal[node] where s > per[p] { per[p] = s }
        }
        let scored = per.enumerated().filter { $0.element.isFinite }
            .map { Scored(text: short[$0.offset].text, score: $0.element - greedy, front: short[$0.offset].front) }
        let simOf = Dictionary(short.map { ($0.text, $0.sim) }, uniquingKeysWith: { a, _ in a })
        let cands = scored.sorted { $0.score > $1.score }
            .map { (text: $0.text, score: $0.score, similarity: simOf[$0.text] ?? 0) }
        let encodeMs = t2.timeIntervalSince(tp) * 1000
        let searchMs = tp.timeIntervalSince(t1) * 1000 + Date().timeIntervalSince(t2) * 1000
        var chosen: String? = nil
        if let exact = sl.exact {
            // The exact phrase stands unless a rival clearly explains the
            // audio better (it may even when the heard score is not finite).
            if let e = scored.first(where: { $0.text == exact }) {
                chosen = rules.chooseOverExact(exact: e.score, rivals: scored.filter { $0.text != exact }) ?? exact
            } else {
                chosen = exact
            }
        } else if greedy.isFinite {
            // No comparison without a finite score for what was heard.
            chosen = rules.choose(scored, heard: heard, margin: margin, gap: isShort ? max(gap, rules.shortGap) : gap)
        }
        return Decision(
            chosen: chosen, candidates: cands, shortlistMs: shortlistMs, encodeMs: encodeMs, searchMs: searchMs,
            listed: listed, short: isShort, lead: rules.lead(scored, heard: heard),
            lowConfidence: isShort && chosen == nil)
    }

    /// Compares the prediction network run here with the Core ML decoder on
    /// a few tokens; returns the largest difference of the outputs.
    func checkAgainst(decoderURL: URL) throws -> Float {
        let cfg = MLModelConfiguration()
        cfg.computeUnits = .cpuOnly
        let model = try MLModel(contentsOf: decoderURL, configuration: cfg)
        var h = try MLMultiArray(shape: [2, 1, 640], dataType: .float32)
        var c = try MLMultiArray(shape: [2, 1, 640], dataType: .float32)
        for a in [h, c] { a.dataPointer.bindMemory(to: Float.self, capacity: a.count).update(repeating: 0, count: a.count) }
        var mh = [Float](repeating: 0, count: 2 * jointWidth)
        var mc = mh
        var worst: Float = 0
        for tok in [blankToken, 807, 674, 841, 5] {
            let t = try MLMultiArray(shape: [1, 1], dataType: .int32)
            t[0] = NSNumber(value: tok)
            let len = try MLMultiArray(shape: [1], dataType: .int32)
            len[0] = 1
            let r = try model.prediction(from: MLDictionaryFeatureProvider(dictionary: [
                "targets": t, "target_length": len, "h_in": h, "c_in": c,
            ]))
            guard let d = r.featureValue(for: "decoder")?.multiArrayValue,
                let h2 = r.featureValue(for: "h_out")?.multiArrayValue,
                let c2 = r.featureValue(for: "c_out")?.multiArrayValue
            else { throw phraseError("decoder gave no output") }
            let mine = predictor.step(tokens: [tok], h: mh, c: mc)
            let p = d.dataPointer.bindMemory(to: Float.self, capacity: d.count)
            let s = d.strides[1].intValue
            for i in 0..<jointWidth { worst = max(worst, abs(p[i * s] - mine.out[i])) }
            (mh, mc) = (mine.h, mine.c)
            h = try copyArray(h2)
            c = try copyArray(c2)
        }
        return worst
    }

    func copyArray(_ a: MLMultiArray) throws -> MLMultiArray {
        let b = try MLMultiArray(shape: a.shape, dataType: .float32)
        b.dataPointer.copyMemory(from: a.dataPointer, byteCount: a.count * 4)
        return b
    }
}

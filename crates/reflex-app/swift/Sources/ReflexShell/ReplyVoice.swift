// Reading a reply aloud: the system's speech synthesizer with a voice
// installed on this Mac (AVSpeechSynthesizer synthesizes on the device;
// nothing is sent anywhere). Only what ReplySpeech decides is spoken: the
// "Read replies aloud" setting on and the engine's `speak`. This file only
// starts and stops the voice and says when it finished on its own.

import AVFoundation

/// Used on the main thread only (the delegate hops back to it).
final class ReplyVoice: NSObject, AVSpeechSynthesizerDelegate, @unchecked Sendable {
    private let synth = AVSpeechSynthesizer()
    /// The utterance being read; a stopped one never reports finished.
    private var current: AVSpeechUtterance?
    /// The voice finished reading on its own (not stopped).
    var onFinished: () -> Void = {}

    override init() {
        super.init()
        synth.delegate = self
    }

    func speak(_ text: String) {
        stop()
        let u = AVSpeechUtterance(string: text)
        u.voice = AVSpeechSynthesisVoice(language: AVSpeechSynthesisVoice.currentLanguageCode())
        current = u
        synth.speak(u)
    }

    /// Stops now, mid-word.
    func stop() {
        current = nil
        if synth.isSpeaking { synth.stopSpeaking(at: .immediate) }
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        DispatchQueue.main.async { [weak self] in
            guard let self, utterance === self.current else { return }
            self.current = nil
            self.onFinished()
        }
    }
}

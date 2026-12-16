import XCTest
import ReflexProtocol
@testable import ReflexShellCore

/// Replays what the engine sends for one typed request and checks that the
/// shell ends ready for the next one: nothing busy, the field can open and
/// submit again, and the last line has a hide time (nothing stays up after
/// a request ended, the "stale after a no match" report).
final class RequestSequenceTests: XCTestCase {
    enum Event {
        case status(EngineState, String)
        case notice(String)
        case intended(String)
        case ask(String)
        case error(String)
    }

    private struct Shell {
        var field = CommandFieldModel()
        var display = RequestDisplay(linger: 2.5)
        var lines: [DisplayLine] = []

        init() {
            _ = field.engine(up: true)
            _ = field.setPinned(true)
        }

        mutating func submit(_ text: String) {
            _ = field.toggle(current: "")
            let effects = field.submit(text)
            XCTAssertTrue(effects.contains(.send(.typed(text))), "the line was not sent: \(effects)")
        }

        mutating func replay(_ events: [Event]) {
            for e in events {
                let l: DisplayLine?
                switch e {
                case .status(let s, let line): l = display.status(s, line: line, dryRun: true)
                case .notice(let t): l = display.notice(t)
                case .intended(let t): l = display.intendedOutcome(t)
                case .ask(let t): l = display.ask(t)
                case .error(let m): l = display.error(m)
                }
                if let l { lines.append(l) }
            }
        }

        /// Ready for the next request, with the last line hiding.
        func assertSettled(file: StaticString = #filePath, line: UInt = #line) {
            XCTAssertFalse(display.busy, "still busy", file: file, line: line)
            XCTAssertFalse(field.isOpen, file: file, line: line)
            XCTAssertTrue(field.engineUp, file: file, line: line)
            XCTAssertNotNil(display.line?.hideAfter, "the last line stays up: \(String(describing: display.line))",
                            file: file, line: line)
            var next = field
            XCTAssertEqual(next.toggle(current: "").first, .open(prefill: "", purpose: .request),
                           file: file, line: line)
            XCTAssertTrue(next.submit("open notes").contains(.send(.typed("open notes"))), file: file, line: line)
        }
    }

    func testNoMatch() {
        var s = Shell()
        s.submit("open flurb")
        s.replay([.status(.working, "Working"), .status(.failed, "No match for “open flurb”")])
        s.assertSettled()
        XCTAssertEqual(s.display.line?.style, .failure)
        XCTAssertEqual(s.display.line?.text, "No match for “open flurb”")
    }

    func testLookingForThenNoMatch() {
        var s = Shell()
        s.submit("open flurb")
        s.replay([.status(.working, "Working"), .notice("Looking for flurb…")])
        // While the lookup runs, the line stays with a spinner.
        XCTAssertTrue(s.display.busy)
        XCTAssertEqual(s.display.line, DisplayLine(text: "Looking for flurb…", style: .progress, hideAfter: nil))
        s.replay([.status(.failed, "No match for “open flurb”")])
        s.assertSettled()
        XCTAssertEqual(s.display.line?.text, "No match for “open flurb”")
    }

    func testFoundThenDone() {
        var s = Shell()
        s.submit("open obsidian")
        s.replay([.status(.working, "Working"), .notice("Looking for obsidian…"), .notice("Found Obsidian"),
                  .intended("Open Obsidian"), .status(.done, "Opened Obsidian")])
        s.assertSettled()
        XCTAssertEqual(s.display.line?.text, "Dry run: would open Obsidian. Turn on Real input in the menu to act.")
        XCTAssertEqual(s.display.line?.style, .success)
    }

    func testFoundWhileBusyStaysUntilTheEnd() {
        var s = Shell()
        s.submit("open obsidian")
        s.replay([.status(.working, "Working"), .notice("Found Obsidian")])
        XCTAssertNil(s.display.line?.hideAfter)
        XCTAssertEqual(s.display.line?.style, .normal)
    }

    func testConfirmThenDone() {
        var s = Shell()
        var prompt = ConfirmPrompt()
        s.submit("opn obsidan")
        s.replay([.status(.working, "Working")])
        _ = prompt.open(id: 4, question: "Did you mean: open Obsidian?", reasons: [], countdownMs: 8000, now: 100)
        prompt.shown(fully: true)
        XCTAssertEqual(prompt.answer(true, now: 101),
                       [.hide, .resignKey, .send(.confirm(id: 4, yes: true)), .showPill])
        XCTAssertEqual(prompt.closed(id: 4), [])
        s.replay([.intended("Open Obsidian"), .status(.done, "Opened Obsidian"), .status(.idle, "Ready")])
        s.assertSettled()
        XCTAssertFalse(prompt.isOpen)
    }

    func testEngineErrorIsShownAndEndsTheRequest() {
        var s = Shell()
        s.submit("x")
        s.replay([.error("line too long")])
        s.assertSettled()
        XCTAssertEqual(s.display.line?.text, "Engine: line too long")
        XCTAssertEqual(s.display.line?.style, .failure)
    }

    func testErrorWhileBusyStillEnds() {
        var s = Shell()
        s.submit("x")
        s.replay([.status(.working, "Working"), .notice("Thinking…"), .error("model call failed")])
        s.assertSettled()
    }

    func testLateProgressNoticeAfterTheEndHides() {
        var s = Shell()
        s.submit("open flurb")
        s.replay([.status(.working, "Working"), .status(.failed, "No match"), .notice("Looking for flurb…")])
        s.assertSettled()
        XCTAssertEqual(s.display.line?.style, .normal, "no spinner once the request ended")
    }

    func testIdleGivesAStayingLineAHideTime() {
        var s = Shell()
        s.submit("open flurb")
        s.replay([.status(.working, "Working"), .notice("Thinking…"), .status(.idle, "Ready")])
        s.assertSettled()
    }

    func testAskThenFailedKeepsTheQuestion() {
        var s = Shell()
        s.submit("open code")
        let q = "Several apps match: Visual Studio Code, Xcode. Say the full name."
        s.replay([.status(.working, "Working"), .ask(q), .status(.failed, "Needs a slot")])
        s.assertSettled()
        XCTAssertEqual(s.display.line?.text, q)
        XCTAssertGreaterThan(s.display.line?.hideAfter ?? 0, 2.5)
    }

    func testTheAskDoesNotLeakIntoTheNextRequest() {
        var s = Shell()
        s.submit("open code")
        s.replay([.status(.working, "Working"), .ask("Several apps match: A, B. Say the full name."),
                  .status(.failed, "Needs a slot")])
        s.submit("open flurb")
        s.replay([.status(.working, "Working"), .status(.failed, "No match")])
        XCTAssertEqual(s.display.line?.text, "No match")
    }

    func testSecondRequestWhileAResultShows() {
        var s = Shell()
        s.submit("open flurb")
        s.replay([.status(.working, "Working"), .status(.failed, "No match")])
        // The result line is still up: a new request goes through.
        s.submit("open notes")
        s.replay([.status(.working, "Working"), .status(.done, "Opened Notes")])
        s.assertSettled()
    }

    func testLearnedIsSubtleAndShort() {
        var d = RequestDisplay()
        _ = d.status(.done, line: "Opened Obsidian", dryRun: false)
        XCTAssertEqual(d.notice("Learned: “open my notes”"),
                       DisplayLine(text: "Learned: “open my notes”", style: .subtle, hideAfter: 2))
    }

    func testStillWorkingAfterTheTimeout() {
        var d = RequestDisplay()
        _ = d.status(.working, line: "Working", dryRun: true)
        _ = d.notice("Thinking…")
        XCTAssertEqual(d.progressTimedOut(), DisplayLine(text: "Still working…", style: .progress, hideAfter: nil))
        _ = d.status(.done, line: "Done", dryRun: false)
        XCTAssertNil(d.progressTimedOut(), "nothing to say once the request ended")
    }

    func testNoStillWorkingAfterAnotherLine() {
        var d = RequestDisplay()
        _ = d.status(.working, line: "Working", dryRun: true)
        _ = d.notice("Looking for x…")
        _ = d.notice("Found X")
        XCTAssertNil(d.progressTimedOut())
    }

    func testEngineGoneEndsTheRequest() {
        var d = RequestDisplay()
        _ = d.status(.working, line: "Working", dryRun: true)
        _ = d.notice("Thinking…")
        d.engineGone()
        XCTAssertFalse(d.busy)
        XCTAssertNotNil(d.line?.hideAfter)
    }

    func testHiddenForgetsOnlyThatLine() {
        var d = RequestDisplay()
        let a = d.say("a")
        let b = d.say("b")
        d.hidden(a)
        XCTAssertEqual(d.line, b)
        d.hidden(b)
        XCTAssertNil(d.line)
    }

    func testNoticeKinds() {
        XCTAssertEqual(NoticeKind.of("Looking for obsidian…"), .progress)
        XCTAssertEqual(NoticeKind.of("Thinking…"), .progress)
        XCTAssertEqual(NoticeKind.of("Found Obsidian"), .found)
        XCTAssertEqual(NoticeKind.of("Learned: “x”"), .learned)
        XCTAssertEqual(NoticeKind.of("Could not verify X"), .other)
    }
}

final class ConfirmPromptTests: XCTestCase {
    func testOpenShowsTheQuestionAndReasons() {
        var p = ConfirmPrompt()
        XCTAssertEqual(p.open(id: 1, question: "Quit Safari?", reasons: ["closes windows"], countdownMs: 5000, now: 0),
                       [.show(id: 1, question: "Quit Safari?", detail: "Asks because: closes windows")])
        XCTAssertTrue(p.isOpen)
    }

    func testAnswerGivesTheKeyboardBackBeforeSending() {
        var p = ConfirmPrompt()
        _ = p.open(id: 2, question: "Did you mean: open Notes?", reasons: [], countdownMs: 5000, now: 0)
        XCTAssertEqual(p.answer(false, now: 0.1), [.hide, .resignKey, .send(.confirm(id: 2, yes: false)), .showPill])
        XCTAssertFalse(p.isOpen)
        XCTAssertEqual(p.answer(true, now: 1), [], "answered once")
    }

    func testYesIsRefusedWhileAnyTextIsCut() {
        var p = ConfirmPrompt()
        _ = p.open(id: 6, question: "q", reasons: ["a"], countdownMs: 5000, now: 0)
        XCTAssertEqual(p.answer(true, now: 2), [], "not yet laid out")
        p.shown(fully: false)
        XCTAssertEqual(p.answer(true, now: 2), [], "text cut")
        XCTAssertTrue(p.isOpen)
        // No is always possible.
        XCTAssertEqual(p.answer(false, now: 2), [.hide, .resignKey, .send(.confirm(id: 6, yes: false)), .showPill])
    }

    func testANewPromptStartsNotShown() {
        var p = ConfirmPrompt()
        _ = p.open(id: 7, question: "q", reasons: [], countdownMs: 5000, now: 0)
        p.shown(fully: true)
        _ = p.closed(id: 7)
        _ = p.open(id: 8, question: "longer", reasons: [], countdownMs: 5000, now: 10)
        XCTAssertFalse(p.fullyShown)
        XCTAssertEqual(p.answer(true, now: 11), [])
    }

    func testTheReasonLineIsPlainWordsNeverACode() {
        XCTAssertEqual(ConfirmPrompt.detail(["declared:send", "submit:unknown-effect", "secure-field"]),
                       "Asks because: sends a message, may submit something, password field")
        XCTAssertEqual(ConfirmPrompt.detail(["declared:quit"]), "Asks because: quits the app")
        XCTAssertEqual(ConfirmPrompt.detail(["word:delete"]), "Asks because: says \u{201C}delete\u{201D}")
        // The engine's own reasons are already words.
        XCTAssertEqual(ConfirmPrompt.detail(["picked by the local model"]), "Asks because: picked by the local model")
        // Unknown codes still show, in words: never dropped, never empty.
        XCTAssertEqual(ConfirmPrompt.detail(["declared:frobnicate"]), "Asks because: marked as risky: frobnicate")
        XCTAssertEqual(ConfirmPrompt.detail(["role-context:x"]), "Asks because: may be risky")
        XCTAssertEqual(ConfirmPrompt.detail(["mined"]), "Asks because: may be risky")
        XCTAssertEqual(ConfirmPrompt.detail(["declared:frobnicate", "role-context:x", "mined"]),
                       "Asks because: marked as risky: frobnicate, may be risky")
        for codes in [["declared:x"], ["zzz"], ["a:b"], ["declared:"]] {
            XCTAssertFalse(ConfirmPrompt.detail(codes).isEmpty, "\(codes)")
        }
        XCTAssertEqual(ConfirmPrompt.detail([]), "")
        // The same phrase once.
        XCTAssertEqual(ConfirmPrompt.detail(["chord:cmd+q", "declared:quit"]), "Asks because: quits the app")
        for code in ["declared:send", "submit:unknown-effect", "secure-field", "chord:cmd+shift+d", "ctrl-chord:ctrl+x"] {
            XCTAssertFalse(ConfirmPrompt.detail([code]).contains(":") && ConfirmPrompt.detail([code]).contains(code), code)
        }
    }

    func testReturnInTheFirstHalfSecondDoesNotSayYes() {
        var p = ConfirmPrompt()
        _ = p.open(id: 3, question: "q", reasons: [], countdownMs: 5000, now: 10)
        p.shown(fully: true)
        XCTAssertEqual(p.answer(true, now: 10.2), [])
        XCTAssertTrue(p.isOpen)
        XCTAssertEqual(p.answer(true, now: 10.6), [.hide, .resignKey, .send(.confirm(id: 3, yes: true)), .showPill])
    }

    func testTimeoutClosesAndSendsNothing() {
        var p = ConfirmPrompt()
        _ = p.open(id: 4, question: "q", reasons: [], countdownMs: 2000, now: 0)
        XCTAssertEqual(p.remaining(now: 1), 0.5, accuracy: 0.001)
        XCTAssertEqual(p.tick(now: 1.9), [])
        XCTAssertEqual(p.tick(now: 2), [.hide, .resignKey, .showPill])
        XCTAssertFalse(p.isOpen)
    }

    func testEngineCloseOnlyForTheOpenPrompt() {
        var p = ConfirmPrompt()
        _ = p.open(id: 5, question: "q", reasons: [], countdownMs: 2000, now: 0)
        XCTAssertEqual(p.closed(id: 9), [])
        XCTAssertEqual(p.closed(id: 5), [.hide, .resignKey, .showPill])
        XCTAssertEqual(p.reset(), [])
    }

    func testConfirmSitsAbovePillWithinTheScreen() {
        let anchor = CGPoint(x: 500, y: 100)
        let f = PillGeometry.panelFrame(anchor: anchor, expanded: false, above: PillGeometry.confirmSize)
        XCTAssertGreaterThanOrEqual(f.width, PillGeometry.confirmSize.width)
        XCTAssertEqual(f.midX, anchor.x, accuracy: 1)
        XCTAssertGreaterThanOrEqual(f.height, PillGeometry.collapsed.height + PillGeometry.confirmSize.height)
    }
}

final class ConfirmFitTests: XCTestCase {
    /// A fake measure: 6 pt a character, 15 pt a line (bold 16).
    private func measure(_ t: String, _ bold: Bool, _ w: CGFloat) -> CGFloat {
        let perLine = max(1, Int(w / 6))
        let lines = t.split(separator: "\n", omittingEmptySubsequences: false)
            .map { max(1, ($0.count + perLine - 1) / perLine) }.reduce(0, +)
        return CGFloat(lines) * (bold ? 16 : 15)
    }

    private func place(_ q: String, _ reasons: [String]) -> ConfirmFit.Placement {
        ConfirmFit.place(question: q, detail: ConfirmPrompt.detail(reasons), measure: measure)
    }

    private func attachedHeights(_ p: ConfirmFit.Placement, file: StaticString = #filePath, line: UInt = #line)
        -> (size: CGSize, q: CGFloat, d: CGFloat)? {
        guard case .attached(let size, let q, let d) = p else {
            XCTFail("expected attached, got \(p)", file: file, line: line)
            return nil
        }
        return (size, q, d)
    }

    func testShortPromptKeepsTheCompactSize() {
        guard let a = attachedHeights(place("Did you mean: open Notes?", [])) else { return }
        // One line for the question, the button row, the pads: no more.
        XCTAssertEqual(a.size, CGSize(width: ConfirmFit.width,
                                      height: ConfirmFit.topPad + 16 + ConfirmFit.buttonsGap
                                        + ConfirmFit.buttonsHeight + ConfirmFit.bottomPad))
    }

    func testLongQuestionGrowsAndIsNotCut() {
        let q = String(repeating: "Send the message to Alex now ", count: 6)
        let needed = measure(q, true, ConfirmFit.textWidth)
        guard let a = attachedHeights(place(q, [])) else { return }
        XCTAssertGreaterThan(needed, 16, "wraps to several lines")
        XCTAssertGreaterThanOrEqual(a.q, needed)
        XCTAssertGreaterThan(a.size.height, ConfirmFit.minHeight)
        XCTAssertLessThanOrEqual(a.size.height, ConfirmFit.maxHeight)
    }

    func testManyReasonsGrowAndAreNotCut() {
        let reasons = (1...8).map { "reason number \($0)" }
        let needed = measure(ConfirmPrompt.detail(reasons), false, ConfirmFit.textWidth)
        guard let a = attachedHeights(place("Quit Safari?", reasons)) else { return }
        XCTAssertGreaterThanOrEqual(a.d, needed)
        // Everything fits in the height: pads, question, reasons, buttons.
        XCTAssertGreaterThanOrEqual(a.size.height, ConfirmFit.topPad + a.q + ConfirmFit.textGap + a.d
                                    + ConfirmFit.buttonsGap + ConfirmFit.buttonsHeight + ConfirmFit.bottomPad)
    }

    func testTooLongQuestionAndReasonsGoToThePanel() {
        let q = String(repeating: "Delete every file in the folder Documents ", count: 12)
        let reasons = (1...30).map { "reason \($0) that is fairly long" }
        XCTAssertEqual(place(q, reasons), .panel)
        XCTAssertEqual(place(q + q + q, []), .panel)
        XCTAssertEqual(place("Quit?", (1...80).map { "reason \($0)" }), .panel)
    }

    func testNothingCut() {
        XCTAssertTrue(ConfirmFit.nothingCut(question: (32, 32), detail: (0, 0)))
        XCTAssertFalse(ConfirmFit.nothingCut(question: (16, 32), detail: (15, 15)))
        XCTAssertFalse(ConfirmFit.nothingCut(question: (32, 32), detail: (15, 30)))
    }
}

final class MicrophoneLineTests: XCTestCase {
    func testDetection() {
        XCTAssertTrue(MicrophoneLine.saysPermissionMissing("Failed: no microphone permission for Reflex"))
        XCTAssertTrue(MicrophoneLine.saysPermissionMissing("Microphone permission is missing"))
        XCTAssertFalse(MicrophoneLine.saysPermissionMissing("No match for “open microphone”"))
    }

    func testFailedMicrophoneLineIsRedWithTheSettingsAction() {
        var d = RequestDisplay()
        _ = d.status(.listening, line: "Listening", dryRun: true)
        let l = d.status(.failed, line: "Failed: no microphone permission for Reflex", dryRun: true)
        XCTAssertEqual(l?.style, .failure)
        XCTAssertEqual(l?.action, .openMicrophoneSettings)
        XCTAssertNotNil(l?.hideAfter)
        XCTAssertFalse(d.busy)
        XCTAssertEqual(LineAction.openMicrophoneSettings.url,
                       "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
    }

    func testOtherFailuresHaveNoAction() {
        var d = RequestDisplay()
        XCTAssertNil(d.status(.failed, line: "No match", dryRun: true)?.action)
    }
}

/// What the user said and what Reflex does are two parts of the line,
/// never one: the words stay the user's from the first partial to the end.
final class SaidAndDoneTests: XCTestCase {
    private func spoken(_ d: inout RequestDisplay, _ words: [String]) {
        _ = d.status(.listening, line: "Listening", dryRun: false)
        for w in words { _ = d.partial(w) }
        _ = d.status(.working, line: "Working", dryRun: false)
    }

    func testIntendedKeepsTheWordsApart() {
        var d = RequestDisplay()
        spoken(&d, ["switch", "switch back"])
        let l = d.intendedOutcome("Open Grok Bot")
        XCTAssertEqual(l.text, "Open Grok Bot")
        XCTAssertEqual(l.said?.text, "switch back")
        XCTAssertEqual(l.plain, "\u{201C}switch back\u{201D} \u{2192} Open Grok Bot")
        // Success: no result text, what Reflex did stays.
        let end = d.status(.done, line: "Done in 40 ms", dryRun: false)
        XCTAssertEqual(end?.text, "Open Grok Bot")
        XCTAssertEqual(end?.said?.text, "switch back")
    }

    func testIntendedBeforeTheFinalTranscript() {
        // The engine may decide on a partial: the final words still replace
        // the partial ones, and Reflex's part stays.
        var d = RequestDisplay()
        spoken(&d, ["open my"])
        _ = d.intendedOutcome("Open Notes")
        let l = d.heard("open my notes")
        XCTAssertEqual(l.text, "Open Notes")
        XCTAssertEqual(l.said?.text, "open my notes")
    }

    func testCorrectionStaysMarked() {
        var d = RequestDisplay()
        spoken(&d, ["open my notes in obsidion"])
        let l = d.heard("open my notes in Obsidian",
                        parts: [CorrectedPart(text: "open my notes in ", heard: nil),
                                CorrectedPart(text: "Obsidian", heard: "obsidion")])
        XCTAssertEqual(l.said?.parts, [SaidPart("open my notes in "), SaidPart("Obsidian", corrected: true)])
        XCTAssertEqual(l.text, "")
        XCTAssertEqual(d.intendedOutcome("Open Obsidian").said?.hasCorrections, true)
    }

    func testTypedRequestHasNoWordsFromTheLastOne() {
        var d = RequestDisplay()
        spoken(&d, ["switch back"])
        _ = d.status(.done, line: "Done", dryRun: false)
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertNil(d.intendedOutcome("Open Notes").said)
    }

    func testSameSentenceShowsOnce() {
        XCTAssertTrue(TwoPartLine.same("open safari", "Open Safari."))
        XCTAssertTrue(TwoPartLine.same("Open  Safari!", "open safari"))
        XCTAssertFalse(TwoPartLine.same("switch back", "Back to Grok"))
        XCTAssertFalse(TwoPartLine.same("", ""))
        let once = DisplayLine(text: "Open Safari", style: .normal, hideAfter: nil, said: Said("open safari"))
        XCTAssertEqual(TwoPartLine.parts(once).action, "")
        XCTAssertEqual(once.plain, "\u{201C}open safari\u{201D}")
        // The result after it is not the same, so both show.
        let done = DisplayLine(text: "Done", style: .success, hideAfter: nil, said: Said("open safari"))
        XCTAssertEqual(TwoPartLine.parts(done).action, "Done")
        // Blank words: only Reflex's part.
        let blank = DisplayLine(text: "Working…", style: .progress, hideAfter: nil, said: Said("  "))
        XCTAssertNil(TwoPartLine.parts(blank).said)
        XCTAssertEqual(blank.plain, "Working…")
    }

    func testHeardPartIsCutFirst() {
        // A fake measure: one point a character, action of 12, room for 30.
        let action = 12
        let room = 30
        func fits(_ n: Int, of count: Int) -> Bool {
            let heard = n < count ? n + 1 : n
            return 2 + heard + 3 + action <= room
        }
        // Short words: all kept.
        XCTAssertEqual(TwoPartLine.heardKept(count: 10) { fits($0, of: 10) }, 10)
        // Long words: cut to what fits, the action whole.
        let kept = TwoPartLine.heardKept(count: 80) { fits($0, of: 80) }
        XCTAssertEqual(kept, 12)
        // Not even a few words fit: the heard part goes.
        XCTAssertEqual(TwoPartLine.heardKept(count: 80) { _ in false }, 0)
        XCTAssertEqual(TwoPartLine.heardKept(count: 0) { _ in true }, 0)
    }

    func testCutWordsEndWithEllipsis() {
        let s = Said(parts: [SaidPart("open my "), SaidPart("Obsidian", corrected: true)])
        XCTAssertEqual(s.prefix(8).parts, [SaidPart("open my"), SaidPart("…")])
        XCTAssertEqual(s.prefix(10).parts, [SaidPart("open my "), SaidPart("Ob", corrected: true), SaidPart("…")])
        XCTAssertEqual(s.prefix(99), s)
    }

    func testNoSpeechIsNeutral() {
        var d = RequestDisplay()
        spoken(&d, [])
        let l = d.status(.failed, line: "Didn't hear anything", dryRun: false)
        XCTAssertEqual(l?.style, .normal)
        XCTAssertNil(l?.said)
        XCTAssertEqual(Buddy.expression(lineStyle: l?.style, engineDown: false), .idle)
        // By outcome kind, whatever the line says.
        var e = RequestDisplay()
        spoken(&e, [])
        let k = e.status(.failed, line: "", dryRun: false, reason: "no_speech")
        XCTAssertEqual(k?.text, RequestDisplay.noSpeechText)
        XCTAssertEqual(k?.style, .normal)
        XCTAssertNotNil(k?.hideAfter)
        XCTAssertTrue(RequestDisplay.isNoSpeech(reason: nil, line: "Didn\u{2019}t hear anything."))
        XCTAssertFalse(RequestDisplay.isNoSpeech(reason: "no_match", line: "No match"))
    }

    func testIdleKeepsTheWords() {
        var d = RequestDisplay()
        spoken(&d, ["switch back"])
        _ = d.intendedOutcome("Back to Grok")
        let l = d.status(.idle, line: "Ready", dryRun: false)
        XCTAssertEqual(l?.said?.text, "switch back")
        XCTAssertEqual(l?.text, "Back to Grok")
    }
}

/// The pill never says how long something took.
final class NoDurationTests: XCTestCase {
    func testTrailingDurationsGo() {
        let cases = [
            ("Done in 412 ms", "Done"),
            ("Done in 1.2 s", "Done"),
            ("Opened Notes (412 ms).", "Opened Notes."),
            ("Opened Notes, 3 s", "Opened Notes"),
            ("Done after 2 seconds", "Done"),
            ("Dry run done in 12 ms", "Dry run done"),
            ("Failed after 30 s: timed out", "Failed after 30 s: timed out"),
            ("Done", "Done"),
            ("412 ms", "412 ms"),
            ("Opened 3 tabs", "Opened 3 tabs"),
            ("Set a timer for 5 s and start", "Set a timer for 5 s and start"),
        ]
        for (line, want) in cases { XCTAssertEqual(ResultLine.withoutDuration(line), want, line) }
    }

    func testDoneLineHasNoTime() {
        var d = RequestDisplay()
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertEqual(d.status(.done, line: "Done in 412 ms", dryRun: false)?.text, "")
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertEqual(d.status(.failed, line: "No match in 80 ms", dryRun: false)?.text, "No match")
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertEqual(d.status(.stopped, line: "Stopped after 2 s", dryRun: false)?.text, "Stopped")
    }

    func testHistoryKeepsTheTimeOnlyInTheDetail() {
        let row = HistoryLog.parse(#"{"kind":"run","request":"open calendar","request_end_unix_ms":1000,"done_unix_ms":1412,"ok":true,"source":"typed"}"#)
        XCTAssertEqual(row.map(HistoryText.detail), "Source: typed\nTook 412 ms")
    }
}

/// `heard`: the final transcript or the typed line, before `intended`.
final class HeardMessageTests: XCTestCase {
    func testDecodes() throws {
        let m = try EngineMessage.decode(#"{"type":"heard","text":"switch back","parts":[{"text":"switch back"}]}"#)
        XCTAssertEqual(m, .heard(text: "switch back", parts: [CorrectedPart(text: "switch back", heard: nil)]))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"heard","text":"open notes"}"#),
                       .heard(text: "open notes", parts: []))
    }

    func testReplacesTheWordsAndKeepsReflexsPart() {
        var d = RequestDisplay()
        _ = d.status(.listening, line: "Listening", dryRun: false)
        _ = d.partial("switch bac")
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertEqual(d.heard("switch back").said?.text, "switch back")
        let l = d.intendedOutcome("Back to Grok")
        XCTAssertEqual(l.plain, "\u{201C}switch back\u{201D} \u{2192} Back to Grok")
        // A correction after it: new words, same action.
        let c = d.heard("switch back", parts: [CorrectedPart(text: "switch back", heard: "which back")])
        XCTAssertEqual(c.text, "Back to Grok")
        XCTAssertEqual(c.said?.hasCorrections, true)
    }

    func testTypedRequestBeforeWorking() {
        // A typed line: `heard` may come before `working`; the words stay.
        var d = RequestDisplay()
        _ = d.heard("open notes")
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertEqual(d.intendedOutcome("Open Notes").said?.text, "open notes")
        XCTAssertEqual(d.status(.done, line: "Done in 9 ms", dryRun: false)?.said?.text, "open notes")
        // The next request starts without them.
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertNil(d.intendedOutcome("Open Mail").said)
    }
}

/// A request that worked is part of a flow, not an ending.
final class FlowTests: XCTestCase {
    func testSuccessKeepsTheActionAndNoResultText() {
        var d = RequestDisplay()
        _ = d.status(.listening, line: "Listening", dryRun: false)
        _ = d.partial("switch back")
        _ = d.status(.working, line: "Working", dryRun: false)
        _ = d.intendedOutcome("Back to Grok")
        let l = d.status(.done, line: "Done in 40 ms", dryRun: false)
        XCTAssertEqual(l, DisplayLine(text: "Back to Grok", style: .success, hideAfter: SuccessCue.settledFor,
                                      said: Said("switch back")))
        XCTAssertFalse(d.busy)
        // Same words and action: once.
        var e = RequestDisplay()
        _ = e.status(.working, line: "Working", dryRun: false)
        _ = e.heard("open safari")
        _ = e.intendedOutcome("Open Safari")
        XCTAssertEqual(e.status(.done, line: "Done", dryRun: false)?.plain, "\u{201C}open safari\u{201D}")
    }

    func testOtherEndingsStillSaySo() {
        var d = RequestDisplay()
        _ = d.status(.working, line: "Working", dryRun: true)
        _ = d.intendedOutcome("Open Notes")
        XCTAssertEqual(d.status(.done, line: "Done", dryRun: true)?.text,
                       "Dry run: would open Notes. Turn on Real input in the menu to act.")
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertEqual(d.status(.failed, line: "No match for \u{201C}open flurb\u{201D}", dryRun: false)?.style, .failure)
        _ = d.status(.working, line: "Working", dryRun: false)
        XCTAssertEqual(d.status(.failed, line: "", dryRun: false, reason: "no_speech")?.text, RequestDisplay.noSpeechText)
    }

    func testNextRequestTakesOverAtOnce() {
        var d = RequestDisplay()
        _ = d.status(.working, line: "Working", dryRun: false)
        _ = d.heard("switch back")
        _ = d.intendedOutcome("Back to Grok")
        _ = d.status(.done, line: "Done", dryRun: false)
        // The talk key goes down during the cue: the new request's line.
        XCTAssertEqual(d.status(.listening, line: "Listening", dryRun: false)?.text, RequestDisplay.listeningText)
        XCTAssertNil(d.line?.said)
    }

    func testCueIsShortAndSoft() {
        XCTAssertEqual(SuccessCue.glow(at: 0, reduced: false), SuccessCue.peak)
        XCTAssertLessThan(SuccessCue.glow(at: 0.3, reduced: false), SuccessCue.peak)
        XCTAssertEqual(SuccessCue.glow(at: SuccessCue.cue, reduced: false), 0)
        // Reduced motion: a steady colour, then none.
        XCTAssertEqual(SuccessCue.glow(at: 0.3, reduced: true), SuccessCue.peak)
        XCTAssertEqual(SuccessCue.glow(at: 0.6, reduced: true), 0)
        XCTAssertTrue((0.4...0.6).contains(SuccessCue.cue))
    }

    func testWidthHoldsAcrossAQuickRun() {
        var h = WidthHold()
        XCTAssertEqual(h.width(300, now: 0), 300)
        // The next command's "Listening…" is narrower: the pill keeps its width.
        XCTAssertEqual(h.width(180, now: 2), 300)
        XCTAssertEqual(h.width(340, now: 3), 340)
        XCTAssertEqual(h.width(200, now: 3 + WidthHold.holdFor - 0.1), 340)
        // After a pause the pill fits its line again.
        XCTAssertEqual(h.width(200, now: 20), 200)
        h.reset()
        XCTAssertEqual(h.width(150, now: 21), 150)
    }
}

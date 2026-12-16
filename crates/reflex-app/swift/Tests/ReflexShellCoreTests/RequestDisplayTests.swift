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

    func testReturnInTheFirstHalfSecondDoesNotSayYes() {
        var p = ConfirmPrompt()
        _ = p.open(id: 3, question: "q", reasons: [], countdownMs: 5000, now: 10)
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

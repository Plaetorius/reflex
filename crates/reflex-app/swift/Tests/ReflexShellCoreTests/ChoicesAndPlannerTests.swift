import XCTest
import ReflexProtocol
@testable import ReflexShellCore

final class AskChoicesTests: XCTestCase {
    func testTheEnginesForms() {
        XCTAssertEqual(AskChoices.parse("Which one? 1. Archive (Inbox) or 2. Archive (Drafts)?"),
                       AskChoices(question: "Which one?", options: ["Archive (Inbox)", "Archive (Drafts)"]))
        XCTAssertEqual(AskChoices.parse("Which one? 1. Send, 2. Send Later or 3. Send and Archive, then close?")?.options,
                       ["Send", "Send Later", "Send and Archive, then close"])
    }

    func testNotAChoiceQuestion() {
        XCTAssertNil(AskChoices.parse("Message who?"))
        XCTAssertNil(AskChoices.parse("Which one? 1. Archive?"))
        XCTAssertNil(AskChoices.parse("Which one: Mail or Notes?"))
        XCTAssertNil(AskChoices.parse("Open 1. file or 2. folder"))
    }

    func testAClickAnswersByNumber() {
        let c = AskChoices.parse("Which one? 1. A or 2. B?")!
        XCTAssertEqual(c.answer(1), .typed("2"))
        XCTAssertNil(c.answer(2))
        XCTAssertEqual(c.rowTitle(0), "1  A")
    }

    func testPromptLifecycle() {
        var p = ChoicePrompt()
        p.ask("Which one? 1. A or 2. B?", now: 0)
        XCTAssertNotNil(p.choices)
        XCTAssertFalse(p.tick(now: 10))
        XCTAssertTrue(p.tick(now: ChoicePrompt.shownFor))
        XCTAssertNil(p.choices)
        p.ask("Which one? 1. A or 2. B?", now: 0)
        p.ask("Message who?", now: 1)
        XCTAssertNil(p.choices)
        XCTAssertTrue(ChoicePrompt.ends(ShellMessage.typed("2")))
        XCTAssertTrue(ChoicePrompt.ends(ShellMessage.talkDown))
        XCTAssertFalse(ChoicePrompt.ends(ShellMessage.getSettings))
        XCTAssertTrue(ChoicePrompt.ends(EngineMessage.status(state: .listening, line: "", ms: nil, dryRun: false, reason: nil)))
        XCTAssertFalse(ChoicePrompt.ends(EngineMessage.status(state: .failed, line: "", ms: nil, dryRun: false, reason: nil)))
        XCTAssertTrue(ChoicePrompt.ends(EngineMessage.circle(CircleTarget(x: 0, y: 0, w: 1, h: 1))))
    }
}

final class SpeechStatusLineTests: XCTestCase {
    private let ready = SpeechInfo(state: .ready, line: "Speech: ready")
    private let restarting = SpeechInfo(state: .loading, line: "Speech: restarting (the speech helper stopped; attempt 2 of 3)")
    private let off = SpeechInfo(state: .unavailable, line: "Speech: off (the speech helper stopped); typing works")

    func testRestartingReadyAgainAndOff() {
        XCTAssertEqual(SpeechStatusLine.pillLine(restarting, previous: ready)?.style, .progress)
        XCTAssertEqual(SpeechStatusLine.pillLine(ready, previous: restarting)?.text, "Speech is ready again.")
        let o = SpeechStatusLine.pillLine(off, previous: restarting)
        XCTAssertEqual(o?.style, .failure)
        XCTAssertEqual(o?.action, .restartReflex)
        XCTAssertTrue(SpeechStatusLine.offersRestart(off))
        XCTAssertFalse(SpeechStatusLine.offersRestart(ready))
        XCTAssertEqual(SpeechStatusLine.menuBarNote(restarting), "speech restarting")
        XCTAssertEqual(SpeechStatusLine.menuBarNote(off), "speech off")
        XCTAssertNil(SpeechStatusLine.menuBarNote(ready))
    }

    func testStartUpIsMenuOnly() {
        XCTAssertNil(SpeechStatusLine.pillLine(SpeechInfo(state: .loading, line: "Speech: loading models"), previous: nil))
        XCTAssertNil(SpeechStatusLine.pillLine(ready, previous: SpeechInfo(state: .loading, line: "Speech: loading models")))
        XCTAssertNil(SpeechStatusLine.pillLine(off, previous: nil))
        XCTAssertNil(SpeechStatusLine.pillLine(ready, previous: nil))
    }

    func testSpeechLineHidesAndKeepsItsAction() {
        var d = RequestDisplay()
        let l = d.speech("off", style: .failure, action: .restartReflex)
        XCTAssertEqual(l.action, .restartReflex)
        XCTAssertNotNil(l.hideAfter)
    }
}

final class PlannerTextTests: XCTestCase {
    private let cloud = OpenAIServer(label: "c", baseURL: "https://x", model: "m", local: false, keyAccount: "openai-compatible.c")
    private let local = OpenAIServer(label: "l", baseURL: "http://localhost:1/v1", model: "m", local: true, keyAccount: "openai-compatible.l")

    func testLocationAndKeyHints() {
        XCTAssertEqual(PlannerText.location(local), "On this Mac \u{2014} nothing leaves")
        XCTAssertEqual(PlannerText.location(cloud), "Cloud server")
        XCTAssertTrue(PlannerText.keyHint(provider: .openaiCompatible, server: cloud)!.contains("openai-compatible.c"))
        XCTAssertTrue(PlannerText.keyHint(provider: .openaiCompatible, server: local)!.hasPrefix("No key needed"))
        XCTAssertTrue(PlannerText.keyHint(provider: .anthropic, server: nil)!.contains("\u{201C}anthropic\u{201D}"))
        XCTAssertNil(PlannerText.keyHint(provider: .none, server: cloud))
        // The command asks for the key; it never holds one.
        XCTAssertEqual(PlannerText.keyCommand(account: "anthropic"),
                       "security add-generic-password -U -s dev.reflex.tier3 -a anthropic -w")
    }

    func testPricesAndOneLineValues() {
        XCTAssertEqual(PlannerText.price(""), .some(nil))
        XCTAssertEqual(PlannerText.price(" $0.5 "), .some(0.5))
        XCTAssertEqual(PlannerText.price("1000"), .some(1000))
        XCTAssertNil(PlannerText.price("1001"))
        XCTAssertNil(PlannerText.price("-1"))
        XCTAssertNil(PlannerText.price("cheap"))
        XCTAssertEqual(PlannerText.priceText(nil), "")
        XCTAssertEqual(PlannerText.priceText(2), "2")
        XCTAssertEqual(PlannerText.priceText(0.25), "0.25")
        XCTAssertTrue(PlannerText.isOneLine("lm-studio"))
        XCTAssertFalse(PlannerText.isOneLine("a\nb"))
        XCTAssertFalse(PlannerText.isOneLine(String(repeating: "a", count: 257)))
    }

    func testInstructionsCountBytes() {
        XCTAssertEqual(InstructionsText.counter("héllo"), "6 / 1024 bytes")
        XCTAssertTrue(InstructionsText.fits(String(repeating: "a", count: 1024)))
        XCTAssertFalse(InstructionsText.fits(String(repeating: "é", count: 513)))
        XCTAssertTrue(InstructionsText.planMemoryDetail.contains("last 5 requests"))
    }

    func testNotesAndAppChoices() {
        let rows = AppNotesList.rows(["com.b": "two", "com.a": "one", "com.z": ""], name: { $0 == "com.b" ? "Alpha" : nil })
        XCTAssertEqual(rows.map(\.bundleId), ["com.b", "com.a"])
        XCTAssertEqual(rows.first?.name, "Alpha")
        let running = [NoteableApp(bundleId: "com.c", name: "Zed"), NoteableApp(bundleId: "com.a", name: "A"),
                       NoteableApp(bundleId: "com.c", name: "Zed"), NoteableApp(bundleId: "own", name: "Reflex"),
                       NoteableApp(bundleId: "com.d", name: "Delta")]
        XCTAssertEqual(AppNotesList.choices(running: running, own: "own", noted: ["com.a"]).map(\.bundleId), ["com.d", "com.c"])
    }
}

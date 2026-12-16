import XCTest
@testable import ReflexProtocol

final class DecodeTests: XCTestCase {
    // Lines exactly as the engine writes them (see the Rust protocol tests).
    func testHello() throws {
        let line = #"{"type":"hello","protocol":1,"version":"0.1.0","mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500},"notes":["speech is off"]}"#
        guard case .hello(let h) = try EngineMessage.decode(line) else { return XCTFail() }
        XCTAssertEqual(h.protocolVersion, supportedProtocol)
        XCTAssertEqual(h.mode, .dryRun)
        XCTAssertEqual(h.talkKey, TalkKey(name: "right_option", keycode: 61))
        XCTAssertEqual(h.overlay.lingerMs, 2500)
        XCTAssertNil(h.spend)
        XCTAssertEqual(h.notes, ["speech is off"])
    }

    func testHelloCommandKeyIsOptional() throws {
        let without = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500}}"#
        guard case .hello(let a) = try EngineMessage.decode(without) else { return XCTFail() }
        XCTAssertNil(a.commandKey)
        let with = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"command_key":{"name":"option+space","keycode":49,"modifiers":["option"]},"overlay":{"position":"top","linger_ms":2500}}"#
        guard case .hello(let b) = try EngineMessage.decode(with) else { return XCTFail() }
        XCTAssertEqual(b.commandKey, CommandKey(name: "option+space", keycode: 49, modifiers: ["option"]))
        // A malformed command_key does not lose the hello.
        let bad = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"command_key":"option+space","overlay":{"position":"top","linger_ms":2500}}"#
        guard case .hello(let c) = try EngineMessage.decode(bad) else { return XCTFail() }
        XCTAssertNil(c.commandKey)
    }

    func testSpeechStatus() throws {
        let hello = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500},"speech":{"state":"unavailable","line":"Speech: off (no speech helper); typing works"}}"#
        guard case .hello(let h) = try EngineMessage.decode(hello) else { return XCTFail() }
        XCTAssertEqual(h.speech, SpeechInfo(state: .unavailable, line: "Speech: off (no speech helper); typing works"))
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"speech","state":"ready","line":"speech ready (models loaded in 900 ms)"}"#),
            .speech(SpeechInfo(state: .ready, line: "speech ready (models loaded in 900 ms)")))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"speech","state":"sleepy","line":"x"}"#))
        // A status line still needs an engine state.
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"status","state":"ready","line":"x"}"#))
    }

    func testEnginePermissions() throws {
        let hello = #"{"type":"hello","protocol":1,"mode":"dry_run","talk_key":{"name":"right_option","keycode":61},"overlay":{"position":"top","linger_ms":2500},"permissions":{"accessibility":true,"input_monitoring":false}}"#
        guard case .hello(let h) = try EngineMessage.decode(hello) else { return XCTFail() }
        XCTAssertEqual(h.permissions, EnginePermissions(accessibility: true, inputMonitoring: false))
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"permissions","permissions":{"accessibility":false,"input_monitoring":true}}"#),
            .permissions(EnginePermissions(accessibility: false, inputMonitoring: true)))
        XCTAssertEqual(ShellMessage.checkPermissions.encoded(), #"{"type":"check_permissions"}"#)
    }

    func testStatusAndLines() throws {
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"status","state":"done","line":"Done in 12 ms","ms":12,"dry_run":false}"#),
            .status(state: .done, line: "Done in 12 ms", ms: 12, dryRun: false, reason: nil))
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"status","state":"failed","line":"Failed: no match","dry_run":false,"reason":"no match"}"#),
            .status(state: .failed, line: "Failed: no match", ms: nil, dryRun: false, reason: "no match"))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"intended","text":"Open Notes"}"#), .intended("Open Notes"))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"mode","mode":"real"}"#), .mode(.real))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"bye"}"#), .bye)
    }

    func testConfirm() throws {
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"confirm","id":3,"description":"Send hello","reasons":["word:send"],"countdown_ms":8000}"#),
            .confirm(id: 3, description: "Send hello", reasons: ["word:send"], countdownMs: 8000))
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"confirm_closed","id":3,"confirmed":false,"reason":"timed_out"}"#),
            .confirmClosed(id: 3, confirmed: false, reason: "timed_out"))
    }

    func testCorrected() throws {
        XCTAssertEqual(
            try EngineMessage.decode(#"{"type":"corrected","text":"send hi to Maria Garcia","parts":[{"text":"send hi to "},{"text":"Maria Garcia","heard":"marie garcia"}]}"#),
            .corrected(text: "send hi to Maria Garcia", parts: [
                CorrectedPart(text: "send hi to ", heard: nil),
                CorrectedPart(text: "Maria Garcia", heard: "marie garcia"),
            ]))
        XCTAssertEqual(ShellMessage.undo.encoded(), #"{"type":"undo"}"#)
        XCTAssertEqual(ShellMessage.edit("open notes").encoded(), #"{"text":"open notes","type":"edit"}"#)
    }

    func testBadAndUnknownLines() {
        XCTAssertThrowsError(try EngineMessage.decode("not json"))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"confirm","id":3}"#))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"from_the_future","x":1}"#), .unknown("from_the_future"))
    }

    func testShellMessagesEncodeAsTheEngineExpects() {
        XCTAssertEqual(ShellMessage.talkDown.encoded(), #"{"type":"talk_down"}"#)
        XCTAssertEqual(ShellMessage.confirm(id: 3, yes: false).encoded(), #"{"id":3,"type":"confirm","yes":false}"#)
        XCTAssertEqual(ShellMessage.confirmShown(id: 3, fully: true).encoded(),
                       #"{"fully":true,"id":3,"type":"confirm_shown"}"#)
        XCTAssertEqual(ShellMessage.setMode(.real).encoded(), #"{"mode":"real","type":"set_mode"}"#)
        XCTAssertEqual(ShellMessage.hello.encoded(), #"{"protocol":1,"type":"hello"}"#)
        XCTAssertEqual(ShellMessage.typed("open notes").encoded(), #"{"text":"open notes","type":"typed"}"#)
    }

    // The settings contract the engine implements (see the report).
    func testSettingsMessage() throws {
        let line = #"{"type":"settings","settings":{"keep_audio":true,"log_text":false,"menus_enabled":true,"fallback_enabled":false,"confirm_countdown_ms":15000,"recordings":12,"spend_today_usd":0.04,"spend_month_usd":1.2}}"#
        XCTAssertEqual(try EngineMessage.decode(line), .settings(EngineSettings(
            keepAudio: true, logText: false, menusEnabled: true, fallbackEnabled: false,
            confirmCountdownMs: 15000, recordings: 12, spendTodayUsd: 0.04, spendMonthUsd: 1.2)))
        // Numbers as decimals; information fields may be absent.
        let lean = #"{"type":"settings","settings":{"keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":true,"confirm_countdown_ms":8000.0}}"#
        guard case .settings(let s) = try EngineMessage.decode(lean) else { return XCTFail() }
        XCTAssertEqual(s.confirmCountdownMs, 8000)
        XCTAssertNil(s.recordings)
        XCTAssertNil(s.spendTodayUsd)
        // A settable field missing or of the wrong type: not a settings message.
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"settings","settings":{"keep_audio":true}}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"settings","settings":{"keep_audio":"yes","log_text":false,"menus_enabled":true,"fallback_enabled":false,"confirm_countdown_ms":1}}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"settings"}"#))
        // A malformed information field does not lose the message.
        let odd = #"{"type":"settings","settings":{"keep_audio":true,"log_text":true,"menus_enabled":true,"fallback_enabled":true,"confirm_countdown_ms":3000,"recordings":"many","spend_today_usd":null}}"#
        guard case .settings(let o) = try EngineMessage.decode(odd) else { return XCTFail() }
        XCTAssertNil(o.recordings)
        XCTAssertNil(o.spendTodayUsd)
    }

    func testSettingsRequests() {
        XCTAssertEqual(ShellMessage.getSettings.encoded(), #"{"type":"get_settings"}"#)
        XCTAssertEqual(ShellMessage.setSetting(.keepAudio(true)).encoded(),
                       #"{"key":"keep_audio","type":"set_setting","value":true}"#)
        XCTAssertEqual(ShellMessage.setSetting(.logText(false)).encoded(),
                       #"{"key":"log_text","type":"set_setting","value":false}"#)
        XCTAssertEqual(ShellMessage.setSetting(.menusEnabled(true)).encoded(),
                       #"{"key":"menus_enabled","type":"set_setting","value":true}"#)
        XCTAssertEqual(ShellMessage.setSetting(.fallbackEnabled(false)).encoded(),
                       #"{"key":"fallback_enabled","type":"set_setting","value":false}"#)
        XCTAssertEqual(ShellMessage.setSetting(.confirmCountdownMs(20000)).encoded(),
                       #"{"key":"confirm_countdown_ms","type":"set_setting","value":20000}"#)
    }

    func testAppActivatedEncodesSortedKeys() {
        XCTAssertEqual(ShellMessage.appActivated(bundleId: "com.apple.Safari", pid: 412).encoded(),
                       #"{"bundle_id":"com.apple.Safari","pid":412,"type":"app_activated"}"#)
    }

    func testAppActivationSkipsMissingEmptyAndOwn() {
        let own: Int32 = 99
        XCTAssertEqual(ShellMessage.appActivation(bundleId: "com.apple.Notes", pid: 7, ownPid: own, ownBundleId: "dev.reflex.app"),
                       .appActivated(bundleId: "com.apple.Notes", pid: 7))
        XCTAssertNil(ShellMessage.appActivation(bundleId: nil, pid: 7, ownPid: own, ownBundleId: "dev.reflex.app"))
        XCTAssertNil(ShellMessage.appActivation(bundleId: "", pid: 7, ownPid: own, ownBundleId: "dev.reflex.app"))
        XCTAssertNil(ShellMessage.appActivation(bundleId: "com.apple.Notes", pid: own, ownPid: own, ownBundleId: nil))
        XCTAssertNil(ShellMessage.appActivation(bundleId: "dev.reflex.app", pid: 8, ownPid: own, ownBundleId: "dev.reflex.app"))
        // A shell without a bundle id (a development build) still sends others.
        XCTAssertNotNil(ShellMessage.appActivation(bundleId: "com.apple.Notes", pid: 7, ownPid: own, ownBundleId: ""))
    }

    func testAppActivatedErrorFromOlderEngine() {
        XCTAssertTrue(ShellMessage.isAppActivatedError("bad message: unknown variant `app_activated`, expected one of `hello`"))
        XCTAssertFalse(ShellMessage.isAppActivatedError("bad message: unknown variant `get_settings`"))
        XCTAssertFalse(ShellMessage.isAppActivatedError("no confirm is open"))
    }
}

final class ShowCursorSettingTests: XCTestCase {
    func testShowCursorIsSentAsABoolSetting() {
        XCTAssertEqual(ShellMessage.setSetting(.showCursor(false)).encoded(),
                       #"{"key":"show_cursor","type":"set_setting","value":false}"#)
        XCTAssertEqual(SettingChange.showCursor(true).key, "show_cursor")
    }

    func testShowCursorIsReadWhenTheEngineSaysIt() throws {
        let line = #"{"type":"settings","settings":{"keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":true,"confirm_countdown_ms":15000,"show_cursor":false}}"#
        guard case .settings(let s) = try EngineMessage.decode(line) else { return XCTFail() }
        XCTAssertEqual(s.showCursor, false)
        XCTAssertEqual(s.applying(.showCursor(true)).showCursor, true)
        // An older engine that does not say: nil, still a settings message.
        let old = #"{"type":"settings","settings":{"keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":true,"confirm_countdown_ms":15000}}"#
        guard case .settings(let o) = try EngineMessage.decode(old) else { return XCTFail() }
        XCTAssertNil(o.showCursor)
    }
}

final class AutomationMessageTests: XCTestCase {
    func testAutomationAnswerDecodes() throws {
        let line = #"{"type":"automation","targets":[{"bundle_id":"com.apple.systemevents","name":"System Events","state":"granted"},{"bundle_id":"com.apple.finder","name":"Finder","state":"not_asked"}]}"#
        XCTAssertEqual(try EngineMessage.decode(line), .automation([
            AutomationTarget(bundleId: "com.apple.systemevents", name: "System Events", state: .granted),
            AutomationTarget(bundleId: "com.apple.finder", name: "Finder", state: .notAsked),
        ]))
        let other = #"{"type":"automation","targets":[{"bundle_id":"a","name":"A","state":"denied"},{"bundle_id":"b","name":"B","state":"unknown"}]}"#
        guard case .automation(let ts) = try EngineMessage.decode(other) else { return XCTFail() }
        XCTAssertEqual(ts.map(\.state), [.denied, .unknown])
    }

    func testOddTargetsAreLenient() throws {
        // A state a newer engine adds: unknown. A target without a bundle
        // id: left out. No name: the bundle id.
        let line = #"{"type":"automation","targets":[{"bundle_id":"a","name":"A","state":"restricted"},{"name":"B","state":"granted"},{"bundle_id":"c","state":"granted"}]}"#
        guard case .automation(let ts) = try EngineMessage.decode(line) else { return XCTFail() }
        XCTAssertEqual(ts, [AutomationTarget(bundleId: "a", name: "A", state: .unknown),
                            AutomationTarget(bundleId: "c", name: "c", state: .granted)])
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"automation","targets":[]}"#), .automation([]))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"automation"}"#))
    }

    func testShellSendsCheckAndRequest() {
        XCTAssertEqual(ShellMessage.checkAutomation.encoded(), #"{"type":"check_automation"}"#)
        XCTAssertEqual(ShellMessage.requestAutomation(bundleId: "com.apple.finder").encoded(),
                       #"{"bundle_id":"com.apple.finder","type":"request_automation"}"#)
        XCTAssertTrue(ShellMessage.isAutomationError("unknown message type: request_automation"))
        // A request refused for lack of consent is a pill line, not this.
        XCTAssertFalse(ShellMessage.isAutomationError(
            "Reflex needs permission to control System Events. System Settings > Privacy & Security > Automation"))
    }
}

final class ReplyMessageTests: XCTestCase {
    func testReplyDecodesIdTextAndSpeak() throws {
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"reply","id":7,"text":"It is 14:05.","speak":true}"#),
                       .reply(Reply(id: 7, text: "It is 14:05.", speak: true)))
        // An older engine sends only text: no id, not spoken.
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"reply","text":"Hi"}"#), .reply(Reply(id: nil, text: "Hi", speak: false)))
        // A speak that is not a boolean is not spoken, and loses nothing.
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"reply","id":1,"text":"Hi","speak":"yes"}"#),
                       .reply(Reply(id: 1, text: "Hi", speak: false)))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"reply","id":1,"speak":true}"#))
    }

    func testSpeakingIsSentAsOnOff() {
        XCTAssertEqual(ShellMessage.speaking(on: true).encoded(), #"{"on":true,"type":"speaking"}"#)
        XCTAssertEqual(ShellMessage.speaking(on: false).encoded(), #"{"on":false,"type":"speaking"}"#)
    }
}

final class AnnotateMessageTests: XCTestCase {
    func testAnnotateDecodes() throws {
        let line = #"{"type":"annotate","x":100,"y":200.5,"w":80,"h":24,"label":"Send","step":1,"total":3}"#
        XCTAssertEqual(try EngineMessage.decode(line),
                       .annotate(Annotation(x: 100, y: 200.5, w: 80, h: 24, label: "Send", step: 1, total: 3)))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"annotate_clear"}"#), .annotateClear)
        // A menu command: its path only, never a position.
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"annotate_menu","path":["View","Week"],"step":1,"total":3}"#),
                       .annotateMenu(MenuAnnotation(path: ["View", "Week"], step: 1, total: 3)))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"annotate_menu","path":[" Zoom In "]}"#),
                       .annotateMenu(MenuAnnotation(path: ["Zoom In"], step: nil, total: nil)))
        XCTAssertEqual(try EngineMessage.decode(#"{"type":"annotate_menu","path":["View"],"step":4,"total":3}"#),
                       .annotateMenu(MenuAnnotation(path: ["View"], step: nil, total: nil)))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"annotate_menu","path":[]}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"annotate_menu"}"#))
    }

    func testAnnotateIsTolerant() throws {
        // No label, no step: still shown.
        guard case .annotate(let a) = try EngineMessage.decode(#"{"type":"annotate","x":1,"y":2,"w":3,"h":4}"#)
        else { return XCTFail() }
        XCTAssertNil(a.label)
        XCTAssertNil(a.step)
        XCTAssertNil(a.total)
        // A step that does not add up is left out, the element still shown.
        for odd in [#""step":4,"total":3"#, #""step":0,"total":3"#, #""step":"1","total":3"#, #""step":1,"total":0"#,
                    #""step":1,"total":"three""#] {
            guard case .annotate(let b) = try EngineMessage.decode(#"{"type":"annotate","x":1,"y":2,"w":3,"h":4,"# + odd + "}")
            else { return XCTFail(odd) }
            XCTAssertNil(b.step, odd)
            XCTAssertNil(b.total, odd)
        }
        // The frame is needed, finite and not negative.
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"annotate","x":1,"y":2,"w":3}"#))
        XCTAssertThrowsError(try EngineMessage.decode(#"{"type":"annotate","x":1,"y":2,"w":-3,"h":4}"#))
    }
}

final class SpeedSettingTests: XCTestCase {
    func testSpeedAndBackgroundAreSent() {
        XCTAssertEqual(ShellMessage.setSetting(.speedMode(.deliberate)).encoded(),
                       #"{"key":"speed_mode","type":"set_setting","value":"deliberate"}"#)
        XCTAssertEqual(ShellMessage.setSetting(.speedMode(.balanced)).encoded(),
                       #"{"key":"speed_mode","type":"set_setting","value":"balanced"}"#)
        XCTAssertEqual(ShellMessage.setSetting(.speedMode(.fast)).encoded(),
                       #"{"key":"speed_mode","type":"set_setting","value":"fast"}"#)
        XCTAssertEqual(ShellMessage.setSetting(.backgroundMode(true)).encoded(),
                       #"{"key":"background_mode","type":"set_setting","value":true}"#)
    }

    func testSpeedAndBackgroundAreReadBack() throws {
        let base = #""keep_audio":true,"log_text":true,"menus_enabled":true,"fallback_enabled":true,"confirm_countdown_ms":3000"#
        guard case .settings(let s) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base
            + #","speed_mode":"fast","background_mode":true}}"#) else { return XCTFail() }
        XCTAssertEqual(s.speedMode, .fast)
        XCTAssertEqual(s.backgroundMode, true)
        // Absent, or a mode this shell does not know: nil, nothing lost.
        guard case .settings(let o) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base
            + #","speed_mode":"turbo","background_mode":"sometimes"}}"#) else { return XCTFail() }
        XCTAssertNil(o.speedMode)
        XCTAssertNil(o.backgroundMode)
        XCTAssertEqual(o.applying(.speedMode(.deliberate)).speedMode, .deliberate)
        XCTAssertEqual(o.applying(.backgroundMode(false)).backgroundMode, false)
    }
}

final class LearnAndTier2SettingTests: XCTestCase {
    func testSentAsBooleans() {
        XCTAssertEqual(ShellMessage.setSetting(.learnEnabled(true)).encoded(),
                       #"{"key":"learn_enabled","type":"set_setting","value":true}"#)
        XCTAssertEqual(ShellMessage.setSetting(.tier2Enabled(false)).encoded(),
                       #"{"key":"tier2_enabled","type":"set_setting","value":false}"#)
    }

    func testReadBackAndAbsentUntilTheEngineSays() throws {
        let base = #""keep_audio":true,"log_text":true,"menus_enabled":true,"fallback_enabled":true,"confirm_countdown_ms":3000"#
        guard case .settings(let s) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base
            + #","learn_enabled":true,"tier2_enabled":false}}"#) else { return XCTFail() }
        XCTAssertEqual(s.learnEnabled, true)
        XCTAssertEqual(s.tier2Enabled, false)
        guard case .settings(let o) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + "}}")
        else { return XCTFail() }
        // Nil: the row stays disabled.
        XCTAssertNil(o.learnEnabled)
        XCTAssertNil(o.tier2Enabled)
        XCTAssertEqual(o.applying(.tier2Enabled(true)).tier2Enabled, true)
    }

    func testShowMeAndSoundMatchSettings() throws {
        XCTAssertEqual(ShellMessage.setSetting(.showMe(true)).encoded(),
                       #"{"key":"show_me","type":"set_setting","value":true}"#)
        XCTAssertEqual(ShellMessage.setSetting(.soundMatchEnabled(false)).encoded(),
                       #"{"key":"sound_match_enabled","type":"set_setting","value":false}"#)
        let base = #""keep_audio":true,"log_text":true,"menus_enabled":true,"fallback_enabled":true,"confirm_countdown_ms":3000"#
        guard case .settings(let s) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base
            + #","show_me":true,"sound_match_enabled":false}}"#) else { return XCTFail() }
        XCTAssertEqual(s.showMe, true)
        XCTAssertEqual(s.soundMatchEnabled, false)
        guard case .settings(let o) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + "}}")
        else { return XCTFail() }
        XCTAssertNil(o.showMe)
        XCTAssertNil(o.soundMatchEnabled)
        XCTAssertEqual(o.applying(.soundMatchEnabled(true)).soundMatchEnabled, true)
    }

    func testActEarlySetting() throws {
        XCTAssertEqual(ShellMessage.setSetting(.actEarly(true)).encoded(),
                       #"{"key":"act_early","type":"set_setting","value":true}"#)
        let base = #""keep_audio":true,"log_text":true,"menus_enabled":true,"fallback_enabled":true,"confirm_countdown_ms":3000"#
        guard case .settings(let s) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base
            + #","act_early":false}}"#) else { return XCTFail() }
        XCTAssertEqual(s.actEarly, false)
        guard case .settings(let o) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + "}}")
        else { return XCTFail() }
        XCTAssertNil(o.actEarly)
        XCTAssertEqual(o.applying(.actEarly(true)).actEarly, true)
    }
}

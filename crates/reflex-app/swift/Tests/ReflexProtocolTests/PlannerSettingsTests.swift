import XCTest
@testable import ReflexProtocol

final class PlannerSettingsTests: XCTestCase {
    private let base = #""keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":true,"confirm_countdown_ms":15000"#

    func testPlannerAndInstructionsDecode() throws {
        let line = #"{"type":"settings","settings":{"# + base + #","instructions":"Be brief.","app_notes":{"com.apple.Notes":"Work folder"},"plan_memory":false,"fallback_provider":"openai_compatible","openai":{"label":"lm-studio","base_url":"http://localhost:1234/v1","model":"m","output":"tools","input_usd_per_mtok":null,"output_usd_per_mtok":2.5,"local":true,"key_account":"openai-compatible.lm-studio","built_in":true}}}"#
        guard case .settings(let s) = try EngineMessage.decode(line) else { return XCTFail() }
        XCTAssertEqual(s.instructions, "Be brief.")
        XCTAssertEqual(s.appNotes, ["com.apple.Notes": "Work folder"])
        XCTAssertEqual(s.planMemory, false)
        XCTAssertEqual(s.fallbackProvider, .openaiCompatible)
        XCTAssertEqual(s.openai, OpenAIServer(label: "lm-studio", baseURL: "http://localhost:1234/v1", model: "m",
                                              output: .tools, inputUsdPerMtok: nil, outputUsdPerMtok: 2.5, local: true,
                                              keyAccount: "openai-compatible.lm-studio", builtIn: true))
    }

    func testOlderOrOddValuesReadAsAbsent() throws {
        guard case .settings(let old) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + "}}") else { return XCTFail() }
        XCTAssertNil(old.instructions)
        XCTAssertNil(old.fallbackProvider)
        XCTAssertNil(old.openai)
        guard case .settings(let odd) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + #","fallback_provider":"gemini","app_notes":[1]}}"#)
        else { return XCTFail() }
        XCTAssertNil(odd.fallbackProvider)
        XCTAssertNil(odd.appNotes)
    }

    func testEncodings() {
        func e(_ c: SettingChange) -> String { ShellMessage.setSetting(c).encoded() }
        XCTAssertEqual(e(.fallbackProvider(.openaiCompatible)), #"{"key":"fallback_provider","type":"set_setting","value":"openai_compatible"}"#)
        XCTAssertEqual(e(.fallbackProvider(.none)), #"{"key":"fallback_provider","type":"set_setting","value":"none"}"#)
        XCTAssertEqual(e(.openaiLabel("lm")), #"{"key":"openai_label","type":"set_setting","value":"lm"}"#)
        XCTAssertEqual(e(.openaiBaseURL("http://localhost:1234/v1")),
                       #"{"key":"openai_base_url","type":"set_setting","value":"http://localhost:1234/v1"}"#)
        XCTAssertEqual(e(.openaiModel("m")), #"{"key":"openai_model","type":"set_setting","value":"m"}"#)
        XCTAssertEqual(e(.openaiOutput(.tools)), #"{"key":"openai_output","type":"set_setting","value":"tools"}"#)
        XCTAssertEqual(e(.openaiInputPrice(0.5)), #"{"key":"openai_input_usd_per_mtok","type":"set_setting","value":0.5}"#)
        XCTAssertEqual(e(.openaiOutputPrice(nil)), #"{"key":"openai_output_usd_per_mtok","type":"set_setting","value":null}"#)
        XCTAssertEqual(e(.instructions("Be \"brief\".")), #"{"key":"instructions","type":"set_setting","value":"Be \"brief\"."}"#)
        XCTAssertEqual(e(.appNote(bundleId: "com.apple.Notes", text: "Work")),
                       #"{"key":"app_note","type":"set_setting","value":{"bundle_id":"com.apple.Notes","text":"Work"}}"#)
        XCTAssertEqual(e(.planMemory(true)), #"{"key":"plan_memory","type":"set_setting","value":true}"#)
    }

    func testApplyingChanges() {
        var s = EngineSettings(keepAudio: false, logText: true, menusEnabled: false, fallbackEnabled: true, confirmCountdownMs: 8000,
                               appNotes: ["a": "x"],
                               openai: OpenAIServer(label: "l", baseURL: "u", model: "m", local: true, keyAccount: "k"))
        s = s.applying(.appNote(bundleId: "b", text: "y")).applying(.appNote(bundleId: "a", text: ""))
        XCTAssertEqual(s.appNotes, ["b": "y"])
        s = s.applying(.openaiModel("m2")).applying(.openaiInputPrice(3))
        XCTAssertEqual(s.openai?.model, "m2")
        XCTAssertEqual(s.openai?.inputUsdPerMtok, 3)
        XCTAssertEqual(s.applying(.fallbackProvider(.anthropic)).fallbackProvider, .anthropic)
    }
}

final class AutoRunOcrPreferencesTests: XCTestCase {
    private let base = #""keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":true,"confirm_countdown_ms":15000"#

    func testDecodedWhenPresentAbsentOtherwise() throws {
        guard case .settings(let s) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + #","pick_auto_run":true,"ocr_locate":false,"preferences":{"nicknames":{"cal":"com.apple.iCal"},"defaults":{"browser":"com.apple.Safari"},"notes":["prefer keyboard shortcuts"]}}}"#)
        else { return XCTFail() }
        XCTAssertEqual(s.pickAutoRun, true)
        XCTAssertEqual(s.ocrLocate, false)
        XCTAssertEqual(s.preferences, RememberedPreferences(nicknames: ["cal": "com.apple.iCal"],
                                                            defaults: ["browser": "com.apple.Safari"],
                                                            notes: ["prefer keyboard shortcuts"]))
        // A part missing or malformed is empty; the rest still reads.
        guard case .settings(let part) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + #","preferences":{"notes":["x"],"defaults":7}}}"#)
        else { return XCTFail() }
        XCTAssertEqual(part.preferences, RememberedPreferences(notes: ["x"]))
        guard case .settings(let old) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + #","preferences":"x"}}"#)
        else { return XCTFail() }
        XCTAssertNil(old.pickAutoRun)
        XCTAssertNil(old.ocrLocate)
        XCTAssertNil(old.preferences)
    }

    func testEncoded() {
        XCTAssertEqual(ShellMessage.setSetting(.pickAutoRun(false)).encoded(),
                       #"{"key":"pick_auto_run","type":"set_setting","value":false}"#)
        XCTAssertEqual(ShellMessage.setSetting(.ocrLocate(true)).encoded(),
                       #"{"key":"ocr_locate","type":"set_setting","value":true}"#)
        XCTAssertEqual(SettingChange.ocrLocate(true).key, "ocr_locate")
    }
}

import XCTest
@testable import ReflexProtocol

final class ReplayMessageTests: XCTestCase {
    func testReplayEncodesTheRequestIdAsAString() {
        XCTAssertEqual(ShellMessage.replay(requestId: "r-42").encoded(), #"{"id":"r-42","type":"replay"}"#)
        // Quotes and slashes are escaped as JSON, slashes left plain.
        XCTAssertEqual(ShellMessage.replay(requestId: #"a"b/c"#).encoded(), #"{"id":"a\"b/c","type":"replay"}"#)
    }

    func testOlderEngineRefusingReplayIsRecognised() {
        XCTAssertTrue(ShellMessage.isReplayError("bad message: unknown variant `replay`, expected one of `hello`"))
        XCTAssertFalse(ShellMessage.isReplayError("no confirm is open"))
    }
}

final class MicDeviceSettingTests: XCTestCase {
    func testMicDeviceIsSentAsAString() {
        XCTAssertEqual(ShellMessage.setSetting(.micDevice("AppleUSBAudioEngine:1")).encoded(),
                       #"{"key":"mic_device","type":"set_setting","value":"AppleUSBAudioEngine:1"}"#)
        XCTAssertEqual(ShellMessage.setSetting(.micDevice("")).encoded(),
                       #"{"key":"mic_device","type":"set_setting","value":""}"#)
        XCTAssertEqual(SettingChange.micDevice("x").key, "mic_device")
    }

    func testMicDeviceIsReadWhenTheEngineSaysIt() throws {
        let base = #""keep_audio":false,"log_text":true,"menus_enabled":false,"fallback_enabled":true,"confirm_countdown_ms":15000"#
        guard case .settings(let s) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + #","mic_device":"usb-1"}}"#)
        else { return XCTFail() }
        XCTAssertEqual(s.micDevice, "usb-1")
        XCTAssertEqual(s.applying(.micDevice("")).micDevice, "")
        guard case .settings(let old) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + "}}")
        else { return XCTFail() }
        XCTAssertNil(old.micDevice)
        // A wrong type is left out, not an error.
        guard case .settings(let odd) = try EngineMessage.decode(#"{"type":"settings","settings":{"# + base + #","mic_device":3}}"#)
        else { return XCTFail() }
        XCTAssertNil(odd.micDevice)
    }
}

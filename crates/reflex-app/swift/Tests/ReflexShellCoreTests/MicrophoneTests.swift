import XCTest
@testable import ReflexShellCore

private struct FakeDevice: AudioInputDevice {
    let uniqueID: String
    let localizedName: String
}

private struct FakeSource: AudioInputSource {
    let devices: [FakeDevice]
    func inputDevices() -> [any AudioInputDevice] { devices }
}

final class MicrophoneTests: XCTestCase {
    private let source = FakeSource(devices: [
        FakeDevice(uniqueID: "usb-1", localizedName: "USB Microphone"),
        FakeDevice(uniqueID: "built-in", localizedName: "Built-in Microphone"),
        FakeDevice(uniqueID: "usb-2", localizedName: "USB Microphone"),
        FakeDevice(uniqueID: "built-in", localizedName: "Built-in Microphone"),
        FakeDevice(uniqueID: "", localizedName: "No id"),
        FakeDevice(uniqueID: "blank", localizedName: "  "),
    ])

    func testSystemDefaultFirstThenDevicesByNameOnce() {
        let items = MicMenu.choices(devices: source.inputDevices(), selected: "")
        XCTAssertEqual(items.map(\.id), ["", "built-in", "blank", "usb-1", "usb-2"])
        XCTAssertEqual(items.map(\.title),
                       ["System default", "Built-in Microphone", "Microphone", "USB Microphone", "USB Microphone (2)"])
        XCTAssertTrue(items.allSatisfy(\.available))
    }

    func testNoDevicesStillOffersTheSystemDefault() {
        XCTAssertEqual(MicMenu.choices(devices: [], selected: nil), [MicChoice(id: "", title: "System default")])
    }

    func testAChosenDeviceThatIsGoneStaysShownLast() {
        let items = MicMenu.choices(devices: source.inputDevices(), selected: "unplugged")
        XCTAssertEqual(items.last, MicChoice(id: "unplugged", title: MicMenu.unavailableTitle, available: false))
        // A connected choice is not repeated.
        XCTAssertEqual(MicMenu.choices(devices: source.inputDevices(), selected: "usb-2").filter { $0.id == "usb-2" }.count, 1)
    }

    func testShownChoicePrefersTheEngine() {
        XCTAssertEqual(MicMenu.shown(engine: "usb-1", remembered: "built-in"), "usb-1")
        XCTAssertEqual(MicMenu.shown(engine: "", remembered: "built-in"), "")
        XCTAssertEqual(MicMenu.shown(engine: nil, remembered: "built-in"), "built-in")
        XCTAssertEqual(MicMenu.shown(engine: nil, remembered: nil), "")
    }
}

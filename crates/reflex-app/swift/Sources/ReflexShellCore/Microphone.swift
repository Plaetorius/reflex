// The Settings window's "Microphone" popup, without AVFoundation: the list
// of input devices turned into the popup's items, and which one shows. The
// shell lists devices with AVCaptureDevice.DiscoverySession (listing opens
// no microphone) and sends the choice as `set_setting` `mic_device`: the
// device's unique id, "" for the system default. The engine owns the
// value; the last choice is also kept on this Mac so the popup still shows
// it with an engine that does not report it.

import Foundation

/// One audio input device, as the popup needs it. AVCaptureDevice has both.
public protocol AudioInputDevice {
    var uniqueID: String { get }
    var localizedName: String { get }
}

/// Lists the audio input devices (the shell's lists AVCaptureDevice; tests
/// use fakes).
public protocol AudioInputSource {
    func inputDevices() -> [any AudioInputDevice]
}

/// One item in the popup.
public struct MicChoice: Equatable, Sendable, Identifiable {
    /// The `mic_device` value: "" for the system default.
    public let id: String
    public let title: String
    /// False for a chosen device that is not connected now.
    public let available: Bool

    public init(id: String, title: String, available: Bool = true) {
        self.id = id
        self.title = title
        self.available = available
    }
}

public enum MicMenu {
    public static let systemDefaultTitle = "System default"
    /// For a chosen device that is not connected now.
    public static let unavailableTitle = "Microphone not connected"
    /// Where the last choice is kept on this Mac.
    public static let defaultsKey = "reflex.micDevice"

    /// Under "Microphone".
    public static let detail = "The microphone Reflex listens with. System default follows the Mac's choice."

    /// The popup's items: "System default" first, then each device once
    /// (by unique id; none without an id), by name. Two devices with the
    /// same name get " (2)", " (3)". A chosen device that is not in the
    /// list is kept, last, marked not connected, so the choice still shows.
    public static func choices(devices: [any AudioInputDevice], selected: String?) -> [MicChoice] {
        var seen = Set<String>()
        var listed: [(id: String, name: String)] = []
        for d in devices {
            let id = d.uniqueID
            guard !id.isEmpty, !seen.contains(id) else { continue }
            seen.insert(id)
            let name = d.localizedName.trimmingCharacters(in: .whitespacesAndNewlines)
            listed.append((id, name.isEmpty ? "Microphone" : name))
        }
        listed.sort {
            let c = $0.name.localizedStandardCompare($1.name)
            return c == .orderedSame ? $0.id < $1.id : c == .orderedAscending
        }
        var counts: [String: Int] = [:]
        var items = [MicChoice(id: "", title: systemDefaultTitle)]
        for d in listed {
            counts[d.name, default: 0] += 1
            let n = counts[d.name]!
            items.append(MicChoice(id: d.id, title: n == 1 ? d.name : "\(d.name) (\(n))"))
        }
        if let selected, !selected.isEmpty, !seen.contains(selected) {
            items.append(MicChoice(id: selected, title: unavailableTitle, available: false))
        }
        return items
    }

    /// The choice the popup shows: the engine's when it reports one, else
    /// the one kept on this Mac, else the system default.
    public static func shown(engine: String?, remembered: String?) -> String {
        engine ?? remembered ?? ""
    }
}

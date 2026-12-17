// The audio input devices for Settings' "Microphone" popup, listed with
// AVCaptureDevice.DiscoverySession. Listing opens no microphone and asks for
// no permission. The popup's items are MicMenu's (ReflexShellCore).

import AVFoundation
import ReflexShellCore

extension AVCaptureDevice: AudioInputDevice {}

struct SystemMicrophones: AudioInputSource {
    func inputDevices() -> [any AudioInputDevice] {
        AVCaptureDevice.DiscoverySession(deviceTypes: [.microphone, .external], mediaType: .audio,
                                         position: .unspecified).devices
    }
}

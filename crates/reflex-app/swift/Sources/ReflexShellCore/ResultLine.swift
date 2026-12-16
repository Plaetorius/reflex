// How a finished request reads in the pill and the overlay. Wording only:
// the engine decides what happened; this says it so dry run cannot be
// mistaken for a refusal.

import ReflexProtocol

public enum ResultLine {
    public static let turnOn = "Turn on Real input in the menu to act."

    /// The line for a status message. A `done` in dry run says plainly that
    /// nothing was sent and what would have happened (`intended`, the
    /// engine's intended outcome for this request, when it sent one).
    /// Everything else is the engine's own line.
    /// A failure caused by a missing permission reads as the guidance to
    /// grant it, not as the engine's raw refusal.
    /// `guidance` (PermissionCenter.requestGuidance) replaces any failure
    /// while Accessibility is missing.
    public static func status(_ state: EngineState, line: String, dryRun: Bool, intended: String?,
                              reason: String? = nil, guidance: String? = nil) -> String {
        if state == .failed, let guidance { return guidance }
        if state == .failed, let p = Permission.missing(inFailure: reason ?? line) { return p.message }
        guard state == .done, dryRun else { return line }
        if let intended, !intended.isEmpty {
            return "Dry run: would \(lowerFirst(intended)). \(turnOn)"
        }
        return "Dry run: nothing was sent. \(turnOn)"
    }

    /// The mode badge on the pill.
    public static func badge(_ mode: Mode) -> String {
        mode == .real ? "REAL" : "DRY"
    }

    /// "Open Obsidian" -> "open Obsidian". Only the first letter, so names
    /// keep their capitals.
    static func lowerFirst(_ s: String) -> String {
        guard let f = s.first else { return s }
        return f.lowercased() + s.dropFirst()
    }
}

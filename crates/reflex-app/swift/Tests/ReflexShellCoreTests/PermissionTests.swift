import XCTest
@testable import ReflexShellCore

final class FakeSystem: PermissionSystem {
    var states: [Permission: PermissionState]
    var prompts: [Permission] = []
    var opened: [Permission] = []
    init(_ s: [Permission: PermissionState]) { states = s }
    func state(_ p: Permission) -> PermissionState { states[p] ?? .notGranted }
    func prompt(_ p: Permission) { prompts.append(p) }
    func openSettings(_ p: Permission) { opened.append(p) }
}

final class PermissionTests: XCTestCase {
    func testRowsAreOnlyWhatIsUsed() {
        let c = PermissionCenter(system: FakeSystem([:]))
        XCTAssertEqual(c.rows, [.accessibility, .inputMonitoring, .microphone])
        XCTAssertEqual(Permission.accessibility.need, .required)
        XCTAssertEqual(Permission.inputMonitoring.need, .requiredForRealInput)
        XCTAssertEqual(Permission.microphone.need, .optional)
        XCTAssertTrue(Permission.inputMonitoring.settingsURL.hasSuffix("Privacy_ListenEvent"))
        XCTAssertTrue(Permission.accessibility.settingsURL.hasSuffix("Privacy_Accessibility"))
        XCTAssertTrue(Permission.microphone.settingsURL.hasSuffix("Privacy_Microphone"))
    }

    func testPromptFirstThenSettings() {
        let sys = FakeSystem([.microphone: .denied])
        let c = PermissionCenter(system: sys)
        XCTAssertEqual(c.press(.accessibility), .prompt)
        XCTAssertEqual(c.press(.accessibility), .openSettings)
        XCTAssertEqual(sys.prompts, [.accessibility])
        XCTAssertEqual(sys.opened, [.accessibility])
        // A refused microphone cannot be prompted again.
        XCTAssertEqual(c.press(.microphone), .openSettings)
        // Remembered across launches by the caller.
        let again = PermissionCenter(system: sys, prompted: c.prompted)
        XCTAssertEqual(again.action(.accessibility), .openSettings)
        XCTAssertEqual(again.action(.inputMonitoring), .prompt)
    }

    func testRequiredRelaunchAndRealInput() {
        let sys = FakeSystem([:])
        let c = PermissionCenter(system: sys)
        XCTAssertTrue(c.showAtLaunch)
        XCTAssertEqual(c.realInputBlocker, .accessibility)
        XCTAssertEqual(c.menuLine, Permission.accessibility.menuLine)
        XCTAssertNotNil(c.requestGuidance)
        sys.states[.accessibility] = .granted
        XCTAssertTrue(c.refresh())
        XCTAssertFalse(c.refresh())
        XCTAssertEqual(c.realInputBlocker, .inputMonitoring)
        XCTAssertNil(c.requestGuidance)
        XCTAssertFalse(c.allRequiredGranted)
        XCTAssertFalse(c.relaunchAdvised)
        sys.states[.inputMonitoring] = .granted
        c.refresh()
        // The microphone is optional.
        XCTAssertTrue(c.allRequiredGranted)
        XCTAssertNil(c.realInputBlocker)
        // Granted after launch: the engine needs a relaunch.
        XCTAssertTrue(c.relaunchAdvised)
        let fresh = PermissionCenter(system: sys)
        XCTAssertFalse(fresh.relaunchAdvised)
        XCTAssertFalse(fresh.showAtLaunch)
    }

    func testEngineTruthWins() {
        let sys = FakeSystem([.accessibility: .granted, .inputMonitoring: .granted])
        let c = PermissionCenter(system: sys)
        XCTAssertNil(c.realInputBlocker)
        XCTAssertTrue(c.stateLine(.accessibility).hasPrefix("Granted"))
        // The engine (its own process) says Accessibility is missing.
        c.setEngine(accessibility: false, inputMonitoring: true)
        XCTAssertTrue(c.needsRestart(.accessibility))
        XCTAssertEqual(c.stateLine(.accessibility), "Granted, restart needed (the engine does not have it yet)")
        XCTAssertEqual(c.action(.accessibility), .relaunch)
        XCTAssertEqual(c.buttonTitle(.accessibility), "Quit and reopen")
        XCTAssertTrue(c.relaunchAdvised)
        XCTAssertEqual(c.realInputBlocker, .accessibility)
        XCTAssertNotNil(c.requestGuidance)
        XCTAssertEqual(c.press(.accessibility), .relaunch)
        XCTAssertTrue(sys.prompts.isEmpty)
        c.setEngine(accessibility: true, inputMonitoring: true)
        XCTAssertEqual(c.stateLine(.accessibility), "Granted (Reflex and engine)")
        XCTAssertFalse(c.relaunchAdvised)
    }
}

final class OnboardingFlowTests: XCTestCase {
    func testFirstRunWalksAllSteps() {
        let sys = FakeSystem([:])
        let c = PermissionCenter(system: sys)
        var f = OnboardingFlow(savedStep: nil, completed: false)
        XCTAssertTrue(OnboardingFlow.showsAtLaunch(completed: false, requiredMissing: false))
        XCTAssertEqual(f.step, .welcome)
        XCTAssertFalse(f.canGoBack)
        f.next(c)
        XCTAssertEqual(f.step, .permissions)
        XCTAssertFalse(f.canContinue(c))
        f.next(c)
        XCTAssertEqual(f.step, .permissions)  // not until the required ones are granted
        sys.states = [.accessibility: .granted, .inputMonitoring: .granted]
        c.refresh()
        XCTAssertTrue(f.canContinue(c))
        f.next(c)
        // Granted during this run: reopen first.
        XCTAssertEqual(f.step, .restart)
        XCTAssertFalse(f.canContinue(c))
        XCTAssertEqual(f.resumeStepAfterRelaunch, .tryIt)
        // After the relaunch: resumes at Try it, with fresh launch states.
        let after = PermissionCenter(system: sys)
        var g = OnboardingFlow(savedStep: f.resumeStepAfterRelaunch.rawValue, completed: false)
        XCTAssertEqual(g.step, .tryIt)
        g.next(after)
        XCTAssertEqual(g.step, .done)
        XCTAssertEqual(g.continueTitle, "Finish")
        g.next(after)
        XCTAssertTrue(g.completed)
        XCTAssertFalse(OnboardingFlow.showsAtLaunch(completed: true, requiredMissing: false))
        XCTAssertTrue(OnboardingFlow.showsAtLaunch(completed: true, requiredMissing: true))
    }

    func testSkipLeavesDryRunOnly() {
        let c = PermissionCenter(system: FakeSystem([:]))
        var f = OnboardingFlow(savedStep: OnboardingStep.permissions.rawValue, completed: false)
        XCTAssertTrue(f.canSkip)
        f.skip()
        XCTAssertEqual(f.step, .tryIt)
        XCTAssertTrue(f.skippedPermissions)
        XCTAssertNotNil(c.realInputBlocker)
        f.back()
        XCTAssertEqual(f.step, .permissions)
        f.skip()
        f.next(c)
        XCTAssertEqual(f.step, .done)
    }

    func testNoRestartStepWhenGrantedBeforeLaunch() {
        let c = PermissionCenter(system: FakeSystem([.accessibility: .granted, .inputMonitoring: .granted]))
        var f = OnboardingFlow(savedStep: OnboardingStep.permissions.rawValue, completed: false)
        f.next(c)
        XCTAssertEqual(f.step, .tryIt)
    }

    func testAutomaticShowingAfterCompletionStartsAtPermissions() {
        var f = OnboardingFlow(savedStep: OnboardingStep.done.rawValue, completed: true)
        f.startForLaunch()
        XCTAssertEqual(f.step, .permissions)
        f.reopen()
        XCTAssertEqual(f.step, .welcome)
        XCTAssertEqual(OnboardingFlow(savedStep: 99, completed: false).step, .welcome)
    }
}

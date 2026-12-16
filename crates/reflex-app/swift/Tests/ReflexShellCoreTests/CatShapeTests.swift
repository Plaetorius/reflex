import XCTest
@testable import ReflexShellCore

final class CatShapeTests: XCTestCase {
    func testOneCatForThePillTheMenuBarAndTheIcon() {
        let b = CatShape.bounds
        // About 20 pt wide, ears above the head.
        XCTAssertEqual(b.width, 20, accuracy: 1.5)
        XCTAssertGreaterThan(b.maxY, CatShape.headRect.maxY + 2)
        // The eyes are inside the head.
        XCTAssertTrue(CatShape.headRect.contains(CatShape.eyes().boundingBoxOfPath))
        // Perked ears stand taller; flattened ones are lower.
        XCTAssertGreaterThan(CatShape.silhouette(earPerk: 1.15).boundingBoxOfPath.maxY, b.maxY)
        XCTAssertLessThan(CatShape.silhouette(earLeft: 40, earRight: 40).boundingBoxOfPath.maxY, b.maxY)
    }

    func testMenuBarLookStatesWithoutWords() {
        // Real input, the usual mode: a plain cat.
        XCTAssertEqual(MenuBarLook.of(dryRun: false, listening: false, engineUp: true), MenuBarLook())
        XCTAssertEqual(MenuBarLook.of(dryRun: true, listening: false, engineUp: true), MenuBarLook(outlined: true))
        XCTAssertEqual(MenuBarLook.of(dryRun: false, listening: true, engineUp: true), MenuBarLook(dot: true))
        XCTAssertEqual(MenuBarLook.of(dryRun: false, listening: true, engineUp: false), MenuBarLook(asleep: true))
        XCTAssertEqual(MenuBarLook().size, CGSize(width: 18, height: 18))
        XCTAssertEqual(MenuBarLook(dot: true).size.width, 24)
        // Words only in the tooltip, and never "REAL" shouting.
        XCTAssertEqual(MenuBarLook.toolTip(dryRun: false, listening: false, engineUp: true), "Reflex: real input")
        XCTAssertEqual(MenuBarLook.toolTip(dryRun: true, listening: true, engineUp: true),
                       "Reflex: listening, dry run (nothing is sent)")
        XCTAssertFalse(MenuBarLook.toolTip(dryRun: false, listening: false, engineUp: true).contains("REAL"))
    }

    func testMenuBarImageDrawsInsideItsSize() {
        for look in [MenuBarLook(), MenuBarLook(outlined: true, dot: true), MenuBarLook(asleep: true)] {
            let w = Int(look.size.width * 2), h = Int(look.size.height * 2)
            let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                                space: CGColorSpaceCreateDeviceRGB(),
                                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
            ctx.scaleBy(x: 2, y: 2)
            look.draw(in: ctx)
            let data = ctx.data!.assumingMemoryBound(to: UInt8.self)
            var opaque = 0
            for i in 0..<(w * h) where data[i * 4 + 3] > 128 { opaque += 1 }
            // Something drawn, not a filled box.
            XCTAssertGreaterThan(opaque, w * h / 10)
            XCTAssertLessThan(opaque, w * h * 7 / 10)
        }
    }
}

final class YarnWindowAreaTests: XCTestCase {
    func testTheYarnWindowStaysOffTheMenuBarUnlessATargetIsThere() {
        let frame = CGRect(x: 0, y: 0, width: 1440, height: 900)
        let visible = CGRect(x: 0, y: 70, width: 1440, height: 806)  // Dock below, menu bar above
        let box = CGRect(x: 100, y: 0, width: 800, height: 900)
        let clipped = YarnWindowArea.clip(box, frame: frame, visible: visible, targets: [CGPoint(x: 500, y: 400)])
        XCTAssertLessThanOrEqual(clipped.maxY, visible.maxY)
        // A target in the menu bar: it may cover it.
        let menuBar = YarnWindowArea.clip(box, frame: frame, visible: visible,
                                          targets: [CGPoint(x: 500, y: 400), CGPoint(x: 300, y: 890)])
        XCTAssertEqual(menuBar.maxY, 900)
    }
}

final class MenuBarClickTests: XCTestCase {
    func testMenuGoesJustUnderTheButton() {
        XCTAssertEqual(MenuBarClick.menuOrigin(buttonHeight: 22, flipped: true), CGPoint(x: 0, y: 27))
        XCTAssertEqual(MenuBarClick.menuOrigin(buttonHeight: 22, flipped: false), CGPoint(x: 0, y: -5))
    }

    func testLogLinesCarryNoContent() {
        XCTAssertEqual(MenuBarClick.clickLine, "menu: click")
        XCTAssertEqual(MenuBarClick.openLine, "menu: opening")
    }
}

final class ReopenLineTests: XCTestCase {
    func testReopeningOffersSettingsOnTheLine() {
        var d = RequestDisplay()
        let l = d.reopened(shortcut: "⌥Space")
        XCTAssertEqual(l.text, "Reflex is running. ⌥Space to type.")
        XCTAssertEqual(l.action, .openReflexSettings)
        XCTAssertNotNil(l.hideAfter, "it still hides")
        XCTAssertEqual(LineAction.openReflexSettings.url, "")
        XCTAssertEqual(LineAction.openReflexSettings.hint, "Click to open Reflex Settings.")
    }
}

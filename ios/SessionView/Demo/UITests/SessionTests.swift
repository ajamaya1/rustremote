import XCTest

/// Real touches and keys, sent by the simulator to the demo app.
@MainActor
final class SessionTests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() async throws {
        continueAfterFailure = false
        app = XCUIApplication()
    }

    private func start(_ arguments: String...) {
        app.launchArguments = arguments
        app.launch()
    }

    private var remote: XCUIElement { app.descendants(matching: .any)["Remote screen"].firstMatch }
    private var terminal: XCUIElement { app.descendants(matching: .any)["Terminal"].firstMatch }
    private var log: String { app.staticTexts["log"].label }

    private func spot(_ x: CGFloat, _ y: CGFloat) -> XCUICoordinate {
        remote.coordinate(withNormalizedOffset: CGVector(dx: x, dy: y))
    }

    private func expectLog(_ wanted: String, file: StaticString = #filePath, line: UInt = #line) {
        let end = Date().addingTimeInterval(4)
        while Date() < end {
            if log.contains(wanted) { return }
            RunLoop.current.run(until: Date().addingTimeInterval(0.1))
        }
        XCTFail("no \"\(wanted)\" in: \(log)", file: file, line: line)
    }

    private func clear() { app.buttons["Clear"].tap() }

    private func keep(_ name: String) {
        let a = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        a.name = name
        a.lifetime = .keepAlways
        add(a)
    }

    func testTouches() {
        start()
        XCTAssert(remote.waitForExistence(timeout: 10))
        XCTAssertEqual(remote.value as? String, "1920 by 1200")
        spot(0.5, 0.5).tap()
        expectLog("press0@960,600 release0@960,600")
        clear()
        spot(0.5, 0.5).press(forDuration: 0.8)
        expectLog("press1@960,600 release1@960,600")
        clear()
        remote.twoFingerTap()
        expectLog("press1@")
        clear()
        spot(0.3, 0.5).press(forDuration: 0.7, thenDragTo: spot(0.6, 0.5))
        expectLog("press0@576,600")
        expectLog("release0@115")
        clear()
        // Moving without holding presses nothing.
        spot(0.3, 0.6).press(forDuration: 0, thenDragTo: spot(0.6, 0.6))
        XCTAssertFalse(log.contains("press"), log)
        keep("touches")
    }

    func testPinchAndPan() {
        start()
        XCTAssert(remote.waitForExistence(timeout: 10))
        remote.pinch(withScale: 3, velocity: 2)
        keep("pinched")
        clear()
        spot(0.5, 0.5).tap()
        expectLog("press0@")
        let before = log
        spot(0.5, 0.5).press(forDuration: 0, thenDragTo: spot(0.3, 0.5), withVelocity: .slow, thenHoldForDuration: 0.2)
        clear()
        spot(0.5, 0.5).tap()
        expectLog("press0@")
        XCTAssertNotEqual(before, log, "the picture didn't move")
    }

    func testHardwareKeys() {
        start()
        XCTAssert(remote.waitForExistence(timeout: 10))
        app.typeKey("c", modifierFlags: .command)
        expectLog("down:e3")
        expectLog("down:6")
        expectLog("up:6")
        expectLog("up:e3")
        for (key, code) in [(XCUIKeyboardKey.tab, "2b"), (.escape, "29"), (.upArrow, "52"), (.leftArrow, "50"), (.return, "28"), (.F5, "3e"), (.delete, "2a")] {
            clear()
            app.typeKey(key, modifierFlags: [])
            expectLog("down:\(code)")
            expectLog("up:\(code)")
        }
    }

    func testKeyBar() {
        start()
        XCTAssert(remote.waitForExistence(timeout: 10))
        app.buttons["Escape"].tap()
        expectLog("down:29 up:29")
        clear()
        app.buttons["Up arrow"].tap()
        expectLog("down:52 up:52")
        clear()
        app.buttons["Up arrow"].press(forDuration: 1.2)
        expectLog("repeat:52")
        expectLog("up:52")
        clear()
        XCTAssertEqual(app.buttons["Command"].value as? String, "Off")
        app.buttons["Command"].tap()
        XCTAssertEqual(app.buttons["Command"].value as? String, "On for the next key")
        app.buttons["Tab"].tap()
        expectLog("down:e3 down:2b up:2b up:e3")
        XCTAssertEqual(app.buttons["Command"].value as? String, "Off")
        clear()
        app.buttons["Shift"].doubleTap()
        expectLog("down:e1")
        XCTAssertEqual(app.buttons["Shift"].value as? String, "Stays on")
        keep("key bar")
        // Leaving the app lets go of it.
        XCUIDevice.shared.press(.home)
        app.activate()
        expectLog("up:e1")
        XCTAssertEqual(app.buttons["Shift"].value as? String, "Off")
        clear()
        app.buttons["Shift"].doubleTap()
        expectLog("down:e1")
        app.buttons["Shortcuts"].tap()
        app.buttons["Spotlight"].tap()
        expectLog("down:e3 down:2c up:2c up:e3")
        XCTAssertFalse(log.contains("up:e1"), "the menu let go of Shift: \(log)")
        app.buttons["Lock"].tap()
        expectLog("up:e1")
        XCTAssertFalse(app.buttons["Escape"].isEnabled)
        clear()
        spot(0.5, 0.5).tap()
        XCTAssertFalse(log.contains("press"), log)
        app.buttons["Unlock"].tap()
        spot(0.5, 0.5).tap()
        expectLog("press0@")
        app.buttons["Function keys"].tap()
        app.buttons["F2"].tap()
        expectLog("down:3b up:3b")
        keep("function keys")
    }

    func testKeyboardAndPicture() {
        start()
        XCTAssert(remote.waitForExistence(timeout: 10))
        spot(0.5, 0.9).tap()
        let tall = remote.frame.height
        app.buttons["Show keyboard"].tap()
        XCTAssert(app.buttons["Hide keyboard"].waitForExistence(timeout: 3))
        sleep(1)
        keep("keyboard")
        if app.keyboards.count > 0, remote.frame.height < tall { app.typeText("hi") ; expectLog("text:h") }
        app.buttons["Hide keyboard"].tap()
        sleep(1)
        XCTAssertEqual(remote.frame.height, tall, accuracy: 1)
    }

    func testTerminal() {
        start("-page", "terminal")
        XCTAssert(terminal.waitForExistence(timeout: 10))
        expectLog("size:")
        XCTAssert((terminal.value as? String ?? "").contains("guest@example"))
        terminal.tap()
        app.typeText("echo hi\n")
        expectLog("down:28")
        let end = Date().addingTimeInterval(4)
        while Date() < end, !(terminal.value as? String ?? "").contains("you typed: echo hi") { usleep(100_000) }
        XCTAssert((terminal.value as? String ?? "").contains("you typed: echo hi"), terminal.value as? String ?? "")
        app.typeKey("c", modifierFlags: .control)
        expectLog("down:6")
        terminal.swipeDown()
        sleep(2)
        XCTAssert((terminal.value as? String ?? "").contains("older line"), "it didn't scroll")
        keep("scrolled")
        terminal.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 60, dy: 120)).press(forDuration: 0.8)
        XCTAssert(app.menuItems["Copy"].waitForExistence(timeout: 3) || app.buttons["Copy"].exists)
        keep("selected")
    }

    func testVoiceOverNames() throws {
        start()
        XCTAssert(remote.waitForExistence(timeout: 10))
        try app.performAccessibilityAudit(for: [.sufficientElementDescription, .hitRegion, .trait]) { issue in
            // Only the package's own views count, not the demo's bar around them.
            print("audit:", issue.compactDescription, issue.element?.label ?? "")
            return false
        }
    }
}

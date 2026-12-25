import XCTest

/// Walks through the app like a new person. Needs a new simulator, and the
/// made-up Mac of src/ffi_tests.rs:
///   cargo test --lib ffi::tests::stand_in -- --ignored --nocapture
@MainActor
final class FirstRun: XCTestCase {
    func testStarts() {
        let app = XCUIApplication()
        app.launch()
        XCTAssertTrue(app.staticTexts["Create your vault"].waitForExistence(timeout: 20))
    }
}

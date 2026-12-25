import Foundation
import Testing
@testable import SessionView

/// Short names for what was sent: "+e0" down, "-e0" up, "*50" repeat, "'text'" text.
private func names(_ out: [Keyboard.Output]) -> [String] {
    out.map {
        switch $0 {
        case .text(let t): "'\(t)'"
        case .key(let e): (e.phase == .down ? "+" : e.phase == .up ? "-" : "*") + String(e.key.rawValue, radix: 16)
        }
    }
}

@Suite struct KeyboardTests {
    @Test func keyCodesAreUSBCodes() {
        #expect(HIDKey.function(1).rawValue == 0x3A)
        #expect(HIDKey.function(12).rawValue == 0x45)
        #expect(HIDKey.function(13).rawValue == 0x68)
        #expect(HIDKey.function(24).rawValue == 0x73)
        #expect(HIDKey.rightOption.modifier == .option)
        #expect(HIDKey.a.modifier == nil)
    }

    @Test func charactersFindTheirKeys() throws {
        let expected: [(Character, UInt16, Bool)] = [
            ("a", 0x04, false), ("Z", 0x1D, true), ("1", 0x1E, false), ("0", 0x27, false), (")", 0x27, true),
            ("?", 0x38, true), (" ", 0x2C, false), ("\n", 0x28, false), ("~", 0x35, true), ("|", 0x31, true),
        ]
        for (c, code, shift) in expected {
            let k = try #require(USLayout.key(for: c))
            #expect(k.key.rawValue == code && k.shift == shift, "\(c)")
        }
        for c in "é漢🙂É" { #expect(USLayout.key(for: c) == nil) }
        // Every character you can type on a US keyboard.
        for v in UInt8(0x20)...0x7E { #expect(USLayout.key(for: Character(UnicodeScalar(v))) != nil) }
    }

    @Test func eventsCarryModifiersAndCharacters() {
        var k = Keyboard()
        _ = k.press(.leftShift, from: .hardware, at: 0)
        let out = k.press(.a, from: .hardware, characters: "A", base: "a", flags: .shift, at: 0)
        #expect(out == [.key(KeyEvent(.a, .down, modifiers: .shift, characters: "A", baseCharacters: "a"))])
    }

    @Test func aKeyIsNotPressedTwice() {
        var k = Keyboard()
        #expect(names(k.press(.leftShift, from: .hardware, at: 0)) == ["+e1"])
        #expect(k.press(.leftShift, from: .bar, at: 0).isEmpty)
        // It stays down until both have let go.
        #expect(k.release(.leftShift, from: .hardware).isEmpty)
        #expect(names(k.release(.leftShift, from: .bar)) == ["-e1"])
        #expect(k.release(.leftShift, from: .bar).isEmpty)
    }

    @Test func releaseAllLetsGoOfKeysBeforeModifiers() {
        var k = Keyboard()
        for key in [HIDKey.leftControl, .leftShift, .a, .up] { _ = k.press(key, from: .hardware, at: 0) }
        #expect(names(k.releaseAll()) == ["-52", "-4", "-e1", "-e0"])
        #expect(k.heldKeys.isEmpty && k.nextRepeat == nil)
        #expect(k.releaseAll().isEmpty)
        // The real key coming up later is old news.
        #expect(k.release(.a, from: .hardware).isEmpty)
    }

    @Test func releaseAllTurnsOffButtonsThatStayOn() {
        var k = Keyboard()
        _ = k.tapModifier(.command, at: 0)
        #expect(names(k.tapModifier(.command, at: 0.2)) == ["+e3"])
        #expect(names(k.releaseAll()) == ["-e3"])
        #expect(k.sticky.isEmpty)
    }

    @Test func holdingRepeatsOnlyTheLastKey() {
        var k = Keyboard()
        _ = k.press(.a, from: .hardware, characters: "a", base: "a", at: 10)
        #expect(k.nextRepeat == 10.4)
        #expect(k.tick(at: 10.39).isEmpty)
        #expect(names(k.tick(at: 10.4)) == ["*4"])
        #expect(names(k.tick(at: 10.45)) == ["*4"])
        _ = k.press(.c, from: .hardware, at: 11)
        #expect(k.tick(at: 11.2).isEmpty)
        #expect(names(k.tick(at: 11.4)) == ["*6"])
        // Letting go of the older key doesn't stop the newer one.
        _ = k.release(.a, from: .hardware)
        #expect(k.nextRepeat != nil)
        _ = k.release(.c, from: .hardware)
        #expect(k.nextRepeat == nil)
    }

    @Test func aLongPauseDoesNotCauseABurst() throws {
        var k = Keyboard()
        _ = k.press(.a, from: .hardware, at: 0)
        #expect(k.tick(at: 9).count == 1)
        #expect(try #require(k.nextRepeat) >= 9)
    }

    @Test func modifiersDoNotRepeat() {
        var k = Keyboard()
        _ = k.press(.leftCommand, from: .hardware, at: 0)
        _ = k.press(.capsLock, from: .hardware, at: 0)
        #expect(k.nextRepeat == nil)
    }

    @Test func aMissedModifierIsPutRight() {
        var k = Keyboard()
        _ = k.press(.leftCommand, from: .hardware, at: 0)
        // Command came up while another app had the keyboard.
        #expect(names(k.press(.a, from: .hardware, flags: [], at: 1)) == ["-e3", "+4"])
        _ = k.release(.a, from: .hardware)
        // Shift was already down when this view got the keyboard.
        #expect(names(k.press(.a, from: .hardware, flags: .shift, at: 2)) == ["+e1", "+4"])
        #expect(names(k.release(.a, from: .hardware)) == ["-4", "-e1"])
    }

    @Test func releasingCommandReleasesItsKeys() {
        var k = Keyboard()
        _ = k.press(.a, from: .hardware, at: 0)
        _ = k.press(.leftCommand, from: .hardware, at: 0)
        _ = k.press(.c, from: .hardware, at: 0)
        #expect(names(k.release(.leftCommand, from: .hardware)) == ["-e3", "-6"])
        #expect(k.heldKeys == [.a])
    }

    @Test func oneTapIsForOneKey() {
        var k = Keyboard()
        #expect(k.tapModifier(.command, at: 0).isEmpty)
        #expect(k.sticky[.command] == .once)
        #expect(names(k.type("c", at: 1)) == ["+e3", "+6", "-6", "-e3"])
        #expect(k.sticky[.command] == .off)
        #expect(names(k.type("c", at: 1)) == ["'c'"])
    }

    @Test func doubleTapStaysOn() {
        var k = Keyboard()
        _ = k.tapModifier(.shift, at: 0)
        #expect(names(k.tapModifier(.shift, at: 0.3)) == ["+e1"])
        #expect(names(k.tap(.up, at: 1)) == ["+52", "-52"])
        #expect(names(k.tap(.up, at: 2)) == ["+52", "-52"])
        #expect(names(k.tapModifier(.shift, at: 3)) == ["-e1"])
    }

    @Test func slowSecondTapTurnsItOff() {
        var k = Keyboard()
        _ = k.tapModifier(.option, at: 0)
        #expect(k.tapModifier(.option, at: 1).isEmpty)
        #expect(k.sticky.isEmpty)
    }

    @Test func modifiersCombineAndGoAroundClicks() {
        var k = Keyboard()
        _ = k.tapModifier(.command, at: 0)
        _ = k.tapModifier(.shift, at: 0.1)
        #expect(names(k.clickDown()) == ["+e3", "+e1"])
        #expect(names(k.clickUp()) == ["-e1", "-e3"])
        #expect(k.clickDown().isEmpty)
    }

    @Test func typedTextStaysText() {
        var k = Keyboard()
        #expect(names(k.type("Héllo 漢", at: 0)) == ["'Héllo 漢'"])
        #expect(names(k.type("ls\n", at: 0)) == ["'ls'", "+28", "-28"])
        #expect(names(k.type("\t", at: 0)) == ["+2b", "-2b"])
    }

    @Test func shiftedCharactersWithAModifier() {
        var k = Keyboard()
        _ = k.setModifier(.control, .locked)
        #expect(names(k.type("C", at: 0)) == ["+e1", "+6", "-6", "-e1"])
        // No key for it, so the text goes as it is while Control stays down.
        #expect(names(k.type("é", at: 0)) == ["'é'"])
    }

    @Test func combinationsNestTheirKeys() {
        var k = Keyboard()
        let c = KeyCombination("Ctrl-Alt-Del", [.leftControl, .leftOption, .deleteForward])
        #expect(names(k.send(c, at: 0)) == ["+e0", "+e2", "+4c", "-4c", "-e2", "-e0"])
        #expect(k.heldKeys.isEmpty && k.nextRepeat == nil)
    }
}

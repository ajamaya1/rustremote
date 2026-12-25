#if canImport(UIKit)
import SwiftUI
import UIKit

/// The strip of keys above the on-screen keyboard. It takes its own space and never
/// covers the session.
public struct KeyBar: View {
    @Bindable var controller: SessionController
    var layout: KeyBarLayout
    @State private var showsMore = false
    @ScaledMetric(relativeTo: .body) private var height: CGFloat = 38
    @Environment(\.horizontalSizeClass) private var width
    @Environment(\.dynamicTypeSize) private var textSize

    /// Too little room to keep the arrows in one place: a phone, a narrow window or
    /// very large text. Then nearly everything scrolls.
    private var isTight: Bool { width == .compact || textSize.isAccessibilitySize }

    public init(controller: SessionController, layout: KeyBarLayout) {
        self.controller = controller
        self.layout = layout
    }

    public var body: some View {
        HStack(spacing: 5) {
            // Scrolls when large text or a narrow window leaves too little room.
            ScrollView(.horizontal) {
                HStack(spacing: 5) {
                    if showsMore { moreKeys } else { mainKeys }
                    if isTight {
                        arrows
                        pointerMode
                    }
                }
                .padding(.horizontal, 1)
            }
            .scrollIndicators(.hidden)
            .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
            fixedKeys
        }
        .frame(minHeight: height)
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .background(Color(SessionStyle.solid))
        .overlay(alignment: .top) { Color(SessionStyle.line).frame(height: 1) }
        .disabled(controller.isSuspended)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Extra keys")
    }

    @ViewBuilder private var mainKeys: some View {
        key("Esc", spoken: "Escape", .escape)
        key("Tab", .tab)
        ForEach(layout.modifiers, id: \.self) { ModifierButton(controller: controller, key: $0) }
        if !layout.combinations.isEmpty {
            Menu {
                ForEach(layout.combinations) { c in Button(c.name) { controller.send(c) } }
            } label: {
                Text("Shortcuts").keyCap()
            }
            .menuOrder(.fixed)
        }
    }

    @ViewBuilder private var moreKeys: some View {
        ForEach(1...12, id: \.self) { n in key("F\(n)", .function(n)) }
        key("Home", .home)
        key("End", .end)
        key("Pg Up", spoken: "Page up", .pageUp)
        key("Pg Dn", spoken: "Page down", .pageDown)
        key("Ins", spoken: "Insert", .insert)
        key("Del", spoken: "Forward delete", .deleteForward)
    }

    private var fixedKeys: some View {
        HStack(spacing: 5) {
            Button { showsMore.toggle() } label: { Text("Fn").keyCap(on: showsMore) }
                .buttonStyle(PlainKeyStyle())
                .accessibilityLabel("Function keys")
                .accessibilityValue(showsMore ? "Shown" : "Hidden")
            if !isTight {
                arrows
                pointerMode
            }
            Button { controller.showsKeyboard.toggle() } label: {
                Image(systemName: controller.showsKeyboard ? "keyboard.chevron.compact.down" : "keyboard").keyCap()
            }
            .buttonStyle(PlainKeyStyle())
            .accessibilityLabel(controller.showsKeyboard ? "Hide keyboard" : "Show keyboard")
        }
        .fixedSize()
    }

    @ViewBuilder private var arrows: some View {
        HoldKey(controller: controller, key: .left, symbol: "arrow.left", name: "Left arrow")
        HoldKey(controller: controller, key: .down, symbol: "arrow.down", name: "Down arrow")
        HoldKey(controller: controller, key: .up, symbol: "arrow.up", name: "Up arrow")
        HoldKey(controller: controller, key: .right, symbol: "arrow.right", name: "Right arrow")
    }

    @ViewBuilder private var pointerMode: some View {
        if layout.showsPointerMode {
            let trackpad = controller.pointerMode == .trackpad
            Button { controller.pointerMode = trackpad ? .touch : .trackpad } label: {
                Image(systemName: trackpad ? "rectangle.and.hand.point.up.left.filled" : "hand.point.up.left")
                    .keyCap(on: trackpad)
            }
            .buttonStyle(PlainKeyStyle())
            .accessibilityLabel("Trackpad mode")
            .accessibilityValue(trackpad ? "On" : "Off")
            .accessibilityHint("Fingers move the pointer instead of touching the screen directly.")
        }
    }

    private func key(_ name: String, spoken: String? = nil, _ key: HIDKey) -> some View {
        Button { controller.tap(key) } label: { Text(name).keyCap() }
            .buttonStyle(PlainKeyStyle())
            .accessibilityLabel(spoken ?? name)
    }
}

/// Tap for one key, double-tap to keep it on.
private struct ModifierButton: View {
    let controller: SessionController
    let key: KeyBarLayout.ModifierKey

    var body: some View {
        let state = controller.modifiers[key.modifier]
        Button { controller.tapModifier(key.modifier) } label: {
            Text(key.name).keyCap(on: state != .off, stays: state == .locked)
        }
        .buttonStyle(PlainKeyStyle())
        .accessibilityLabel(key.spokenName)
        .accessibilityValue(state == .off ? "Off" : state == .once ? "On for the next key" : "Stays on")
        .accessibilityAddTraits(state == .off ? [] : .isSelected)
        // A quick double-tap isn't possible with VoiceOver.
        .accessibilityAction(named: "Keep on") { controller.setModifier(key.modifier, .locked) }
    }
}

/// A key that is down for as long as the finger is, so it repeats.
private struct HoldKey: View {
    let controller: SessionController
    let key: HIDKey
    let symbol: String
    let name: String
    @State private var wasHeld = false

    var body: some View {
        Button {
            // VoiceOver and the keyboard press buttons without holding them.
            if !wasHeld { controller.tap(key) }
            wasHeld = false
        } label: {
            Image(systemName: symbol).keyCap()
        }
        .buttonStyle(PlainKeyStyle { down in
            if down {
                wasHeld = true
                controller.press(key, from: .bar)
            } else {
                controller.release(key, from: .bar)
                // A cancelled press never reaches the action above.
                Task { wasHeld = false }
            }
        })
        .accessibilityLabel(name)
    }
}

private struct PlainKeyStyle: ButtonStyle {
    var onPress: ((Bool) -> Void)?

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .opacity(configuration.isPressed ? 0.55 : 1)
            .onChange(of: configuration.isPressed) { _, down in onPress?(down) }
    }
}

private struct KeyCap: ViewModifier {
    var on: Bool
    var stays: Bool
    @ScaledMetric(relativeTo: .body) private var height: CGFloat = 38
    @ScaledMetric(relativeTo: .body) private var width: CGFloat = 44
    @Environment(\.isEnabled) private var isEnabled

    func body(content: Content) -> some View {
        content
            .font(.callout.weight(.medium))
            .lineLimit(1)
            .fixedSize()
            .foregroundStyle(on ? Color.white : Color(SessionStyle.ink))
            .padding(.horizontal, 8)
            .frame(minWidth: width, minHeight: height)
            .background(Color(on ? SessionStyle.accent : SessionStyle.box), in: shape)
            .overlay { shape.strokeBorder(Color(SessionStyle.line)) }
            // Not by colour alone: a line under the name means it stays on.
            .overlay(alignment: .bottom) {
                if stays { Capsule().fill(.white).frame(width: 18, height: 3).padding(.bottom, 4) }
            }
            .opacity(isEnabled ? 1 : 0.4)
            .contentShape(shape)
            .hoverEffect(.highlight)
    }

    private var shape: RoundedRectangle { RoundedRectangle(cornerRadius: 9, style: .continuous) }
}

extension View {
    fileprivate func keyCap(on: Bool = false, stays: Bool = false) -> some View {
        modifier(KeyCap(on: on, stays: stays))
    }
}
#endif

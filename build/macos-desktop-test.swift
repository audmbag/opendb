// What build/macos-desktop-test.sh needs to use the desktop app as a person does: read the window, then click and type
// with the events of the mouse and the keyboard.
//
//   screen                        the screen and its part left free by the menu bar and the Dock
//   windows <pid>                 the windows of the app on the screen
//   tree <pid>                    what the app shows, as VoiceOver reads it
//   menu <pid>                    the titles of the menu bar and of its items
//   wait <pid> <text> <seconds>   wait for a text
//   click <pid> <label>           click the button or the link of this label
//   fill <pid> <number> <text>    type in a field, counted from 1
//   key <keys>                    such as cmd+q
//   place <pid> <x> <y> <w> <h>   move the window

import AppKit
import ApplicationServices

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else { return nil }
    return value
}

func text(_ element: AXUIElement, _ name: String) -> String {
    (attribute(element, name) as? String) ?? ""
}

func children(_ element: AXUIElement) -> [AXUIElement] {
    (attribute(element, "AXChildren") as? [AXUIElement]) ?? []
}

func frame(_ element: AXUIElement) -> CGRect {
    var origin = CGPoint.zero
    var size = CGSize.zero
    if let value = attribute(element, "AXPosition") { AXValueGetValue(value as! AXValue, .cgPoint, &origin) }
    if let value = attribute(element, "AXSize") { AXValueGetValue(value as! AXValue, .cgSize, &size) }
    return CGRect(origin: origin, size: size)
}

/// Visit the elements in the order of the page, until the visitor returns false.
func visit(_ element: AXUIElement, depth: Int = 0, _ visitor: (AXUIElement, Int) -> Bool) -> Bool {
    guard visitor(element, depth) else { return false }
    guard depth < 60 else { return true }
    for child in children(element) where !visit(child, depth: depth + 1, visitor) { return false }
    return true
}

func label(_ element: AXUIElement) -> String {
    for name in ["AXTitle", "AXDescription", "AXPlaceholderValue"] {
        let value = text(element, name)
        if !value.isEmpty { return value }
    }
    var words: [String] = []
    _ = visit(element) { child, _ in
        if text(child, "AXRole") == "AXStaticText" { words.append(text(child, "AXValue")) }
        return words.count < 20
    }
    return words.joined(separator: " ")
}

func windows(of pid: pid_t) -> [AXUIElement] {
    (attribute(AXUIElementCreateApplication(pid), "AXWindows") as? [AXUIElement]) ?? []
}

func find(in pid: pid_t, _ matches: (AXUIElement) -> Bool) -> AXUIElement? {
    var found: AXUIElement?
    for window in windows(of: pid) where found == nil {
        _ = visit(window) { element, _ in
            if matches(element) { found = element }
            return found == nil
        }
    }
    return found
}

let source = CGEventSource(stateID: .hidSystemState)

func click(_ element: AXUIElement) {
    AXUIElementPerformAction(element, "AXScrollToVisible" as CFString)
    usleep(200_000)
    let area = frame(element)
    let point = CGPoint(x: area.midX, y: area.midY)
    for type in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
        CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left)?
            .post(tap: .cghidEventTap)
        usleep(80_000)
    }
}

func type(_ text: String) {
    for character in text {
        var units = Array(String(character).utf16)
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: down) else { continue }
            event.flags = []
            event.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
            event.post(tap: .cghidEventTap)
        }
        usleep(25_000)
    }
}

func press(_ keys: String) {
    let codes: [String: CGKeyCode] = [
        "a": 0, "c": 8, "f": 3, "h": 4, "m": 46, "q": 12, "v": 9, "w": 13, "x": 7, "z": 6, ",": 43, "-": 27, "=": 24,
        "0": 29, "return": 36, "tab": 48, "space": 49, "escape": 53,
    ]
    var flags: CGEventFlags = []
    var code: CGKeyCode?
    for key in keys.split(separator: "+").map(String.init) {
        switch key {
        case "cmd": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "ctrl": flags.insert(.maskControl)
        case "alt": flags.insert(.maskAlternate)
        default: code = codes[key]
        }
    }
    guard let code = code else { fail("unknown key: \(keys)") }
    for down in [true, false] {
        guard let event = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down) else { continue }
        event.flags = flags
        event.post(tap: .cghidEventTap)
        usleep(60_000)
    }
}

func describe(_ rect: CGRect) -> String {
    "x=\(Int(rect.minX)) y=\(Int(rect.minY)) largeur=\(Int(rect.width)) hauteur=\(Int(rect.height))"
}

let arguments = Array(CommandLine.arguments.dropFirst())

func argument(_ index: Int) -> String {
    guard index < arguments.count else { fail("missing argument \(index)") }
    return arguments[index]
}

func process() -> pid_t {
    guard let pid = pid_t(argument(1)) else { fail("not a process: \(argument(1))") }
    return pid
}

switch arguments.first {
case "screen":
    guard let screen = NSScreen.main else { fail("no screen") }
    // AppKit counts from the bottom, the windows from the top.
    let free = screen.visibleFrame
    let top = CGRect(x: free.minX, y: screen.frame.maxY - free.maxY, width: free.width, height: free.height)
    print("écran \(describe(screen.frame)) échelle=\(screen.backingScaleFactor)")
    print("libre \(describe(top))")

case "windows":
    let pid = process()
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
    for window in (list as? [[String: Any]]) ?? [] {
        guard let owner = window[kCGWindowOwnerPID as String] as? Int, owner == Int(pid),
            let layer = window[kCGWindowLayer as String] as? Int, layer == 0,
            let bounds = window[kCGWindowBounds as String] as? [String: Any],
            let rect = CGRect(dictionaryRepresentation: bounds as CFDictionary)
        else { continue }
        print(describe(rect))
    }

case "tree":
    for window in windows(of: process()) {
        _ = visit(window) { element, depth in
            let role = text(element, "AXRole")
            let value = text(element, "AXValue")
            let name = role == "AXStaticText" ? "" : label(element)
            if role != "AXGroup" || !text(element, "AXDescription").isEmpty {
                print(String(repeating: "  ", count: min(depth, 20)) + "\(role) « \(name.prefix(90)) » \(value.prefix(90))")
            }
            return true
        }
    }

case "menu":
    guard let bar = attribute(AXUIElementCreateApplication(process()), "AXMenuBar") else { fail("no menu bar") }
    for menu in children(bar as! AXUIElement) {
        let items = children(menu).flatMap(children).map { text($0, "AXTitle") }.filter { !$0.isEmpty }
        print("\(text(menu, "AXTitle")) : \(items.joined(separator: " | "))")
    }

case "wait":
    let pid = process()
    let deadline = Date().addingTimeInterval(Double(argument(3)) ?? 10)
    while Date() < deadline {
        let found = find(in: pid) { element in
            ["AXValue", "AXTitle", "AXDescription", "AXPlaceholderValue"]
                .contains { text(element, $0).localizedCaseInsensitiveContains(argument(2)) }
        }
        if found != nil { exit(0) }
        usleep(300_000)
    }
    fail("« \(argument(2)) » did not show")

case "click":
    let found = find(in: process()) { element in
        ["AXButton", "AXLink", "AXRadioButton", "AXMenuItem", "AXPopUpButton", "AXCheckBox"]
            .contains(text(element, "AXRole"))
            && label(element).localizedCaseInsensitiveContains(argument(2))
    }
    guard let element = found else { fail("no button « \(argument(2)) »") }
    click(element)

case "fill":
    var left = Int(argument(2)) ?? 1
    let found = find(in: process()) { element in
        guard ["AXTextField", "AXTextArea", "AXComboBox"].contains(text(element, "AXRole")) else { return false }
        left -= 1
        return left == 0
    }
    guard let element = found else { fail("no field \(argument(2))") }
    click(element)
    usleep(300_000)
    type(argument(3))

case "key":
    press(argument(1))

case "place":
    guard let window = windows(of: process()).first else { fail("no window") }
    var origin = CGPoint(x: Double(argument(2)) ?? 0, y: Double(argument(3)) ?? 0)
    var size = CGSize(width: Double(argument(4)) ?? 0, height: Double(argument(5)) ?? 0)
    if let value = AXValueCreate(.cgPoint, &origin) {
        AXUIElementSetAttributeValue(window, "AXPosition" as CFString, value)
    }
    if let value = AXValueCreate(.cgSize, &size) {
        AXUIElementSetAttributeValue(window, "AXSize" as CFString, value)
    }

default:
    fail("unknown command")
}

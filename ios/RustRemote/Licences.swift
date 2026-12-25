import SwiftUI

/// Others' work in the app, from ios/THIRD-PARTY-IOS.md.
struct Licences: View {
    private struct Item: Identifiable { var id: Int; var name: String; var licence: String; var source: URL? }
    @State private var others: [Item] = []
    @State private var packages: [Item] = []

    var body: some View {
        List {
            Section { ForEach(others) { row($0) } } footer: { Text("This app is built with the work of others. Thank you.") }
            Section {
                NavigationLink("Texts for the Tailscale part") { TailscaleLicences() }
            }
            Section("Packages") { ForEach(packages) { row($0) } }
        }
        .scrollContentBackground(.hidden).background(Look.side)
        .navigationTitle("Licences").navigationBarTitleDisplayMode(.inline)
        .task { read() }
    }

    @ViewBuilder private func row(_ i: Item) -> some View {
        let text = VStack(alignment: .leading, spacing: 2) {
            Text(i.name).foregroundStyle(Look.ink)
            Text(i.licence).font(.footnote).foregroundStyle(Look.ink2)
        }
        if let source = i.source { Link(destination: source) { text } } else { text }
    }

    /// The rows of its two tables that name software.
    private func read() {
        guard packages.isEmpty, let file = Bundle.main.url(forResource: "THIRD-PARTY-IOS", withExtension: "md"),
              let text = try? String(contentsOf: file, encoding: .utf8) else { return }
        var part = ""
        for (n, line) in text.split(whereSeparator: \.isNewline).enumerated() {
            if line.hasPrefix("## ") { part = String(line.dropFirst(3)) }
            guard line.hasPrefix("| "), !line.hasPrefix("| What"), !line.hasPrefix("| Package |") else { continue }
            let c = line.split(separator: "|").map { String($0).trimmed.replacingOccurrences(of: "`", with: "") }
            if part.hasPrefix("Also"), c.count >= 3, c[1].hasPrefix("MIT") { // not our own part, nor Apple's
                others.append(Item(id: n, name: c[0], licence: c[1]))
            } else if part.hasPrefix("Packages"), c.count >= 5 {
                packages.append(Item(id: n, name: "\(c[0]) \(c[1])", licence: c[2], source: URL(string: c[4]).flatMap { $0.scheme == "https" ? $0 : nil }))
            }
        }
    }
}

/// As their owners ask: in full.
private struct TailscaleLicences: View {
    @State private var parts: [String] = []

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 24) {
                ForEach(parts.indices, id: \.self) { Text(parts[$0]).font(.caption).foregroundStyle(Look.ink2).textSelection(.enabled) }
            }
            .frame(maxWidth: .infinity, alignment: .leading).padding(24)
        }
        .background(Look.solid)
        .navigationTitle("Tailscale").navigationBarTitleDisplayMode(.inline)
        .task {
            guard let file = Bundle.main.url(forResource: "TailscaleLicences", withExtension: "txt"),
                  let text = try? String(contentsOf: file, encoding: .utf8) else { return }
            parts = text.components(separatedBy: "======== ").map(\.trimmed)
        }
    }
}

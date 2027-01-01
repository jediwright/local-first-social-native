import SwiftUI
import Combine
import LfsCore

#if DEBUG
import UIKit
import os

/// Frontier F-7 — DEBUG CONFIGURATION ONLY (charter rule 7); the `#else`
/// branch is an empty stub. One encrypted test thread, synced with another
/// device through a relay. The rules are in the core (`f7_device.rs`).
///
/// It has its own test identity, separate from the identity ceremony, with its
/// own Keychain items (`DebugCustody.f7`). After every step, and after a
/// relaunch, the secrets are saved before the rows are committed, as in F-1.
/// The network is used only while a Start or Sync tap runs. A relay on the
/// local network needs iOS's Local Network permission, which iOS asks for on
/// the first try; that try can fail while the question is on screen.
///
/// Status goes to the screen, os_log (category F7) and stdout: prefixes,
/// counts, the test messages, and the two codes, which are public. Never key
/// bytes.
@MainActor
final class F7Debug: ObservableObject {
    static let shared = F7Debug()
    @Published var status = "F-7: starting..."
    @Published var relay = ""
    @Published var code = ""
    /// The devices the thread's starter may remove, one button each.
    @Published var removable: [String] = []
    /// A step and its save must not interleave with another's. Starts true:
    /// nothing may run before the stored thread is reloaded.
    @Published var busy = true

    private static let log = Logger(subsystem: "com.uxminds.lfs.LfsShell.frontier", category: "F7")
    private static let relayKey = "f7Relay"

    /// Called on the main actor right after initCore; the reload runs off-main.
    func onLaunch(_ core: Core) {
        // `devicectl ... launch --environment-variables` can fill the fields.
        let env = ProcessInfo.processInfo.environment
        relay = env["F7_RELAY"] ?? UserDefaults.standard.string(forKey: Self.relayKey) ?? ""
        code = env["F7_CODE"] ?? ""
        run(core, "reload") { c in
            guard c.f7Present() else { return nil }
            guard let seed = DebugCustody.f7.seed(), let secrets = DebugCustody.f7.secrets() else {
                throw Problem.secretsMissing
            }
            return try c.f7Restore(deviceSeed: seed, prekeySecrets: secrets)
        }
    }

    func step(_ core: Core?, _ label: String, _ step: F7Step, after: @escaping @MainActor () -> Void = {}) {
        guard let core else { status = "F-7: core not open"; return }
        guard !busy else { return }
        UserDefaults.standard.set(relay, forKey: Self.relayKey)
        run(core, label, after: after) { try $0.f7Run(step: step) }
    }

    nonisolated enum Problem: Error { case secretsMissing, secretsNotSaved }

    /// Off-main: one core call, then save its secrets, then commit its rows.
    private func run(
        _ core: Core, _ label: String, after: @escaping @MainActor () -> Void = {},
        _ block: @escaping @Sendable (Core) throws -> F7Pending?
    ) {
        busy = true
        status = "F-7: \(label)..."
        Task.detached(priority: .userInitiated) {
            var line = "F-7: not set up (tap Set up)"
            var made: String?
            var others: [String]?
            var ok = false
            do {
                if let p = try block(core) {
                    guard DebugCustody.f7.save(seed: p.deviceSeed, secrets: p.prekeySecrets) else {
                        throw Problem.secretsNotSaved
                    }
                    try core.f7Commit()
                    made = p.code
                    others = p.report.removable
                    line = F7Debug.text(p.report)
                    if made != nil { line += "\ncode copied, and shown in the Code field" }
                }
                ok = true
            } catch Problem.secretsMissing {
                line = "F-7: a thread is stored, but its secrets are missing; erase to start over"
            } catch Problem.secretsNotSaved {
                line = "F-7: SECRETS NOT SAVED, so nothing was stored; close the app and open it again"
            } catch {
                line = "F-7 \(label) failed: \(String(describing: error))"
            }
            await MainActor.run { [line, made, others, ok] in
                if let others { F7Debug.shared.removable = others }
                if let made { F7Debug.shared.took(made) }
                F7Debug.shared.publish(line)
                if ok { after() }
            }
        }
    }

    private func took(_ made: String) {
        code = made
        UIPasteboard.general.string = made
        print("F7 code \(made)")
    }

    private func publish(_ line: String) {
        for l in line.split(separator: "\n", omittingEmptySubsequences: false) {
            Self.log.info("\(String(l), privacy: .public)")
            print("F7 \(l)")
        }
        status = line
        busy = false
    }

    nonisolated static func text(_ r: F7Report) -> String {
        var s = "F-7: \(r.done)"
        s += "\ndevice \(r.devicePrefix) · \(r.thread) · state \(r.state)"
        s += "\nmessages \(r.messages.count) · sealed \(r.sealed) · refused \(r.refused) · pending \(r.pending)"
        s += "\nkey events \(r.keyEvents) · changes \(r.commits) · secret pairs \(r.secretPairs)"
        for m in r.messages { s += "\n  \(m.name): \(m.text)" }
        return s
    }
}

/// The F-7 section, placed at the top of ContentView's scroll view so its
/// status is on screen without scrolling.
struct F7Section: View {
    let core: () -> Core?
    @ObservedObject private var f7 = F7Debug.shared
    @State private var name = "iPhone"
    @State private var message = ""
    @State private var eraseArmed = false
    @State private var removeArmed = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("F-7 sync test (frontier, debug build only)").font(.headline)
            Text(f7.status).font(.footnote)
            field("Relay link", $f7.relay)
            HStack {
                Button("Set up") { act("set up", .setup(replace: false)) }
                Button("Start thread") { act("start", .start(relay: f7.relay)) }
                Button("Sync") { act("sync", .sync(relay: f7.relay)) }
            }
            field("Code", $f7.code)
            HStack {
                Button("Copy my code") { act("my code", .card) }
                Button("Add device") { act("add", .add(code: f7.code)) }
                Button("Join") { act("join", .join(code: f7.code)) }
            }
            HStack {
                Button("Paste code") { if let s = UIPasteboard.general.string { f7.code = s } }
                Button(eraseArmed ? "Tap again to erase" : "Erase and set up again") {
                    if eraseArmed { act("erase", .setup(replace: true)) } else { eraseArmed = true }
                }
            }
            ForEach(f7.removable, id: \.self) { device in
                Button(removeArmed == device ? "Tap again to remove \(device)" : "Remove \(device)") {
                    if removeArmed == device { act("remove", .remove(device: device)) } else { removeArmed = device }
                }
            }
            field("Name", $name)
            field("Message", $message)
            Button("Write") {
                let now = ISO8601DateFormatter().string(from: Date())
                act("write", .write(name: name, text: message, now: now)) { message = "" }
            }
            .disabled(message.isEmpty)
            Divider()
        }
        .buttonStyle(.bordered)
        .disabled(f7.busy)
    }

    private func act(_ label: String, _ step: F7Step, after: @escaping @MainActor () -> Void = {}) {
        eraseArmed = false
        removeArmed = ""
        f7.step(core(), label, step, after: after)
    }

    private func field(_ title: String, _ text: Binding<String>) -> some View {
        TextField(title, text: text)
            .textFieldStyle(.roundedBorder)
            .font(.footnote)
            .autocorrectionDisabled()
            .textInputAutocapitalization(.never)
    }
}

#else

/// Frontier F-7 — Release stub (charter rule 7). The sync test's screen and
/// custody exist in the Debug configuration only.
@MainActor
final class F7Debug {
    static let shared = F7Debug()
    func onLaunch(_ core: Core) {}
}

struct F7Section: View {
    let core: () -> Core?
    var body: some View { EmptyView() }
}

#endif

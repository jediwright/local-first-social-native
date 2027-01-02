import Foundation

/// The second test app (gap register, G-4), which opens a moved copy of the
/// original app's data. `on` is true only in a build made with Moved.xcconfig;
/// in every other build these calls do nothing.
///
/// The Mac puts the moved file in Documents, and the first launch takes it from
/// there, so the app itself writes the database it will use. Without that file
/// the app stops before opening anything, instead of starting an empty database.
nonisolated enum MovedCopy {
    #if MOVED
    static let on = true
    #else
    static let on = false
    #endif

    static let appID = "com.uxminds.lfs.LfsShell.frontier.moved"
    static let notice = "MOVED COPY. Second test app, for testing only."
    /// Each app's Keychain items are its own already; the name keeps them apart too (charter rule 4).
    static let keychainService = on ? "social.localfirst.shell.frontier.moved" : "social.localfirst.shell.frontier"

    nonisolated struct Refused: LocalizedError {
        let errorDescription: String?
    }

    /// Before the core opens: put the moved file in place, once.
    static func prepare(_ support: URL) throws {
        guard on else { return }
        try place(from: documents(), in: support, runningAs: Bundle.main.bundleIdentifier,
                  run: ProcessInfo.processInfo.environment["MOVED_RUN"])
    }

    static func place(from documents: URL, in support: URL, runningAs id: String?, run: String?) throws {
        guard id == appID else { throw Refused(errorDescription: "this build has the wrong app ID") }
        try Data("run: \(run ?? "by hand")\n".utf8).write(to: documents.appendingPathComponent("moved-status.txt"))
        let database = support.appendingPathComponent("lfs.sqlite")
        let arrived = documents.appendingPathComponent("moved-copy.sqlite")
        if !FileManager.default.fileExists(atPath: database.path) {
            guard let moved = try? Data(contentsOf: arrived), !moved.isEmpty else {
                append("file: none", in: documents)
                throw Refused(errorDescription: "no moved file yet")
            }
            try moved.write(to: database, options: .atomic)
            append("file: put in place, \(moved.count) bytes", in: documents)
        }
        try? FileManager.default.removeItem(at: arrived)
        // The copy stays on this device: no iCloud or computer backup.
        var folder = support
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try folder.setResourceValues(values)
    }

    /// What the app opened, for the Mac to read back. Status and counts, never key bytes.
    static func log(_ line: String) {
        guard on, let documents = try? documents() else { return }
        append(line, in: documents)
    }

    static func append(_ line: String, in documents: URL) {
        guard let file = try? FileHandle(forWritingTo: documents.appendingPathComponent("moved-status.txt")) else { return }
        defer { try? file.close() }
        _ = try? file.seekToEnd()
        try? file.write(contentsOf: Data("\(line)\n".utf8))
    }

    private static func documents() throws -> URL {
        try FileManager.default.url(for: .documentDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
    }
}

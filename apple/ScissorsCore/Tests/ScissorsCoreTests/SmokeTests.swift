import Foundation
import Security
import Testing

import ScissorsCore

/// In-memory stand-ins for the app's durable stores. The session calls them
/// while holding its own lock, so they only guard their own state.
final class MemoryLog: LogStoreCallback, @unchecked Sendable {
    private let lock = NSLock()
    private var entries: [Data] = []

    func appendDurable(bytes: Data) throws {
        lock.lock()
        defer { lock.unlock() }
        entries.append(bytes)
    }

    func readAll() throws -> [Data] {
        lock.lock()
        defer { lock.unlock() }
        return entries
    }

    func discardLast() throws {
        lock.lock()
        defer { lock.unlock() }
        _ = entries.popLast()
    }
}

final class MemorySnapshots: SnapshotStoreCallback, @unchecked Sendable {
    private let lock = NSLock()
    private var data: Data?

    func read() throws -> Data? {
        lock.lock()
        defer { lock.unlock() }
        return data
    }

    func writeAtomic(bytes: Data) throws {
        lock.lock()
        defer { lock.unlock() }
        data = bytes
    }
}

private let now: Int64 = 1_800_000_000

private func randomEntropy() throws -> Data {
    var bytes = [UInt8](repeating: 0, count: 32)
    let status = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
    try #require(status == errSecSuccess)
    return Data(bytes)
}

private func openSession(log: MemoryLog, snapshots: MemorySnapshots) throws -> ScissorsSession {
    try ScissorsSession.open(
        config: SessionConfig(deviceId: "smoke-device", defaultCountry: "US", batchSeed: 7),
        log: log,
        snapshots: snapshots,
        entropy: try randomEntropy()
    )
}

private func contact(_ n: Int) -> ContactInput {
    ContactInput(
        identifier: "id-\(n)",
        givenName: "Given\(n)",
        familyName: "Family\(n)",
        organization: "",
        nickname: "",
        phones: [String(format: "+1555%07ld", n)],
        emails: [],
        thumbnailSha256Prefix: nil,
        linkedIdentifiers: []
    )
}

@Suite struct SmokeTests {
    @Test func keptCardIsGoneAfterReopen() throws {
        let log = MemoryLog()
        let snapshots = MemorySnapshots()
        let session = try openSession(log: log, snapshots: snapshots)

        _ = try session.reconcileContacts(
            account: AccountInput(id: "icloud", display: "iCloud", readOnly: false),
            contacts: (0..<12).map(contact),
            scope: .full,
            now: now
        )
        let cards = try session.nextBatch(now: now)
        #expect(cards.count == 10)

        let first = try #require(cards.first)
        var result = try session.decide(handle: first.handle, action: .keep(confirmed: false), now: now)
        if case .needsAnswerFirst = result {
            // The card asks how often they are in touch before a Keep counts.
            _ = try session.decide(
                handle: first.handle,
                action: .answer(frequency: .thisWeek, channels: [.calls]),
                now: now
            )
            result = try session.decide(handle: first.handle, action: .keep(confirmed: false), now: now)
        }
        guard case .recorded = result else {
            Issue.record("Keep was not recorded: \(result)")
            return
        }

        // A fresh session on the same stores restores from snapshot and log.
        let reopened = try openSession(log: log, snapshots: snapshots)
        let after = try reopened.nextBatch(now: now)
        #expect(!after.contains { $0.handle == first.handle })
    }
}

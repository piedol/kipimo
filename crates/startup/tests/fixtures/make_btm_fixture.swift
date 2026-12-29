// Generates the Background Task Management databases with made-up records, archived by the real
// NSKeyedArchiver with the class and field names macOS uses: btm-v16-synthetic.btm (macOS 26:
// Storage / ItemRecord / BTMUserSettings, all users in one file) and btm-v18-*.btm (macOS 27:
// an index, and a BTMUserStore per user). Run: swift make_btm_fixture.swift <fixtures folder>
import Foundation

@objc(ItemRecord) class ItemRecord: NSObject, NSCoding {
    var f: [String: Any?]
    init(_ f: [String: Any?]) { self.f = f }
    required init?(coder: NSCoder) { return nil }
    func encode(with c: NSCoder) {
        let objectKeys = ["associatedBundleIdentifiers", "bookmark", "bundleIdentifier", "container",
                          "designatedRequirement", "developerName", "executablePath", "identifier", "items",
                          "lightweightRequirement", "name", "programArguments", "sha256", "teamIdentifier", "url"]
        for k in objectKeys { c.encode(f[k] ?? nil, forKey: k) }
        c.encode((f["disposition"] as? Int) ?? 0, forKey: "disposition")
        c.encode((f["type"] as? Int) ?? 0, forKey: "type")
        c.encode((f["flags"] as? Int) ?? 0, forKey: "flags")
        c.encode((f["generation"] as? Int) ?? 1, forKey: "generation")
        c.encode(0.0, forKey: "modificationDate")
        c.encode(0.0, forKey: "executableModificationDate")
        c.encode(UUID(), forKey: "uuid")
    }
}

@objc(BTMUserSettings) class BTMUserSettings: NSObject, NSCoding {
    override init() {}
    required init?(coder: NSCoder) { return nil }
    func encode(with c: NSCoder) {
        c.encode(1, forKey: "generation")
        c.encode(true, forKey: "serviceManagementLoginItemsMigrated")
        c.encode(NSDictionary(), forKey: "enablementStatus")
    }
}

@objc(Storage) class Storage: NSObject, NSCoding {
    var items: [String: [ItemRecord]]
    init(_ items: [String: [ItemRecord]]) { self.items = items }
    required init?(coder: NSCoder) { return nil }
    func encode(with c: NSCoder) {
        c.encode(items as NSDictionary, forKey: "itemsByUserIdentifier")
        c.encode(NSDictionary(), forKey: "mdmPaloadsByIdentifier")
        c.encode(["11111111-2222-3333-4444-555555555555": BTMUserSettings()] as NSDictionary,
                 forKey: "userSettingsByUserIdentifier")
    }
}

@objc(BTMUserStore) class BTMUserStore: NSObject, NSCoding {
    let user: String
    let records: [ItemRecord]
    init(_ user: String, _ records: [ItemRecord]) { self.user = user; self.records = records }
    required init?(coder: NSCoder) { return nil }
    func encode(with c: NSCoder) {
        c.encode(NSMutableArray(array: records), forKey: "records")
        c.encode(BTMUserSettings(), forKey: "userSettings")
        c.encode(user, forKey: "userIdentifier")
        c.encode(NSDate(timeIntervalSinceReferenceDate: 0), forKey: "lastUsedDate")
    }
}

let user = "11111111-2222-3333-4444-555555555555"
let system = "FFFFEEEE-DDDD-CCCC-BBBB-AAAAFFFFFFFE"
let userRecords: [ItemRecord] = [
    // An app that opens at login (SMAppService.mainApp).
    ItemRecord(["identifier": "2.com.example.notes", "name": "Example Notes", "developerName": "Example Corp",
                "teamIdentifier": "EXAMPLE123", "bundleIdentifier": "com.example.notes", "type": 0x2,
                "disposition": 0xb, "url": URL(string: "file:///Applications/Example%20Notes.app/")!]),
    // An app that is only a parent of other items (disabled itself).
    ItemRecord(["identifier": "2.com.example.sync", "name": "Example Sync", "teamIdentifier": "EXAMPLE123",
                "bundleIdentifier": "com.example.sync", "type": 0x2, "disposition": 0xa,
                "url": URL(string: "file:///Applications/Example%20Sync.app/")!,
                "items": ["4.com.example.sync.launcher"]]),
    // An SMLoginItemSetEnabled helper, URL relative to its container app; turned off.
    ItemRecord(["identifier": "4.com.example.sync.launcher", "name": "Sync Launcher", "teamIdentifier": "EXAMPLE123",
                "bundleIdentifier": "com.example.sync.launcher", "type": 0x4, "disposition": 0xa,
                "container": "2.com.example.sync",
                "url": URL(string: "Contents/Library/LoginItems/Sync%20Launcher.app", relativeTo: URL(string: "file:///")!)!]),
    // A developer group record.
    ItemRecord(["identifier": "Example Corp", "name": "Example Corp", "developerName": "Example Corp",
                "type": 0x20, "disposition": 0x2]),
    // A legacy user agent (plist in ~/Library/LaunchAgents).
    ItemRecord(["identifier": "8.com.example.updater", "name": "Example Updater", "developerName": "Example Corp",
                "teamIdentifier": "EXAMPLE123", "type": 0x10008, "disposition": 0xb, "flags": 1,
                "container": "Example Corp", "associatedBundleIdentifiers": ["com.example.notes"],
                "executablePath": "/Users/tester/Library/Application Support/Example/Updater",
                "programArguments": ["/Users/tester/Library/Application Support/Example/Updater", "--check"],
                "url": URL(string: "file:///Users/tester/Library/LaunchAgents/com.example.updater.plist")!]),
    // A non-legacy SMAppService agent inside an app bundle.
    ItemRecord(["identifier": "8.com.example.notes.agent", "name": "Notes Agent", "teamIdentifier": "EXAMPLE123",
                "type": 0x8, "disposition": 0x3, "container": "2.com.example.notes",
                "executablePath": "/Applications/Example Notes.app/Contents/MacOS/NotesAgent",
                "url": URL(string: "Contents/Library/LaunchAgents/com.example.notes.agent.plist", relativeTo: URL(string: "file:///")!)!]),
    // A Spotlight importer (not a startup item).
    ItemRecord(["identifier": "64.com.example.importer", "name": "Example.mdimporter", "type": 0x40,
                "disposition": 0xb, "container": "2.com.example.notes",
                "url": URL(string: "Contents/Library/Spotlight/Example.mdimporter", relativeTo: URL(string: "file:///")!)!]),
]
let systemRecords: [ItemRecord] = [
    ItemRecord(["identifier": "16.com.example.helperd", "name": "com.example.helperd", "developerName": "Example Corp",
                "teamIdentifier": "EXAMPLE123", "type": 0x10010, "disposition": 0xb, "flags": 1,
                "container": "2.com.example.sync",
                "executablePath": "/Library/PrivilegedHelperTools/com.example.helperd",
                "url": URL(string: "file:///Library/LaunchDaemons/com.example.helperd.plist")!]),
]
func write(_ name: String, _ encode: (NSKeyedArchiver) -> Void) {
    let archiver = NSKeyedArchiver(requiringSecureCoding: false)
    encode(archiver)
    archiver.finishEncoding()
    let folder = URL(fileURLWithPath: CommandLine.arguments[1])
    try! archiver.encodedData.write(to: folder.appendingPathComponent(name))
}
write("btm-v16-synthetic.btm") {
    $0.encode(Storage([user: userRecords, system: systemRecords]), forKey: "store")
    $0.encode(16, forKey: "version")
}
write("btm-v18-index.btm") {
    $0.encode(18, forKey: "version")
    $0.encode([user: NSDictionary(), system: NSDictionary()] as NSDictionary, forKey: "infoByUserIdentifier")
    $0.encode(NSDictionary(), forKey: "mdmPayloadsByIdentifier")
}
write("btm-v18-user.btm") { $0.encode(BTMUserStore(user, userRecords), forKey: "userStore") }
write("btm-v18-system.btm") { $0.encode(BTMUserStore(system, systemRecords), forKey: "userStore") }

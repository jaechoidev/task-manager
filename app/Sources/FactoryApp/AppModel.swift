import Foundation
import SwiftUI

/// Everything the windows show. It asks the engine again every two seconds.
/// The engine has no event stream yet.
@MainActor
final class AppModel: ObservableObject {
    @Published var issues: [Issue] = []
    @Published var selected: String?
    @Published var detail: IssueDetail?
    @Published var log: LogTail?
    @Published var workflow: Workflow?
    /// Calls, tokens and cost per vendor, for the project picked.
    @Published var usage: [UsageRow] = []
    /// Calls per hour, project and vendor, for the project picked. Asked only
    /// while the Usage tab is open. Nil when the engine has no hours.
    @Published var usageHours: [UsageHour]?
    /// Whether the engine has answered for the hours yet, so the tab can tell
    /// an engine without them from one that has not answered.
    @Published var usageHoursAnswered = false
    /// Who has each place and each slot. Nil when the engine is older than this.
    @Published var schedule: Schedule?
    @Published var repos: [String] = []
    /// Why the engine can't be reached, when it can't.
    @Published var problem: String?
    /// What the last retry or drop did.
    @Published var notice: String?
    /// Only this repository's issues are listed. Nil lists every project's.
    /// Another project clears the usage, so the old project's numbers never
    /// show under the new title. The hours wait for the engine again, unless
    /// it is known to have none.
    @Published var project: String? {
        didSet {
            guard project != oldValue else { return }
            usage = []
            if usageHours != nil {
                usageHours = nil
                usageHoursAnswered = false
            }
        }
    }

    @AppStorage("address") var address = "http://127.0.0.1:7878"
    @AppStorage("token") var token = ""

    /// The "to look at" items a person has ticked. Kept on this machine only.
    @Published var looked: Set<String> = Set(UserDefaults.standard.stringArray(forKey: "looked") ?? [])

    func toggleLooked(_ key: String) {
        if looked.contains(key) { looked.remove(key) } else { looked.insert(key) }
        UserDefaults.standard.set(Array(looked).sorted(), forKey: "looked")
    }

    /// Until when the Quota heading says the providers are being asked.
    @Published var quotaAskedUntil: Date?
    /// The newest reading there was when the providers were asked.
    private var quotaSeenAt = 0

    var quotaRefreshing: Bool {
        guard let until = quotaAskedUntil, until > Date() else { return false }
        // Done as soon as every reading is newer than when it was asked.
        let oldest = schedule?.quota.map(\.at).min() ?? 0
        return oldest <= quotaSeenAt
    }

    /// Asks the engine to read every provider's plan again.
    func refreshQuota() async {
        quotaSeenAt = schedule?.quota.map(\.at).max() ?? 0
        do {
            try await client.post("quota/refresh")
            quotaAskedUntil = Date().addingTimeInterval(90)
        } catch {
            notice = "Could not ask the providers: \(error.localizedDescription)"
        }
        await refresh()
    }

    private var loop: Task<Void, Never>?
    private var knownStuck: Set<String> = []

    var client: APIClient { APIClient(address: address, token: token) }
    var needingAPerson: [Issue] { issues.filter { $0.state == "needs-a-person" } }
    var active: [Issue] { issues.filter { $0.state == "running" || $0.state == "waiting" } }
    var selectedIssue: Issue? { issues.first { $0.id == selected } }
    /// Every repository there is something to show for.
    var projects: [String] { Array(Set(repos + issues.map(\.repo))).sorted() }
    /// The repository whose workflow is shown.
    var workflowRepo: String? { [project, selectedIssue?.repo, repos.first].compactMap { $0 }.first { repos.contains($0) } }
    /// Issues a scheduler has parked until somebody has quota.
    var parked: Set<String> {
        Set((schedule?.schedulers ?? []).flatMap { board in board.projects.flatMap { project in project.parked.map { "\(project.repo)#\($0.number)" } } })
    }

    func start() {
        loop?.cancel()
        loop = Task { [weak self] in
            while !Task.isCancelled {
                await self?.refresh()
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    func refresh() async {
        let client = self.client
        do {
            let health: Health = try await client.get("health")
            let issues: [Issue] = try await client.get("issues")
            self.repos = health.repos
            self.issues = issues
            self.problem = nil
            if let project, !health.repos.contains(project), !issues.contains(where: { $0.repo == project }) {
                self.project = nil
            }
            if selected == nil || !issues.contains(where: { $0.id == selected }) {
                selected = (needingAPerson.first ?? active.first ?? issues.first)?.id
            }
            noticeNewlyStuck()
            if let issue = selectedIssue {
                self.detail = try? await client.get(issue.path)
                self.log = try? await client.get(issue.path + "/log")
            } else {
                self.detail = nil
                self.log = nil
            }
            // An answer for a project no longer picked is dropped. Picking
            // another project starts a refresh that asks for it.
            let asked = project
            let usage: [UsageRow] = (try? await client.get(usagePath("usage", project: asked))) ?? []
            if project == asked { self.usage = usage }
            self.schedule = try? await client.get("schedule")
            if let repo = project ?? selectedIssue?.repo ?? health.repos.first, health.repos.contains(repo) {
                let query = repo.addingPercentEncoding(withAllowedCharacters: .urlQueryValueAllowed) ?? repo
                self.workflow = try? await client.get("workflow?repo=\(query)")
            } else {
                self.workflow = nil
            }
        } catch {
            self.problem = "Can't reach the engine at \(address). Start it with `factory serve`. (\(error.localizedDescription))"
        }
    }

    /// Asks for the hours of the project picked. They scan every call on the
    /// engine, so only the Usage tab asks, and not every two seconds. An
    /// engine older than the hours answers 404. Any other failure keeps the
    /// last answer.
    func loadUsageHours() async {
        let asked = project
        do {
            let hours: [UsageHour] = try await client.get(usagePath("usage/hours", project: asked))
            guard project == asked else { return }
            usageHours = hours
            usageHoursAnswered = true
        } catch let error as APIError where error.status == 404 {
            guard project == asked else { return }
            usageHours = nil
            usageHoursAnswered = true
        } catch {}
    }

    /// Tells the person once when an issue newly needs them.
    private func noticeNewlyStuck() {
        let stuck = Set(needingAPerson.map(\.id))
        let new = stuck.subtracting(knownStuck)
        knownStuck = stuck
        for id in new {
            if let issue = issues.first(where: { $0.id == id }) {
                Notifier.post(title: "\(id) needs you", body: "\(issue.title): stopped at \(issue.stage). \(issue.waitsOn)")
            }
        }
    }

    /// Lent Macs being checked now, by host.
    @Published var checking: Set<String> = []

    /// Lends a Mac (true) or pauses it (false).
    func setLending(_ host: String, on: Bool) async {
        do {
            try await client.post("remote/\(host)/\(on ? "resume" : "pause")")
            notice = on ? "\(host) is lent again." : "\(host) is paused: full runs leave it alone."
        } catch {
            notice = "Could not \(on ? "resume" : "pause") \(host): \(error.localizedDescription)"
        }
        await refresh()
    }

    /// Gives full runs this machine's own simulators (true), or pauses them
    /// (false), so iPhone full runs go to a lent Mac while one is lent.
    func setHere(on: Bool) async {
        do {
            try await client.post("here/\(on ? "resume" : "pause")")
            notice = on ? "This Mac runs full runs' flows again." : "This Mac is paused: iPhone full runs give every flow to a lent Mac while one is lent."
        } catch {
            notice = "Could not \(on ? "resume" : "pause") this Mac: \(error.localizedDescription)"
        }
        await refresh()
    }

    /// Asks a lent Mac for its probe now. The engine answers at once and
    /// asks in the background, so this watches the schedule until the
    /// Mac's answer changes, for at most 20 s.
    func checkLent(_ host: String) async {
        let before = schedule?.lent.first { $0.host == host }?.last?.at
        checking.insert(host)
        defer { checking.remove(host) }
        do {
            try await client.post("remote/\(host)/check")
        } catch {
            notice = "Could not check \(host): \(error.localizedDescription)"
            return
        }
        for _ in 0..<10 {
            try? await Task.sleep(nanoseconds: 2_000_000_000)
            await refresh()
            let mac = schedule?.lent.first { $0.host == host }
            if mac?.last?.at != before || mac?.inUse != nil { return }
        }
        notice = "\(host) didn't answer within 20 s."
    }

    func act(_ action: String, on issue: Issue) async {
        do {
            try await client.post("\(issue.path)/\(action)")
            notice = action == "retry" ? "\(issue.id) is starting over." : "\(issue.id) is off the queue."
        } catch {
            notice = "Could not \(action) \(issue.id): \(error.localizedDescription)"
        }
        await refresh()
    }
}

extension CharacterSet {
    static let urlQueryValueAllowed: CharacterSet = {
        var set = CharacterSet.urlQueryAllowed
        set.remove(charactersIn: "/&=+?")
        return set
    }()
}

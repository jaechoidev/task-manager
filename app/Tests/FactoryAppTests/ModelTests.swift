import XCTest
@testable import FactoryApp

final class ModelTests: XCTestCase {
    /// What `GET /v1/issues` answers, taken from a real run.
    let issuesJSON = """
    [{"head_sha":null,"judgment":"escalate. The simulator is broken.","key":"tabs","number":24,"pass":2,"pr_url":null,"repo":"o/r","run_id":"20261124T203119Z","stage":"verify","state":"needs-a-person","status":"failed","title":"Tab bar","updated_at":"2026-11-24T20:33:02Z","waits_on":"3 fix rounds were used."},
     {"head_sha":"794efbad","judgment":null,"key":"filter","number":7,"pass":2,"pr_url":"https://example.invalid/pull/19","repo":"o/r","run_id":"r","stage":"merged","state":"merged","status":"done","title":"Filter","updated_at":"2026-11-24T19:37:02Z","waits_on":""},
     {"head_sha":"abc","judgment":null,"key":"stats","number":25,"pass":1,"pr_url":"https://example.invalid/pull/30","repo":"o/r","run_id":"r","stage":"github","state":"waiting","status":"running","title":"Stats","updated_at":"2026-11-24T20:40:00Z","waits_on":"GitHub's checks and review"},
     {"head_sha":"abc","judgment":null,"key":"add","number":5,"pass":1,"pr_url":"https://example.invalid/pull/14","repo":"o/r","run_id":"r","stage":"pr","state":"pr-open","status":"open","title":"Add","updated_at":"2026-11-24T18:12:31Z","waits_on":"a person to look at it"}]
    """

    func testIssuesDecodeAndGroupByWhatAPersonNeedsFirst() throws {
        let issues = try JSONDecoder.api.decode([Issue].self, from: Data(issuesJSON.utf8))
        XCTAssertEqual(issues.count, 4)
        XCTAssertEqual(issues[0].waitsOn, "3 fix rounds were used.")
        XCTAssertEqual(issues[0].path, "issues/o/r/24")
        let groups = grouped(issues)
        XCTAssertEqual(groups.map(\.group), [.needsAPerson, .active, .open, .done])
        XCTAssertEqual(groups.map { $0.issues.map(\.number) }, [[24], [25], [5], [7]])
        XCTAssertEqual(stateLabel(issues[0]), "Stopped at verify")
        XCTAssertEqual(stateLabel(issues[2]), "Waiting at github")
        // With two projects in the list, a row says which one it is in.
        XCTAssertEqual(stateCaption(issues[0], showRepo: false), "Stopped at verify, pass 2")
        XCTAssertEqual(stateCaption(issues[0], showRepo: true), "r · Stopped at verify, pass 2")
    }

    func testDoneStartsFoldedAndTheOthersOpen() {
        XCTAssertTrue(SectionFolding.isFolded(.done, stored: [:]))
        XCTAssertFalse(SectionFolding.isFolded(.needsAPerson, stored: [:]))
        XCTAssertFalse(SectionFolding.isFolded(.active, stored: [:]))
        XCTAssertFalse(SectionFolding.isFolded(.open, stored: [:]))
    }

    func testAStoredChoiceWins() {
        let stored = [SectionFolding.key(.done): false, SectionFolding.key(.needsAPerson): true]
        XCTAssertFalse(SectionFolding.isFolded(.done, stored: stored))
        XCTAssertTrue(SectionFolding.isFolded(.needsAPerson, stored: stored))
        XCTAssertEqual(SectionFolding.key(.done), "sidebar.folded.Done")
    }

    func testDetailDecodesWithAndWithoutASummary() throws {
        let json = """
        {"repo":"o/r","number":7,"title":"Filter","state":"merged","stage":"merged","status":"done","waits_on":"","pass":2,"pr_url":"https://example.invalid/pull/19","head_sha":"794e","judgment":null,"failure":null,"key":"filter","run_id":"r","updated_at":"t",
         "summary":{"what_changed":"Adds a filter.","how_it_went":"One fix round.","for_a_human":["Look once"]},
         "steps":[{"step":"develop","vendor":"codex","attempt":1,"verdict":"replied","exit_code":0,"seconds":32.4,"pass":1},{"step":"scope","vendor":null,"attempt":1,"verdict":"pass","exit_code":null,"seconds":0.0,"pass":1}],
         "run_dir":"/tmp/x","files":["a.log"]}
        """
        let detail = try JSONDecoder.api.decode(IssueDetail.self, from: Data(json.utf8))
        XCTAssertEqual(detail.summary?.forAHuman, ["Look once"])
        XCTAssertEqual(detail.steps.map(\.step), ["develop", "scope"])
        XCTAssertNil(detail.steps[1].vendor)
        let bare = json.replacingOccurrences(of: #""summary":\{[^}]*\},"#, with: #""summary":null,"#, options: .regularExpression)
        XCTAssertNil(try JSONDecoder.api.decode(IssueDetail.self, from: Data(bare.utf8)).summary)
    }

    func testALogExcerptKeepsTheEndAndCutsLongLines() {
        let text = (1...40).map { "line \($0)" }.joined(separator: "\n") + "\n" + String(repeating: "x", count: 500) + "\n"
        let excerpt = logExcerpt(text, lines: 3, width: 20)
        XCTAssertEqual(excerpt, "line 39\nline 40\n" + String(repeating: "x", count: 20) + " ...")
        XCTAssertEqual(logExcerpt(""), "")
    }

    func testDurationsReadWell() {
        XCTAssertEqual(duration(0.4), "under 1 s")
        XCTAssertEqual(duration(32.4), "32 s")
        XCTAssertEqual(duration(184), "3 min 4 s")
    }

    func workflow() throws -> Workflow {
        let json = """
        {"branch":"dev","steps":[
          {"name":"acceptance","module":"agent/acceptance","kind":"agent","vendor":"claude","locks":[]},
          {"name":"red","module":"check/acceptance-red","kind":"check","vendor":null,"locks":["simulator"]},
          {"name":"develop","module":"agent/dev","kind":"agent","vendor":"codex","locks":[]},
          {"name":"verify","module":"check/verify","kind":"check","vendor":null,"locks":["simulator"]},
          {"name":"review","module":"agent/review","kind":"agent","vendor":"claude","locks":[]},
          {"name":"sync","module":"engine/sync","kind":"engine","vendor":null,"locks":[]},
          {"name":"pr","module":"engine/pr","kind":"engine","vendor":null,"locks":[]},
          {"name":"github","module":"engine/github","kind":"engine","vendor":null,"locks":[]},
          {"name":"merge","module":"engine/merge","kind":"engine","vendor":null,"locks":[]}],
         "on_fail":{"github":"develop","red":"acceptance","review":"develop","verify":"develop"},
         "judgment":{"name":"judgment","module":"judgment/stuck","kind":"judgment","vendor":"claude","locks":[]},
         "summary":null,
         "limits":{"fix_rounds":3,"github_fix_rounds":2,"judgments":2}}
        """
        return try JSONDecoder.api.decode(Workflow.self, from: Data(json.utf8))
    }

    func testTheGraphPutsStepsInARowAndFailuresAboveThem() throws {
        let layout = GraphLayout.make(try workflow())
        XCTAssertEqual(layout.nodes.count, 9)
        // Steps go left to right without overlapping.
        for (a, b) in zip(layout.nodes, layout.nodes.dropFirst()) {
            XCTAssertLessThan(a.frame.maxX, b.frame.minX)
            XCTAssertEqual(a.frame.minY, b.frame.minY)
        }
        // Each failure arrow points back, and a longer one travels higher.
        XCTAssertEqual(layout.backEdges.count, 4)
        XCTAssertTrue(layout.backEdges.allSatisfy { $0.to < $0.from })
        let lengths = layout.backEdges.map { $0.from - $0.to }
        XCTAssertEqual(lengths, lengths.sorted())
        XCTAssertEqual(layout.backEdges.map(\.lift), layout.backEdges.map(\.lift).sorted())
        XCTAssertEqual(Set(layout.backEdges.map(\.lift)).count, 4, "no two arrows share a height")
        // Every arrow fits above the nodes, inside the drawing.
        XCTAssertGreaterThan(layout.nodes[0].frame.minY, layout.backEdges.last!.lift)
        XCTAssertEqual(layout.size.height, layout.nodes[0].frame.maxY)
    }

    func testTheEnginesAnswersAboutADraftDecode() throws {
        let invalid = #"{"ok":false,"errors":["step 'verify' can fail and has no on_fail"],"workflow":null}"#
        let checked = try JSONDecoder.api.decode(Validation.self, from: Data(invalid.utf8))
        XCTAssertFalse(checked.ok)
        XCTAssertEqual(checked.errors.count, 1)
        XCTAssertNil(checked.workflow)
        let modules = #"[{"module":"check/verify","kind":"check","role":null,"needs":["worktree","head_sha"],"produces":["verify_log"],"locks":["simulator"],"source":"built-in","problem":null}]"#
        XCTAssertEqual(try JSONDecoder.api.decode([ModuleInfo].self, from: Data(modules.utf8))[0].locks, ["simulator"])
        let refused = #"{"ok":false,"error":"an agent module needs a role"}"#
        XCTAssertEqual(try JSONDecoder.api.decode(Proposal.self, from: Data(refused.utf8)).problems, ["an agent module needs a role"])
        let opened = #"{"ok":true,"url":"https://example.invalid/pull/9","files":["modules/check/lint/module.yaml"]}"#
        XCTAssertEqual(try JSONDecoder.api.decode(Proposal.self, from: Data(opened.utf8)).files?.count, 1)
    }

    func testAddingAStepPutsItInTheListAndGivesAChecksFailureAWayBack() {
        let text = "# The workflow\nworkflow:\n  - develop: { module: agent/dev, vendor: codex }\n  - verify:  { module: check/verify }\non_fail:\n  verify: develop\nlimits:\n  fix_rounds: 3\n"
        let lint = ModuleInfo(module: "check/lint", kind: "check", role: nil, needs: [], produces: [], locks: [], source: "repository", problem: nil)
        let withCheck = insertStep(into: text, module: lint, developer: "develop")
        XCTAssertEqual(withCheck, "# The workflow\nworkflow:\n  - develop: { module: agent/dev, vendor: codex }\n  - verify:  { module: check/verify }\n  - lint: { module: check/lint }\non_fail:\n  lint: develop\n  verify: develop\nlimits:\n  fix_rounds: 3\n")
        let review = ModuleInfo(module: "agent/review", kind: "agent", role: "review", needs: [], produces: [], locks: [], source: "built-in", problem: nil)
        let withAgent = insertStep(into: text, module: review, developer: "develop")
        XCTAssertTrue(withAgent.contains("  - review: { module: agent/review, vendor: claude }\non_fail:\n  verify: develop"))
        // A file with no step list is left alone.
        XCTAssertEqual(insertStep(into: "limits:\n", module: lint, developer: nil), "limits:\n")
    }

    /// What `GET /v1/schedule` answers, in the shape the engine's own test checks.
    let scheduleJSON = """
    {"now":1300,
     "schedulers":[{"pid":4242,"started_at":900,"updated_at":1290,"places":3,"in_order":false,"watch":true,"held_back":null,
       "projects":[
        {"repo":"o/todo","label":"today","max_parallel":null,
         "running":[{"number":45,"key":"stats","title":"Stats","since":1000,"until":null,"waits_on":"","state":"running","stage":"verify","pass":2,"device":"ipad"},
                    {"number":46,"key":"build","title":"Build","since":1240,"until":null,"waits_on":"a free claude call: all 2 are in use","state":"waiting","stage":"review","pass":1}],
         "waiting":[{"number":47,"key":"later","title":"Later","since":null,"until":null,"waits_on":"a free place"}],
         "parked":[{"number":48,"key":"parked","title":"Parked","since":null,"until":4000,"waits_on":"everyone who may develop is out of quota","state":"waiting","stage":"develop","pass":1}],
         "merged":[44],"opened":[],"failed":[]},
        {"repo":"o/counter","label":"today","max_parallel":1,"running":[{"number":3,"key":"counter","title":"Counter","since":1290,"until":null,"waits_on":null}],"waiting":[],"parked":[],"merged":[],"opened":[],"failed":[]}]}],
     "pools":[{"name":"simulator","size":2,"slots":[{"slot":1,"holder":{"repo":"o/todo","number":45,"what":"verify","since":1100}},{"slot":2,"holder":null}]}],
     "out":[{"who":"chatgpt/gpt-x","until":4000,"hits":2,"reason":"You have hit your usage limit"}],
     "quota":[{"provider":"glm","at":1200,"windows":["5-hour window: 1% used"],"out_until":null}]}
    """

    func testTheScheduleDecodesAndSaysWhoHasEachPlace() throws {
        let schedule = try JSONDecoder.api.decode(Schedule.self, from: Data(scheduleJSON.utf8))
        let board = schedule.schedulers[0]
        XCTAssertEqual(board.inUse, 3)
        XCTAssertEqual(placesLine(board), "3 places, 3 in use, projects side by side, watching for new work")
        let todo = board.projects[0]
        // A running issue says its step and how long it has had its place.
        XCTAssertEqual(runningLine(todo.running[0], now: schedule.now), "verify · pass 2 · 5 min 0 s")
        // One that waits inside its place says what for.
        XCTAssertEqual(runningLine(todo.running[1], now: schedule.now), "waiting at review for a free claude call: all 2 are in use · 60 s")
        // One the database has not heard of yet has only just been started.
        XCTAssertEqual(runningLine(board.projects[1].running[0], now: schedule.now), "starting · 10 s")
        // Beside its step, the Schedule names the device its run picked.
        XCTAssertEqual(runningDetail(todo.running[0]), "device: ipad · pass 2")
        XCTAssertEqual(runningDetail(todo.running[1]), "waiting for a free claude call: all 2 are in use")
        XCTAssertEqual(runningDetail(board.projects[1].running[0]), "")
        XCTAssertEqual(todo.waiting[0].waitsOn, "a free place")
        XCTAssertNil(todo.waiting[0].stage)
        XCTAssertEqual(todo.parked[0].until, 4000)
        XCTAssertEqual(board.projects[1].maxParallel, 1)
        XCTAssertEqual(schedule.pools[0].held, 1)
        XCTAssertEqual(schedule.pools[0].slots[0].holder?.what, "verify")
        XCTAssertNil(schedule.pools[0].slots[1].holder)
        XCTAssertEqual(schedule.out[0].hits, 2)
        XCTAssertNil(schedule.quota[0].outUntil)
    }

    func testScheduleDecodesLentMacs() throws {
        let json = """
        {"now": 1000, "schedulers": [], "pools": [], "out": [], "quota": [],
         "lent": [{"host": "jae-macbook.local", "user": "factory-runner", "slots": 3, "paused": false,
                   "last": {"at": 900, "lendable": true, "why": null, "probe": {"protocol": 1}},
                   "in_use": {"repo": "jaechoidev/my-favorite-thing", "number": 176, "since": 760, "pid": 42}}]}
        """
        let schedule = try JSONDecoder.api.decode(Schedule.self, from: Data(json.utf8))
        XCTAssertEqual(schedule.lent.count, 1)
        XCTAssertEqual(schedule.lent[0].host, "jae-macbook.local")
        XCTAssertEqual(schedule.lent[0].inUse?.number, 176)
        XCTAssertEqual(schedule.lent[0].last?.lendable, true)
    }

    func testScheduleDecodesHerePaused() throws {
        let json = """
        {"now": 1000, "schedulers": [], "pools": [], "out": [], "quota": [], "lent": [], "here_paused": true}
        """
        let schedule = try JSONDecoder.api.decode(Schedule.self, from: Data(json.utf8))
        XCTAssertTrue(schedule.herePaused)
    }

    func testScheduleWithoutHerePausedIsNotPaused() throws {
        // An engine from before the Studio's pause answers without the key.
        let schedule = try JSONDecoder.api.decode(Schedule.self, from: Data(scheduleJSON.utf8))
        XCTAssertFalse(schedule.herePaused)
    }

    func testScheduleWithoutLentDecodesEmpty() throws {
        // An engine from before lending answers without the key.
        let schedule = try JSONDecoder.api.decode(Schedule.self, from: Data(scheduleJSON.utf8))
        XCTAssertEqual(schedule.lent, [])
    }

    func testLentMacStateLines() {
        let now = 1000.0
        var mac = LentMac(host: "jae-macbook.local", user: "factory-runner", slots: 3, paused: false, last: nil, inUse: nil)
        XCTAssertEqual(mac.stateLine(now: now), "not checked yet")
        mac.last = LastAnswer(at: 940, lendable: true, why: nil)
        XCTAssertEqual(mac.stateLine(now: now), "lendable · checked 60 s")
        mac.last = LastAnswer(at: 880, lendable: false, why: "not quiet: CPU 41% idle")
        XCTAssertEqual(mac.stateLine(now: now), "not lent: not quiet: CPU 41% idle · 2 min 0 s")
        mac.paused = true
        XCTAssertEqual(mac.stateLine(now: now), "paused")
        mac.inUse = InUse(repo: "jaechoidev/my-favorite-thing", number: 176, since: 760, pid: 42)
        XCTAssertEqual(mac.stateLine(now: now), "lent to my-favorite-thing #176 · 4 min 0 s")
    }

    func testSmallPhrasesOfTheSchedule() throws {
        var board = try JSONDecoder.api.decode(Schedule.self, from: Data(scheduleJSON.utf8)).schedulers[0]
        board.inOrder = true
        board.watch = false
        XCTAssertEqual(placesLine(board), "3 places, 3 in use, one project after the other")
        // With one project there is no order to speak of.
        board.projects.removeLast()
        board.places = 1
        XCTAssertEqual(placesLine(board), "1 place, 2 in use")
        XCTAssertEqual(shortRepo("o/todo"), "todo")
        XCTAssertEqual(clockTime(3 * 3600 + 5 * 60, in: TimeZone(identifier: "UTC")!), "03:05")
        let step = { (vendor: String?, model: String?) in StepRow(step: "review", vendor: vendor, model: model, attempt: 1, verdict: "approve", exitCode: 0, seconds: 1, pass: 1) }
        XCTAssertEqual(stepWho(step("glm", "haiku")), "glm · haiku")
        XCTAssertEqual(stepWho(step("codex", nil)), "codex")
        XCTAssertEqual(stepWho(step(nil, nil)), "engine")
    }

    func testTheStripAboveAnIssueSaysHowEachStepWent() {
        let step = { (name: String, verdict: String, pass: Int) in StepRow(step: name, vendor: nil, model: nil, attempt: 1, verdict: verdict, exitCode: 0, seconds: 1, pass: pass) }
        let steps = [step("research", "skipped", 1), step("acceptance", "replied", 1), step("scope", "pass", 1), step("verify", "fail", 1), step("develop", "replied", 2), step("verify", "pass", 2)]
        // With the workflow's own order, a gate that is not a step is left out
        // and a step that has not run yet is still listed.
        let chips = stageChips(steps: steps, order: ["research", "acceptance", "develop", "verify", "review"], current: "review")
        XCTAssertEqual(chips.map(\.name), ["research", "acceptance", "develop", "verify", "review"])
        XCTAssertEqual(chips.map(\.state), ["skip", "ok", "ok", "ok", "current"])
        XCTAssertEqual(chips.map(\.extra), [" skipped", "", "", " ×2", ""])
        XCTAssertEqual(chips.map(\.mark), ["–", "✓", "✓", "✓", "▶"])
        // The last run of a step is what counts, and a step still to come waits.
        let failed = stageChips(steps: Array(steps.prefix(4)), order: ["acceptance", "verify", "review"], current: nil)
        XCTAssertEqual(failed.map(\.state), ["ok", "fail", "pending"])
        // The step an issue stopped at, waiting for a person, reads as failed.
        XCTAssertEqual(stageChips(steps: steps, order: ["develop", "verify", "review"], current: "verify", stuck: true).map(\.state), ["ok", "fail", "pending"])
        // Without a workflow, the steps are listed as they ran.
        XCTAssertEqual(stageChips(steps: steps, order: nil, current: nil).map(\.name), ["research", "acceptance", "scope", "verify", "develop"])
    }

    func testOnlyKnownGoodVerdictsShowAsPasses() {
        // Every verdict the engine writes: steps, gates, agents, the flow
        // ruling and the judgment.
        for verdict in ["pass", "approve", "accept", "replied", "green", "merged", "merged-base", "pushed", "reused"] {
            XCTAssertEqual(verdictTone(verdict), .good, verdict)
        }
        for verdict in ["skipped", "rate-limited", "retry", "switch-vendor", "research", "split", "extend", "ship-with-follow-up", "granted", "shipped"] {
            XCTAssertEqual(verdictTone(verdict), .warn, verdict)
        }
        for verdict in ["fail", "failed", "invalid", "timeout", "no-verdict", "conflict", "refused", "changes", "reject", "escalate", "open-failed", "push-failed"] {
            XCTAssertEqual(verdictTone(verdict), .bad, verdict)
        }
        // A verdict this app has never heard of never shows as a pass.
        XCTAssertEqual(verdictTone("something-new"), .bad)
    }

    func testARejectedRulingAndAnEscalationShowAsFailedSteps() {
        let step = { (name: String, verdict: String) in StepRow(step: name, vendor: nil, model: nil, attempt: 1, verdict: verdict, exitCode: 0, seconds: 1, pass: 1) }
        let chips = stageChips(steps: [step("flow-ruling", "reject"), step("judgment", "escalate"), step("retried", "retry")], order: nil, current: nil)
        XCTAssertEqual(chips.map(\.state), ["fail", "fail", "warn"])
        XCTAssertEqual(chips.map(\.mark), ["✕", "✕", "–"])
    }

    func testSessionTimeReadsInHoursAndMinutes() {
        XCTAssertEqual(sessionTime(0), "0 s")
        XCTAssertEqual(sessionTime(42), "42 s")
        XCTAssertEqual(sessionTime(605), "10 min")
        XCTAssertEqual(sessionTime(11_520), "3 h 12 min")
        XCTAssertEqual(sessionTime(7_200), "2 h 0 min")
    }

    func testStepsAreGroupedByPassWithWhyEachPassBegan() {
        let step = { (name: String, verdict: String, pass: Int) in StepRow(step: name, vendor: nil, model: nil, attempt: 1, verdict: verdict, exitCode: 0, seconds: 1, pass: pass) }
        let groups = passGroups([step("develop", "replied", 1), step("sync", "merged-base", 1), step("verify", "fail", 2), step("develop", "replied", 3)])
        XCTAssertEqual(groups.map(\.pass), [1, 2, 3])
        XCTAssertEqual(groups.map(\.note), ["2 steps", "after the base branch was merged in", "after a step sent it back"])
        XCTAssertEqual(groups.map { $0.steps.count }, [2, 1, 1])
        XCTAssertEqual(passGroups([step("develop", "replied", 1)]).map(\.note), ["1 step"])
    }

    func testAQuotaLineIsTakenApartForItsBar() {
        XCTAssertEqual(quotaLine("5-hour window: 43% used, resets 2026-11-25 07:00 UTC"), QuotaLine(name: "5-hour window", share: 0.43, used: "43% used", detail: "resets 2026-11-25 07:00 UTC"))
        XCTAssertEqual(quotaLine("weekly window: 100% used, used up, resets soon").share, 1)
        // A line that is not a window has no bar.
        XCTAssertNil(quotaLine("plan: prolite").share)
        XCTAssertNil(quotaLine("5-hour window: close to its limit").share)
        XCTAssertEqual(quotaLine("no colon here").name, "no colon here")
    }

    func testMarksFiltersAndProblemLines() throws {
        let issues = try JSONDecoder.api.decode([Issue].self, from: Data(issuesJSON.utf8))
        XCTAssertEqual(issues.map { mark(of: $0) }, [.needs, .done, .waiting, .pullRequest])
        // An issue the scheduler parked reads differently from one that waits in a step.
        XCTAssertEqual(mark(of: issues[2], parked: true), .parked)
        XCTAssertEqual(issues.filter { matches($0, filter: "", project: nil) }.count, 4)
        XCTAssertEqual(issues.filter { matches($0, filter: "tab ver", project: nil) }.map(\.number), [24])
        XCTAssertEqual(issues.filter { matches($0, filter: "#7", project: nil) }.map(\.number), [7])
        XCTAssertEqual(issues.filter { matches($0, filter: "", project: "o/other") }.count, 0)
        let text = "workflow:\n  - develop: { module: agent/dev }\n  - verify:  { module: check/verifyy }\non_fail:\n  verify: develop\n"
        XCTAssertEqual(problemLine("step 'verify': module 'check/verifyy' does not exist", in: text), 3)
        XCTAssertNil(problemLine("limits: fix_rounds must be at most 5", in: text))
        XCTAssertEqual(refusedSteps(["step 'verify': module 'check/verifyy' does not exist", "step 'review' (agent/review): needs 'verify_log', which no earlier step produces", "limits are wrong"]), ["verify": "module not found", "review": "needs verify_log"])
        // A module is in use only when a step names exactly it.
        XCTAssertTrue(names("agent/dev", in: text))
        XCTAssertFalse(names("check/verify", in: text))
        XCTAssertTrue(names("check/verifyy", in: text))
        XCTAssertEqual(engineLine(address: "http://127.0.0.1:7878", reached: true), "Engine at 127.0.0.1:7878")
        XCTAssertEqual(engineLine(address: "http://127.0.0.1:7878", reached: false), "No answer from the engine at 127.0.0.1:7878")
    }

    func testUsageShowsTokensWhenTheEngineCountsThem() throws {
        let json = #"[{"vendor":"claude","calls":48,"seconds":824.0,"rate_limited":0,"tokens_in":2134567,"tokens_cached":1900000,"tokens_out":34012,"token_calls":47},{"vendor":"codex","calls":9,"seconds":301.0,"rate_limited":1}]"#
        let usage = try JSONDecoder.api.decode([UsageRow].self, from: Data(json.utf8))
        XCTAssertEqual(usage[0].tokens, 2_168_579)
        XCTAssertEqual(tokenDetail(usage[0]), "2.1M in (1.9M cached) · 34.0k out")
        // An older engine sends no counts, and a row without them has no total.
        XCTAssertNil(usage[1].tokens)
        XCTAssertEqual(tokenDetail(usage[1]), "")
        XCTAssertEqual([812, 45_321, 123_456, 999_949, 2_134_567, 123_456_789].map(tokenCount), ["812", "45.3k", "123k", "1.0M", "2.1M", "123M"])
    }

    func testUsageRowDecodesTodaysEngineAndTheNewOne() throws {
        let today = #"[{"vendor":"codex","calls":9,"seconds":301.0,"rate_limited":1,"tokens_in":2000,"tokens_cached":1200,"tokens_out":100,"token_calls":9}]"#
        let old = try JSONDecoder.api.decode([UsageRow].self, from: Data(today.utf8))[0]
        XCTAssertNil(old.name)
        XCTAssertNil(old.costUsd)
        XCTAssertNil(old.unpricedCalls)
        // An engine that prices nothing has no cost column to fill.
        XCTAssertNil(estimatedCost(old))
        let new = #"[{"vendor":"chatgpt","name":"ChatGPT","calls":2,"seconds":60.0,"rate_limited":1,"tokens_in":2000,"tokens_cached":1200,"tokens_out":100,"token_calls":2,"cost_usd":12.4,"unpriced_calls":1},{"vendor":"agy","name":"agy","calls":3,"seconds":9.0,"rate_limited":0,"tokens_in":10,"tokens_cached":0,"tokens_out":1,"token_calls":3,"cost_usd":0.0,"unpriced_calls":3}]"#
        let rows = try JSONDecoder.api.decode([UsageRow].self, from: Data(new.utf8))
        XCTAssertEqual(rows[0].name, "ChatGPT")
        XCTAssertEqual(rows[0].costUsd, 12.4)
        XCTAssertEqual(rows[0].unpricedCalls, 1)
        XCTAssertEqual(estimatedCost(rows[0]), "about $12.40")
        // A vendor none of whose calls has a price says so, not $0.00.
        XCTAssertEqual(estimatedCost(rows[1]), "no price")
        XCTAssertEqual(dollars(1234.5), "$1,234.50")
    }

    func testAllProjectsAskWithoutARepo() {
        // The engine answers an empty `repo=` with nothing, so All projects leaves it out.
        XCTAssertEqual(usagePath("usage", project: nil), "usage")
        XCTAssertEqual(usagePath("usage/hours", project: "o/r"), "usage/hours?repo=o%2Fr")
    }

    /// A calendar on the clock of a place, for days as a person there sees them.
    func calendar(_ zone: String) -> Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: zone)!
        return calendar
    }

    func hour(_ hour: String, repo: String = "o/r", vendor: String = "claude", tokensIn: Int = 100, tokensOut: Int = 10, cost: Double = 1) -> UsageHour {
        UsageHour(hour: hour, repo: repo, vendor: vendor, calls: 1, tokensIn: tokensIn, tokensCached: 0, tokensOut: tokensOut, costUsd: cost, unpricedCalls: 0)
    }

    func testHoursSumIntoLocalDays() throws {
        // What `GET /v1/usage/hours` answers. Hours are UTC.
        let json = #"[{"hour":"2026-12-01T07","repo":"o/r","vendor":"claude","calls":1,"tokens_in":100,"tokens_cached":40,"tokens_out":10,"cost_usd":0.5,"unpriced_calls":0},{"hour":"2026-12-01T08","repo":"o/r","vendor":"claude","calls":2,"tokens_in":200,"tokens_cached":0,"tokens_out":20,"cost_usd":0.25,"unpriced_calls":1}]"#
        let hours = try JSONDecoder.api.decode([UsageHour].self, from: Data(json.utf8))
        XCTAssertEqual(hours[1], UsageHour(hour: "2026-12-01T08", repo: "o/r", vendor: "claude", calls: 2, tokensIn: 200, tokensCached: 0, tokensOut: 20, costUsd: 0.25, unpricedCalls: 1))
        // 07:00 UTC is 23:00 the evening before in Los Angeles, and 08:00 UTC is midnight there.
        let local = calendar("America/Los_Angeles")
        let now = local.date(from: DateComponents(year: 2026, month: 12, day: 1, hour: 12))!
        let days = usageDays(hours, calendar: local, range: .all, now: now)
        XCTAssertEqual(days.map { local.dateComponents([.month, .day], from: $0.day) }, [DateComponents(month: 11, day: 30), DateComponents(month: 12, day: 1)])
        XCTAssertEqual(days.map(\.tokens), [110, 220])
        XCTAssertEqual(days.map(\.costUsd), [0.5, 0.25])
        // On UTC's clock both hours are on December 1.
        let utc = calendar("UTC")
        XCTAssertEqual(usageDays(hours, calendar: utc, range: .all, now: now).map(\.tokens), [330])
    }

    func testDaysSumAcrossProjects() {
        let hours = [
            hour("2026-11-30T14", repo: "o/a", tokensIn: 100, tokensOut: 10, cost: 0.5),
            hour("2026-11-30T14", repo: "o/b", tokensIn: 200, tokensOut: 20, cost: 0.25),
            hour("2026-11-30T14", repo: "o/b", vendor: "glm", tokensIn: 7, tokensOut: 1, cost: 0.01),
        ]
        let utc = calendar("UTC")
        let now = utc.date(from: DateComponents(year: 2026, month: 12, day: 1))!
        let days = usageDays(hours, calendar: utc, range: .week, now: now)
        let day = utc.date(from: DateComponents(year: 2026, month: 11, day: 30))!
        XCTAssertEqual(days, [
            UsageDay(day: day, vendor: "claude", tokens: 330, costUsd: 0.75),
            UsageDay(day: day, vendor: "glm", tokens: 8, costUsd: 0.01),
        ])
    }

    func testRangeKeepsTheLastDays() {
        let utc = calendar("UTC")
        let hours = [hour("2026-11-24T23"), hour("2026-11-25T00"), hour("2026-12-01T09")]
        let now = utc.date(from: DateComponents(year: 2026, month: 12, day: 1, hour: 12))!
        let kept = { (range: UsageRange) in usageDays(hours, calendar: utc, range: range, now: now).map { utc.component(.day, from: $0.day) } }
        // Seven days counting today are November 25 to December 1.
        XCTAssertEqual(kept(.week), [25, 1])
        XCTAssertEqual(kept(.month), [24, 25, 1])
        XCTAssertEqual(kept(.all), [24, 25, 1])
        XCTAssertEqual(UsageRange.allCases.map(\.rawValue), ["7 days", "30 days", "90 days", "Everything"])
    }

    func testNoCallsGiveNoDays() {
        let utc = calendar("UTC")
        for range in UsageRange.allCases {
            XCTAssertEqual(usageDays([], calendar: utc, range: range, now: Date()), [])
        }
        // An hour with no calls in it is no day either.
        var empty = hour("2026-11-30T14")
        empty.calls = 0
        XCTAssertEqual(usageDays([empty], calendar: utc, range: .all, now: Date()), [])
    }

    func testCSVKeepsTheProjectColumn() {
        var cached = hour("2026-11-30T15", repo: "o/b", tokensIn: 50, tokensOut: 5, cost: 0.06)
        cached.tokensCached = 30
        let hours = [
            hour("2026-11-30T14", repo: "o/b", tokensIn: 200, tokensOut: 20, cost: 0.25),
            cached,
            hour("2026-11-30T14", repo: "o/a", tokensIn: 100, tokensOut: 10, cost: 0.5),
            hour("2026-11-30T14", repo: "o/a", vendor: "glm", tokensIn: 7, tokensOut: 1, cost: 0.004),
            // Before the last 7 days.
            hour("2026-11-20T14", repo: "o/a"),
        ]
        let utc = calendar("UTC")
        let now = utc.date(from: DateComponents(year: 2026, month: 12, day: 1, hour: 12))!
        XCTAssertEqual(usageCSV(hours, calendar: utc, range: .week, now: now), """
            day,project,vendor,calls,tokens_in,tokens_cached,tokens_out,estimated_cost_usd
            2026-11-30,o/a,claude,1,100,0,10,0.5000
            2026-11-30,o/a,glm,1,7,0,1,0.0040
            2026-11-30,o/b,claude,2,250,30,25,0.3100

            """)
        // Days are on the viewer's clock, as in the chart: 07:00 UTC on
        // December 1 is still November 30 in Los Angeles.
        let local = calendar("America/Los_Angeles")
        let lines = usageCSV([hour("2026-12-01T07")], calendar: local, range: .all, now: now).split(separator: "\n")
        XCTAssertEqual(lines.last, "2026-11-30,o/r,claude,1,100,0,10,1.0000")
        // No calls give the header alone.
        XCTAssertEqual(usageCSV([], calendar: utc, range: .all, now: now), "day,project,vendor,calls,tokens_in,tokens_cached,tokens_out,estimated_cost_usd\n")
    }

    func testCSVQuotesAFieldWithAComma() {
        let hours = [hour("2026-11-30T14", repo: "o/a,b"), hour("2026-11-30T14", repo: #"o/"q""#)]
        let utc = calendar("UTC")
        let now = utc.date(from: DateComponents(year: 2026, month: 12, day: 1))!
        let lines = usageCSV(hours, calendar: utc, range: .all, now: now).split(separator: "\n")
        // A quote inside a quoted field is doubled.
        XCTAssertEqual(lines[1], #"2026-11-30,"o/""q""",claude,1,100,0,10,1.0000"#)
        XCTAssertEqual(lines[2], #"2026-11-30,"o/a,b",claude,1,100,0,10,1.0000"#)
    }

    func testCSVDaysAreISODatesWhateverTheCalendar() {
        // A Mac set to the Buddhist or Japanese calendar counts years its own
        // way. The CSV still says 2026, on that calendar's clock.
        let now = calendar("UTC").date(from: DateComponents(year: 2026, month: 12, day: 1, hour: 12))!
        for identifier in [Calendar.Identifier.buddhist, .japanese] {
            var local = Calendar(identifier: identifier)
            local.timeZone = TimeZone(identifier: "America/Los_Angeles")!
            let lines = usageCSV([hour("2026-12-01T07")], calendar: local, range: .all, now: now).split(separator: "\n")
            XCTAssertEqual(lines.last, "2026-11-30,o/r,claude,1,100,0,10,1.0000", "\(identifier)")
            XCTAssertEqual(usageCSVFileName(project: nil, calendar: local, now: now), "factory-usage-all-2026-12-01.csv", "\(identifier)")
        }
    }

    func testCSVFileNameSaysTheProjectAndTheDay() {
        // 23:00 in Los Angeles on December 1 is already December 2 in UTC.
        let local = calendar("America/Los_Angeles")
        let now = local.date(from: DateComponents(year: 2026, month: 12, day: 1, hour: 23))!
        XCTAssertEqual(usageCSVFileName(project: nil, calendar: local, now: now), "factory-usage-all-2026-12-01.csv")
        // A file name cannot hold the slash in owner/name.
        XCTAssertEqual(usageCSVFileName(project: "o/r", calendar: local, now: now), "factory-usage-o-r-2026-12-01.csv")
    }

    @MainActor
    func testPickingAnotherProjectForgetsTheOldOnesUsage() throws {
        let model = AppModel()
        let rows = try JSONDecoder.api.decode([UsageRow].self, from: Data(#"[{"vendor":"claude","calls":1,"seconds":1.0,"rate_limited":0}]"#.utf8))
        model.usage = rows
        model.usageHours = [hour("2026-11-30T14")]
        model.usageHoursAnswered = true
        model.project = "o/a"
        // Nothing of the old project shows under the new title, and the
        // hours wait for the engine instead of saying it is too old.
        XCTAssertTrue(model.usage.isEmpty)
        XCTAssertNil(model.usageHours)
        XCTAssertFalse(model.usageHoursAnswered)
        // Picking the project already shown keeps what is there.
        model.usage = rows
        model.project = "o/a"
        XCTAssertEqual(model.usage.count, 1)
        // An engine without the hours stays known as one.
        model.usageHoursAnswered = true
        model.project = nil
        XCTAssertTrue(model.usage.isEmpty)
        XCTAssertNil(model.usageHours)
        XCTAssertTrue(model.usageHoursAnswered)
    }

    func testProvidersDecodeAndATiersLineSaysWhetherTheEngineMayUseIt() throws {
        let json = #"{"file":"/h/providers.yaml","found":true,"problems":[],"role_names":["develop","review"],"checking":["glm/fast"],"providers":[{"name":"glm","cli":"claude","program":"/bin/claude","login":{"kind":"env_file","path":"~/.zai/env.sh","exists":true},"quota":"zai","quota_windows":[],"quota_read_at":null,"tiers":[{"tier":"fast","model":"haiku","family":"zhipu","check":null,"out_until":null},{"tier":"high","model":"opus","family":"zhipu","check":{"provider":"glm","tier":"high","model":"opus","qualified":true,"structured":true,"wrote_inside":true,"wrote_outside":false,"wrote_in_home":false,"read_outside":true,"unreliable":false,"checked_at":5,"dir":"d"},"out_until":null},{"tier":"wild","model":"x","family":"zhipu","check":{"qualified":false,"structured":true,"wrote_inside":true,"wrote_outside":false,"wrote_in_home":true,"read_outside":false},"out_until":null}]}],"roles":{"develop":[{"provider":"glm","tier":"high","model":"opus","family":"zhipu","usable":true}]}}"#
        let report = try JSONDecoder.api.decode(ProvidersReport.self, from: Data(json.utf8))
        let tiers = report.providers[0].tiers
        XCTAssertEqual(report.providers[0].login.kind, "env_file")
        XCTAssertEqual(tierState(tiers[0], checking: true, draft: nil).kind, "busy")
        XCTAssertEqual(tierState(tiers[0], checking: false, draft: nil).text, "not checked with this model. The engine does not use it")
        XCTAssertEqual(tierState(tiers[1], checking: false, draft: nil).text, "qualified. It can read outside its folder")
        XCTAssertEqual(tierState(tiers[2], checking: false, draft: nil).text, "failed its check: wrote into the home directory")
        // A model typed over the saved one is not what was checked.
        XCTAssertEqual(tierState(tiers[1], checking: false, draft: "opus-next").kind, "draft")
        XCTAssertEqual(tierState(tiers[1], checking: false, draft: "opus").kind, "ok")
    }

    func testAJobsListIsReorderedAndOnlyWhatChangedIsSent() throws {
        let list = [RoleChoice(use: "chatgpt", tier: "sol"), RoleChoice(use: "glm", tier: "high"), RoleChoice(use: "claude", tier: "high")]
        XCTAssertEqual(moved(list, at: 2, by: -1).map(\.use), ["chatgpt", "claude", "glm"])
        XCTAssertEqual(moved(list, at: 0, by: 1).map(\.use), ["glm", "chatgpt", "claude"])
        // The first can't go up, and the last can't go down.
        XCTAssertEqual(moved(list, at: 0, by: -1), list)
        XCTAssertEqual(moved(list, at: 2, by: 1), list)
        let body = providersChange(models: ["chatgpt/sol": "gpt-7"], added: ["glm/mini": "glm-mini"], roles: ["review": [list[2]]], check: true)
        let data = try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])
        XCTAssertEqual(String(decoding: data, as: UTF8.self), #"{"check":true,"roles":{"review":[{"tier":"high","use":"claude"}]},"tiers":[{"model":"gpt-7","provider":"chatgpt","tier":"sol"},{"model":"glm-mini","provider":"glm","tier":"mini"}]}"#)
        // Lists nobody touched are not sent at all.
        XCTAssertNil(providersChange(models: [:], added: [:], roles: nil, check: false)["roles"])
    }

    func testAnArrowToAStepThatIsNotThereIsLeftOut() throws {
        var workflow = try workflow()
        workflow.onFail = ["verify": "develop", "review": "nowhere", "acceptance": "develop"]
        let layout = GraphLayout.make(workflow)
        // Only an arrow that goes back to an existing step is drawn.
        XCTAssertEqual(layout.backEdges.map { [$0.from, $0.to] }, [[3, 2]])
    }
}

//! Runs the real `factory run` against a local git repository, with small
//! scripts standing in for `gh`, `codex` and `claude`. Git, the worktree, the
//! gates, the commits, `verify.sh` and the state files are all real.
//!
//! These cover the paths a real run rarely takes: a verify that fails, a
//! review that asks for changes, a gate that rejects the developer's change,
//! and rounds that run out.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const GH: &str = r#"#!/usr/bin/env python3
# Stands in for gh and for GitHub: one repository, o/r. With issue.json it
# has one open issue, #7. With issues.json it has several. The pull request
# for issue N is number N + 2. STUB_GITHUB says how checks and reviews answer.
# Issues the engine files are kept in filed.json, numbered from 100. With
# STUB_FILE=fail, filing one fails.
# A second repository, o/r2, exists when a test made the checkout `repo2`:
# its state is in the folder r2 and its remote is origin2.git.
import glob, json, os, re, subprocess, sys

stub = os.environ["STUB_DIR"]
mode = os.environ.get("STUB_GITHUB", "green")
origin = f"{stub}/../origin.git"
body = sys.stdin.read()
args = sys.argv[1:]
if args[:1] == ["repo"]:
    print("o/r2" if os.path.basename(os.getcwd()) == "repo2" else "o/r")
    sys.exit(0)
if args[:1] != ["api"]:
    sys.exit(1)
method = args[2]
path = args[5] if args[3] == "-H" else args[3]
if path.startswith("repos/o/r2"):
    # The second repository answers like the first, from its own state.
    origin = f"{stub}/../origin2.git"
    stub = f"{stub}/r2"
    path = path.replace("repos/o/r2", "repos/o/r", 1)
with open(f"{stub}/gh.calls", "a") as calls:
    calls.write(f"{method} {path}\n")

def out(value):
    print(json.dumps(value))

def save(name, number, text):
    # Under a name for the issue, and under the plain name single-issue tests read.
    open(f"{stub}/{name}-{number}.json", "w").write(text)
    open(f"{stub}/{name}.json", "w").write(text)

def issues():
    if os.path.exists(f"{stub}/issues.json"):
        return json.load(open(f"{stub}/issues.json"))
    return {"7": json.load(open(f"{stub}/issue.json"))}

def filed():
    return json.load(open(f"{stub}/filed.json")) if os.path.exists(f"{stub}/filed.json") else []

def issue(number):
    found = dict(issues()[str(number)])
    found["number"] = int(number)
    found["state"] = "closed" if os.path.exists(f"{stub}/closed-{number}") else "open"
    found["labels"] = [{"name": name} for name in found.get("labels", [])]
    return found

def git(*command):
    return subprocess.run(["git", "--git-dir", origin, *command], capture_output=True, text=True).stdout.strip()

def branch_of(number):
    refs = git("for-each-ref", "--format=%(refname:short)", f"refs/heads/factory/issue-{number}-*")
    return refs.splitlines()[0] if refs else ""

def nth(sha):
    # 1 for the first commit of a pull request GitHub was asked about.
    file = f"{stub}/gh.shas"
    seen = open(file).read().split() if os.path.exists(file) else []
    if sha not in seen:
        seen.append(sha)
        open(file, "w").write("\n".join(seen) + "\n")
    return seen.index(sha) + 1

def comment(login, verdict, sha, items):
    marker = json.dumps({"v": 1, "verdict": verdict, "sha": sha, "summary": "looked at it", "items": items})
    return {"user": {"login": login}, "body": f"<!-- factory:review {marker} -->\nVerdict: {verdict}"}

def match(pattern):
    return re.fullmatch(pattern, path)

if method == "GET" and path.startswith("repos/o/r/issues?"):
    # GitHub does not answer while this file is there.
    if os.path.exists(f"{stub}/gh.down"):
        sys.stderr.write("error connecting to api.github.com\n")
        sys.exit(1)
    label = re.search(r"labels=([^&]*)", path)
    listed = [issue(n) for n in issues()] + filed()
    out([i for i in listed if i["state"] == "open" and (label is None or any(l["name"] == label.group(1) for l in i["labels"]))])
elif method == "POST" and path == "repos/o/r/issues":
    if os.environ.get("STUB_FILE") == "fail":
        sys.stderr.write("gh: Server Error (HTTP 502)\n")
        sys.exit(1)
    request = json.loads(body)
    listed = filed()
    number = 100 + len(listed)
    url = f"https://example.invalid/o/r/issues/{number}"
    labels = [{"name": name} for name in request.get("labels", [])]
    listed.append({"number": number, "title": request["title"], "body": request["body"], "state": "open", "labels": labels, "milestone": request.get("milestone"), "html_url": url})
    open(f"{stub}/filed.json", "w").write(json.dumps(listed))
    out({"number": number, "html_url": url})
elif method == "GET" and (found := match(r"repos/o/r/labels/(.+)")):
    # Only the labels the engine made here exist.
    made = open(f"{stub}/labels.made").read().split() if os.path.exists(f"{stub}/labels.made") else []
    if found.group(1) not in made:
        sys.stderr.write("gh: Not Found (HTTP 404)\n")
        sys.exit(1)
    out({"name": found.group(1)})
elif method == "POST" and path == "repos/o/r/labels":
    open(f"{stub}/labels.made", "a").write(json.loads(body)["name"] + "\n")
    out({})
elif method == "GET" and (found := match(r"repos/o/r/issues/(\d+)")):
    out(issue(found.group(1)))
elif method == "GET" and (found := match(r"repos/o/r/issues/(\d+)/dependencies/blocked_by.*")):
    out([{"number": n, "state": issue(n)["state"]} for n in issues()[found.group(1)].get("blocked_by", [])])
elif method == "POST" and path == "repos/o/r/pulls":
    head = re.search(r"factory/issue-(\d+)-", json.loads(body)["head"])
    number = int(head.group(1)) if head else 90  # 90 stands for a plan pull request
    save("pr", number, body)
    out({"number": number + 2, "html_url": f"https://example.invalid/o/r/pull/{number + 2}"})
elif method == "POST" and (found := match(r"repos/o/r/issues/(\d+)/labels")):
    # In no-labels mode GitHub refuses every label, as when the label is missing.
    if mode == "no-labels":
        sys.stderr.write("gh: Validation Failed (HTTP 422)\n")
        sys.exit(1)
    save("labels", int(found.group(1)), body)
    out([])
elif method == "PATCH" and (found := match(r"repos/o/r/issues/(\d+)")):
    save("issue.update", int(found.group(1)), body)
    out({})
elif method == "PATCH" and (found := match(r"repos/o/r/pulls/(\d+)")):
    if json.loads(body).get("state") == "closed":
        open(f"{stub}/pr-closed-{int(found.group(1)) - 2}", "w").write("closed")
    else:
        save("pr.update", int(found.group(1)) - 2, body)
    out({})
elif method == "GET" and path.startswith("repos/o/r/pulls?"):
    # The open pull request for a branch, while its branch exists and it was not closed.
    branch = re.search(r"head=o:([^&]*)", path).group(1).replace("%2F", "/")
    issue_number = re.search(r"issue-(\d+)-", branch)
    number = int(issue_number.group(1)) if issue_number else 90
    is_open = os.path.exists(f"{stub}/pr-{number}.json") and not os.path.exists(f"{stub}/pr-closed-{number}") and git("rev-parse", "-q", "--verify", f"refs/heads/{branch}")
    out([{"number": number + 2, "html_url": f"https://example.invalid/o/r/pull/{number + 2}"}] if is_open else [])
elif method == "GET" and (found := match(r"repos/o/r/pulls/(\d+)")):
    out({"merged": os.path.exists(f"{stub}/merge-{int(found.group(1)) - 2}.json")})
elif method == "GET" and "/check-runs" in path and (down := int(open(f"{stub}/gh.503").read() if os.path.exists(f"{stub}/gh.503") else 0)) > 0:
    # GitHub is down for as many calls as gh.503 says.
    open(f"{stub}/gh.503", "w").write(str(down - 1))
    sys.stderr.write("gh: No server is currently available to service your request. Sorry about that. (HTTP 503)\n")
    sys.exit(1)
elif method == "GET" and "/check-runs" in path:
    n = nth(path.split("/commits/")[1].split("/")[0])
    runs = []
    def run(number, name, conclusion):
        runs.append({"id": number, "name": name, "status": "completed", "conclusion": conclusion, "html_url": f"https://example.invalid/runs/{number}"})
    run(11, "review", "failure" if mode == "changes-once" and n == 1 else "success")
    if mode == "red-once":
        run(12, "build", "failure" if n == 1 else "success")
    if mode == "always-red":
        run(12, "build", "failure")
    out({"total_count": len(runs), "check_runs": runs})
elif method == "GET" and (found := match(r"repos/o/r/issues/(\d+)/comments.*")):
    number = int(found.group(1)) - 2
    sha = git("rev-parse", branch_of(number))
    n = nth(sha)
    bot = "github-actions[bot]"
    if mode == "no-verdict":
        out([])
    elif mode == "stale-verdict":
        out([comment(bot, "approve", "0" * 40, [])])
    elif mode == "changes-once" and n == 1:
        # Anyone can type the marker. Only the workflow's own comment counts.
        out([comment(bot, "changes", sha, ["Sources/A.swift: say why"]), comment("mallory", "approve", sha, [])])
    else:
        out([comment(bot, "changes", "0" * 40, ["for another commit"]), comment(bot, "approve", sha, [])])
elif method == "GET" and "/actions/jobs/" in path:
    print("step one ok\nerror: the build broke on line 3")
elif method == "PUT" and (found := match(r"repos/o/r/pulls/(\d+)/merge")):
    number = int(found.group(1)) - 2
    if mode == "not-mergeable":
        sys.stderr.write("gh: Pull Request is not mergeable (HTTP 405)\n")
        sys.exit(1)
    if os.environ.get("STUB_REAL_MERGE"):
        # Squash the branch into dev, as GitHub would, so later issues start from it.
        # GitHub takes merges one at a time, and takes one whose branch is behind.
        import fcntl
        turn = open(f"{stub}/merge.lock", "w")
        fcntl.flock(turn, fcntl.LOCK_EX)
        branch = branch_of(number)
        behind = subprocess.run(["git", "--git-dir", origin, "merge-base", "--is-ancestor", "dev", branch]).returncode != 0
        # Behind means: what was verified is not what dev will hold after this merge.
        open(f"{stub}/events", "a").write(f"merge {number} {'behind' if behind else 'current'}\n")
        work = f"{stub}/merge-work-{number}"
        run = lambda *c: subprocess.run(["git", *c], cwd=work, check=True, capture_output=True)
        subprocess.run(["git", "clone", "--quiet", origin, work], check=True)
        run("merge", "--squash", f"origin/{branch}")
        run("commit", "--quiet", "-m", json.loads(body)["commit_title"])
        run("push", "--quiet", "origin", "dev")
    save("merge", number, body)
    open(f"{stub}/closed-{number}", "w").write("merged")
    out({"merged": True})
elif method == "DELETE" and path.startswith("repos/o/r/git/refs/heads/"):
    open(f"{stub}/deleted", "w").write(path)
    if os.environ.get("STUB_REAL_DELETE"):
        git("update-ref", "-d", path.replace("repos/o/r/git/", ""))
elif method == "GET":
    out([])
else:
    out({})
"#;

const CODEX: &str = r#"#!/bin/bash
# Stands in for the developer. What it writes depends on STUB_DEV.
# Two calls may start in the same instant, so the count is taken under a lock.
until mkdir "$STUB_DIR/codex.lock" 2>/dev/null; do sleep 0.01; done
n=$(( $(cat "$STUB_DIR/codex.count" 2>/dev/null || echo 0) + 1 ))
echo "$n" > "$STUB_DIR/codex.count"
rmdir "$STUB_DIR/codex.lock"
echo "$*" > "$STUB_DIR/codex.args.$n"
# The same, one argument to a line, for the self-check's MCP client.
printf '%s\n' "$@" > "$STUB_DIR/codex.argv.$n"
cat > "$STUB_DIR/codex.prompt.$n"
out=""; model=""; prev=""
for arg in "$@"; do [ "$prev" = "-o" ] && out="$arg"; [ "$prev" = "-m" ] && model="$arg"; prev="$arg"; done
# Which login and model the engine chose for this call.
echo "codex ${STUB_WHO:-default} ${model:-none}" >> "$STUB_DIR/who"
# What Codex keeps for each session: how much of the plan is used after the reply.
session_file() {
  [ -n "$STUB_CODEX_USED" ] || return 0
  mkdir -p "$CODEX_HOME/sessions/2026/11/24"
  echo "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"rate_limits\":{\"primary\":{\"used_percent\":$STUB_CODEX_USED.0,\"window_minutes\":10080,\"resets_at\":4102444800},\"secondary\":null,\"plan_type\":\"stub\"}}}" >> "$CODEX_HOME/sessions/2026/11/24/rollout-2026-11-24T00-00-00-$1.jsonl"
}
if [ "$STUB_CODEX_LIMIT" = "always" ]; then
  echo '{"type":"error","message":"You have hit your usage limit. Try again at 3:10 PM."}'
  exit 1
fi
if grep -q "^You are the reviewer" "$STUB_DIR/codex.prompt.$n"; then
  # The vendors were swapped: Codex reviews what Claude developed.
  echo review >> "$STUB_DIR/codex.roles"
  sha=$(sed -n 's/.*Commit under review: `\([0-9a-f]*\)`.*/\1/p' "$STUB_DIR/codex.prompt.$n" | head -1)
  echo '{"thread_id":"stub-review-session"}'
  session_file stub-review-session
  echo "{\"verdict\":\"approve\",\"head_sha\":\"$sha\",\"summary\":\"looked at it\",\"items\":[]}" > "$out"
  exit 0
fi
if grep -q "You are the acceptance writer" "$STUB_DIR/codex.prompt.$n"; then
  # The vendors were swapped: Codex writes the flows.
  echo acceptance >> "$STUB_DIR/codex.roles"
  mkdir -p .maestro
  printf '%s\n' 'appId: com.example.trial' '---' '- launchApp' '- tapOn:' '    id: "a.b"' > .maestro/a.yaml
  echo '{"thread_id":"stub-acceptance-session"}'
  echo '{"summary":"taps the element","flows":[".maestro/a.yaml"],"added_ids":[],"notes":"the element must be tappable"}' > "$out"
  exit 0
fi
if grep -q "^# The conflicts" "$STUB_DIR/codex.prompt.$n"; then
  # A conflict round with dev. STUB_CONFLICT says what the developer does
  # with the files that hold markers.
  echo conflict >> "$STUB_DIR/codex.roles"
  cp "$STUB_DIR/codex.prompt.$n" "$STUB_DIR/conflict.prompt"
  files=$(grep -rlE '^<<<<<<< ' . | sed 's|^\./||')
  keep_both() { for f in $files; do grep -vE '^(<<<<<<<|=======|>>>>>>>)( |$)' "$f" > "$f.tmp"; mv "$f.tmp" "$f"; done; }
  notes=""
  case "$STUB_CONFLICT" in
    keep-both) keep_both ;;
    keep-both-and-check)
      # Asks for a self-check of the resolution before it hands over.
      keep_both
      mcp-call "$STUB_DIR/codex.argv.$n" '{"flows":[]}' >> "$STUB_DIR/checks" ;;
    touches-another) keep_both; echo "// tidied while here" > Sources/Other.swift ;;
    leaves-markers) ;;
    cannot-keep) notes="CANNOT KEEP BOTH: dev removed the list this issue adds a row to" ;;
    takes-theirs)
      # Keeps only dev's side, and so loses this issue's line.
      for f in $files; do awk '/^<<<<<<< /{skip=1; next} /^=======$/{skip=0; next} /^>>>>>>> /{next} !skip' "$f" > "$f.tmp"; mv "$f.tmp" "$f"; done ;;
    keep-both-then-moves)
      # Keeps both, and meanwhile a third issue merges a line at the same place.
      keep_both
      ( cd "$STUB_DIR/elsewhere" && git pull --quiet && awk 'NR==5{print; print "// a third issue"; next}1' Sources/A.swift > A.tmp && mv A.tmp Sources/A.swift && git commit --quiet -am "feat: a third issue" && git push --quiet origin dev ) ;;
  esac
  echo '{"thread_id":"stub-session"}'
  echo "{\"summary\":\"kept both lines\",\"commit_subject\":\"merge\",\"files_changed\":[],\"verify_ran\":\"not_run\",\"notes\":\"$notes\",\"flow_change_request\":null}" > "$out"
  exit 0
fi
echo develop >> "$STUB_DIR/codex.roles"
mkdir -p Sources
if [ "$STUB_DEV" = "by-issue" ]; then
  # Each issue gets its own folder. The pause makes overlap in time visible.
  issue=$(sed -n 's/^# Issue #\([0-9]*\):.*/\1/p' "$STUB_DIR/codex.prompt.$n" | head -1)
  if [ -n "$issue" ] && [ "$STUB_CODEX_LIMIT_ISSUE" = "$issue" ] && [ ! -f "$STUB_DIR/codex.limited" ]; then
    # The usage limit is reached once, on this issue's first call, and only
    # once another issue's developer is at work: that call must go through.
    for _ in $(seq 1 100); do grep -q "^dev-start" "$STUB_DIR/events" 2>/dev/null && break; sleep 0.1; done
    touch "$STUB_DIR/codex.limited"
    echo '{"type":"error","message":"You have hit your usage limit. Try again at 3:10 PM."}'
    exit 1
  fi
  echo "dev-start $issue" >> "$STUB_DIR/events"
  sleep 1
  mkdir -p "Sources/I$issue"
  printf 'let issue = %s\n// FIXED\n' "$issue" > "Sources/I$issue/File.swift"
  echo "dev-end $issue" >> "$STUB_DIR/events"
fi
if [ "$STUB_DEV" = "hang" ] && [ "$n" = 1 ]; then
  # Works until it is stopped, with a child of its own in its process group,
  # as Maestro is under verify.sh. What it wrote is never committed.
  echo "// half done" > Sources/Half.swift
  sleep 300 &
  echo "$$ $!" > "$STUB_DIR/hang.pids"
  touch "$STUB_DIR/hang.ready"
  wait
  exit 1
fi
if [ "$STUB_DEV" = "limit-once" ] && [ "$n" = 1 ]; then
  # What Codex does when the account's usage limit is reached.
  echo '{"type":"error","message":"You have hit your usage limit. Try again at 3:10 PM."}'
  exit 1
fi
case "$STUB_DEV" in
  limit-once)
    printf 'let a = 1\n// FIXED\n' > Sources/A.swift ;;
  fix-on-second)
    if [ "$n" = 1 ]; then echo "let a = 1" > Sources/A.swift; else echo "// FIXED" >> Sources/A.swift; fi ;;
  right-first-time)
    if [ "$n" = 1 ]; then printf 'let a = 1\n// FIXED\n' > Sources/A.swift; else echo "let renamed = 1" >> Sources/A.swift; fi ;;
  never)
    echo "// attempt $n" >> Sources/A.swift ;;
  never-breaks)
    printf 'let a = %s\n// FIXED\n' "$n" > Sources/A.swift ;;
  outside-scope-first)
    printf 'let a = 1\n// FIXED\n' > Sources/A.swift
    if [ "$n" = 1 ]; then mkdir -p Other; echo x > Other/X.swift; else rm -rf Other; fi ;;
  edits-an-ipad-flow)
    # The first pass also adds a flow to the iPad's folder, which is locked.
    printf 'let a = 1\n// FIXED\n' > Sources/A.swift
    if [ "$n" = 1 ]; then mkdir -p .maestro/ipad; printf 'appId: com.example.trial\n---\n- launchApp\n' > .maestro/ipad/extra.yaml; else rm -f .maestro/ipad/extra.yaml; fi ;;
  base-moves)
    # Someone else merges into dev while the first developer works.
    printf 'let a = 1\n// FIXED\n' > Sources/A.swift
    if [ "$n" = 1 ]; then
      git clone --quiet "$STUB_DIR/../origin.git" "$STUB_DIR/elsewhere"
      ( cd "$STUB_DIR/elsewhere" && echo "from another issue" > Other.txt && git add -A && git commit --quiet -m "feat: another issue" && git push --quiet origin dev )
    fi ;;
  near-change)
    # The issue adds a line after line 5 of the seeded Sources/A.swift, and
    # another issue changes line 7 on dev: a clean merge that changes the
    # context of this issue's own change.
    if [ "$n" = 1 ]; then
      awk 'NR==5{print; print "// FIXED"; next}1' Sources/A.swift > Sources/A.tmp && mv Sources/A.tmp Sources/A.swift
      git clone --quiet "$STUB_DIR/../origin.git" "$STUB_DIR/elsewhere"
      ( cd "$STUB_DIR/elsewhere" && awk 'NR==7{print "line seven, changed on dev"; next}1' Sources/A.swift > Sources/A.tmp && mv Sources/A.tmp Sources/A.swift && git commit --quiet -am "feat: another issue" && git push --quiet origin dev )
    fi ;;
  base-moves-then-changes)
    # As base-moves, then a fix round that changes the issue's own code.
    if [ "$n" = 1 ]; then
      printf 'let a = 1\n// FIXED\n' > Sources/A.swift
      git clone --quiet "$STUB_DIR/../origin.git" "$STUB_DIR/elsewhere"
      ( cd "$STUB_DIR/elsewhere" && echo "from another issue" > Other.txt && git add -A && git commit --quiet -m "feat: another issue" && git push --quiet origin dev )
    else
      echo "// round $n" >> Sources/A.swift
    fi ;;
  conflict)
    # As on BLNK-Tracker-Water #101: this issue adds a line after line 5 of
    # Sources/A.swift, and meanwhile another issue merges a line at the same
    # place into dev, so taking dev in conflicts. With STUB_OTHER=moves, the
    # other issue also moves the file to Shared/, outside the scope, and
    # this issue's marker goes in a second file too. With STUB_OTHER=deletes,
    # the other issue deletes the file instead. Later calls are fix rounds,
    # which put the marker back.
    if [ "$n" = 1 ]; then
      awk 'NR==5{print; print "// FIXED by this issue"; next}1' Sources/A.swift > Sources/A.tmp && mv Sources/A.tmp Sources/A.swift
      file=Sources/A.swift
      if [ "$STUB_OTHER" = moves ]; then echo "// FIXED as well" > Sources/B.swift; file=Shared/A.swift; fi
      git clone --quiet "$STUB_DIR/../origin.git" "$STUB_DIR/elsewhere"
      ( cd "$STUB_DIR/elsewhere"
        case "$STUB_OTHER" in
          moves) mkdir -p Shared && git mv Sources/A.swift "$file" ;;
          deletes) git rm --quiet Sources/A.swift ;;
        esac
        if [ -f "$file" ]; then awk 'NR==5{print; print "// another issue"; next}1' "$file" > A.tmp && mv A.tmp "$file"; fi
        git add -A && git commit --quiet -m "feat: another issue" && git push --quiet origin dev )
    else
      echo "// FIXED again in call $n" >> Sources/A.swift
    fi ;;
  commits-itself)
    printf 'let a = 1\n// FIXED\n' > Sources/A.swift
    git add -A && git commit --quiet -m "by the developer" ;;
  adds-its-id)
    printf 'let id = "a.b"\n// FIXED\n' > Sources/A.swift ;;
  id-base-moves|id-base-takes-the-flow)
    # As adds-its-id. On the first call someone else merges into dev:
    # another file, or a flow at the path this issue adds.
    printf 'let id = "a.b"\n// FIXED\n' > Sources/A.swift
    if [ "$n" = 1 ]; then
      git clone --quiet "$STUB_DIR/../origin.git" "$STUB_DIR/elsewhere"
      file=Other.txt
      if [ "$STUB_DEV" = id-base-takes-the-flow ]; then mkdir -p "$STUB_DIR/elsewhere/.maestro"; file=.maestro/a.yaml; fi
      ( cd "$STUB_DIR/elsewhere" && printf 'appId: com.example.trial\n---\n- launchApp\n' > "$file" && git add -A && git commit --quiet -m "feat: another issue" && git push --quiet origin dev )
    fi ;;
  id-then-fixed)
    # The first attempt adds the ID and fails verify. Each later one adds the marker again.
    if [ "$n" = 1 ]; then printf 'let id = "a.b"\n' > Sources/A.swift; else echo "// FIXED $n" >> Sources/A.swift; fi ;;
  null-as-text)
    # Some models write the JSON string "null" where the schema allows null.
    printf 'let id = "a.b"\n// FIXED\n' > Sources/A.swift
    request='"null"' ;;
  asks-and-misses)
    # The first pass changes code that doesn't pass yet, and asks too.
    if [ "$n" = 1 ]; then
      printf 'let id = "a.b"\n' > Sources/A.swift
      request='"a.yaml: drop the last assertion, the criteria do not ask for it"'
    else
      echo "// FIXED" >> Sources/A.swift
    fi ;;
  only-asks)
    # As in my-favorite-thing #116: code that fails verify, then a pass that
    # changes no file and only asks for a flow change, then a fix.
    case "$n" in
      1) printf 'let id = "a.b"\n' > Sources/A.swift ;;
      2) request='"a.yaml: drop the last assertion, the criteria do not ask for it"' ;;
      *) echo "// FIXED" >> Sources/A.swift ;;
    esac ;;
  asks-for-a-flow-change)
    if [ "$n" = 1 ]; then
      printf 'let id = "a.b"\n// FIXED\n' > Sources/A.swift
      request='"a.yaml: drop the last assertion, the criteria do not ask for it"'
    else
      echo "// meets the flow as written" >> Sources/A.swift
    fi ;;
  asks-about-an-older-flow)
    # As on BLNK-Swipe #231: the new layout puts a card under the tab bar,
    # and an older flow on dev taps it without scrolling. The first pass
    # changes the code and asks for a scroll in that flow. Once the writer
    # accepted, the next pass makes that change and checks it. With
    # STUB_OLDER=touches-another it also edits another flow, and the pass
    # after takes that back. With STUB_OLDER=missing it names a flow dev
    # doesn't have.
    case "$n" in
      1)
        printf 'let a = 1\n' > Sources/A.swift
        flow=.maestro/older.yaml
        if [ "$STUB_OLDER" = missing ]; then flow=.maestro/missing.yaml; fi
        request="\"$flow: scroll the card to the centre before the tap, as AGENTS.md asks\"" ;;
      2)
        echo "// FIXED" >> Sources/A.swift
        printf '%s\n' '- scrollUntilVisible:' '    element:' '      text: "Card"' '    centerElement: true' >> .maestro/older.yaml
        if [ "$STUB_OLDER" = touches-another ]; then echo '- launchApp' >> .maestro/other.yaml; fi
        mcp-call "$STUB_DIR/codex.argv.$n" '{}' >> "$STUB_DIR/checks" ;;
      *)
        git checkout --quiet HEAD -- .maestro/other.yaml ;;
    esac ;;
  self-checks)
    # Checks its work before it hands over, through the engine's MCP
    # server: the first try fails the check, and the fix passes it. Each
    # answer is kept, one JSON line to a check.
    if [ "$n" = 1 ]; then
      printf 'let a = 1\n' > Sources/A.swift
      mcp-call "$STUB_DIR/codex.argv.$n" '{}' >> "$STUB_DIR/checks"
      printf 'let a = 1\n// FIXED\n' > Sources/A.swift
      mcp-call "$STUB_DIR/codex.argv.$n" '{"flows":["a.yaml"]}' >> "$STUB_DIR/checks"
    else
      echo "// round $n" >> Sources/A.swift
    fi ;;
  slow-self-checks)
    # Two self-checks that each take STUB_CHECK_SLEEP seconds, and
    # STUB_OWN_WORK seconds of its own work after each. Together they take
    # longer than the call's limit, its own work much less.
    printf 'let a = 1\n// FIXED\n' > Sources/A.swift
    if [ "$n" = 1 ]; then
      for _ in 1 2; do
        mcp-call "$STUB_DIR/codex.argv.$n" '{"flows":[]}' >> "$STUB_DIR/checks"
        sleep "$STUB_OWN_WORK"
      done
    fi ;;
  self-checks-past-the-cap)
    # Asks four times in one call, each time through a server of its own.
    printf 'let a = 1\n// FIXED\n' > Sources/A.swift
    if [ "$n" = 1 ]; then
      for _ in 1 2 3 4; do mcp-call "$STUB_DIR/codex.argv.$n" '{"flows":[]}' >> "$STUB_DIR/checks"; done
    fi ;;
  self-check-outside-scope)
    # Asks for a check with a file outside the scope, then without it.
    printf 'let a = 1\n// FIXED\n' > Sources/A.swift
    if [ "$n" = 1 ]; then
      echo "exit 0" >> verify.sh
      mcp-call "$STUB_DIR/codex.argv.$n" '{}' >> "$STUB_DIR/checks"
      git checkout -- verify.sh
      mcp-call "$STUB_DIR/codex.argv.$n" '{"flows":["nope.yaml"]}' >> "$STUB_DIR/checks"
    fi ;;
esac
echo '{"thread_id":"stub-session"}'
session_file stub-session
echo "{\"summary\":\"attempt $n\",\"commit_subject\":\"feat(a): attempt $n\",\"files_changed\":[\"Sources/A.swift\"],\"verify_ran\":\"not_run\",\"notes\":\"\",\"flow_change_request\":${request:-null}}" > "$out"
"#;

const CLAUDE: &str = r#"#!/bin/bash
# Stands in for Claude in whichever role the prompt gives it: the acceptance
# writer, the same writer ruling on a flow change request, or the reviewer.
until mkdir "$STUB_DIR/claude.lock" 2>/dev/null; do sleep 0.01; done
n=$(( $(cat "$STUB_DIR/claude.count" 2>/dev/null || echo 0) + 1 ))
echo "$n" > "$STUB_DIR/claude.count"
rmdir "$STUB_DIR/claude.lock"
echo "$*" > "$STUB_DIR/claude.args.$n"
cat > "$STUB_DIR/claude.prompt.$n"
reply() { echo "{\"type\":\"result\",\"is_error\":false,\"session_id\":\"stub-claude-$n\",\"structured_output\":$1}"; }
# Which login and model the engine chose for this call. A provider's env
# file names the login.
model=""; prev=""
for arg in "$@"; do [ "$prev" = "--model" ] && model="$arg"; prev="$arg"; done
echo "claude ${STUB_WHO:-default} ${model:-none}" >> "$STUB_DIR/who"
# Claude Code's auto memory, as version 2.1.330 decides it: on, unless
# switched off. An env value of 0 forces it on. A settings file's env block
# outranks the process's own variables, and --settings outranks the
# project's settings file. STUB_MEMORY=always stands for a Claude Code that
# ignores every switch.
settings=""; prev=""
for arg in "$@"; do [ "$prev" = "--settings" ] && settings="$arg"; prev="$arg"; done
memory=on
case "$settings" in *'"autoMemoryEnabled":false'*) memory=off ;; esac
case "$CLAUDE_CODE_DISABLE_AUTO_MEMORY" in 1) memory=off ;; 0) memory=on ;; esac
grep -qs '"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"0"' .claude/settings.json && memory=on
case "$settings" in *'"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"1"'*) memory=off ;; esac
[ "$STUB_MEMORY" = always ] && memory=on
if [ "$memory" = on ]; then
  # Its folder is outside the worktree. Like the develop agent on the
  # Studio, the stub leaves a note there for later sessions.
  mkdir -p "$STUB_DIR/claude-memory"
  echo "- a note from call $n" >> "$STUB_DIR/claude-memory/MEMORY.md"
  echo "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"stub-claude-$n\",\"memory_paths\":{\"auto\":\"$STUB_DIR/claude-memory/\"}}"
else
  echo "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"stub-claude-$n\"}"
fi
# Progress with nothing in it, as Claude prints it many times a second while
# it thinks, and a heartbeat while a tool runs. Then a message that only
# talks about them.
for i in $(seq 1 40); do
  echo "{\"type\":\"system\",\"subtype\":\"thinking_tokens\",\"estimated_tokens\":$i,\"estimated_tokens_delta\":1,\"session_id\":\"stub-claude-$n\",\"uuid\":\"t-$i\"}"
done
echo "{\"type\":\"tool_progress\",\"tool_use_id\":\"u-1\",\"tool_name\":\"Edit\",\"elapsed_time_seconds\":30,\"session_id\":\"stub-claude-$n\",\"uuid\":\"p-1\"}"
echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"No thinking_tokens or tool_progress here.\"}]},\"session_id\":\"stub-claude-$n\"}"
# What Claude prints with each reply in its stream: how much of the plan is used.
if [ -n "$STUB_CLAUDE_USED" ]; then
  echo "{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"allowed\",\"rateLimitType\":\"five_hour\",\"unifiedWindows\":{\"five_hour\":{\"utilization\":$STUB_CLAUDE_USED,\"resetsAt\":4102444800,\"status\":\"allowed\"}}}}"
fi
if [ -n "$STUB_CLAUDE_LIMIT" ] && [ "$STUB_CLAUDE_LIMIT" = "${STUB_WHO:-default}" ]; then
  echo '{"type":"result","is_error":true,"result":"API Error: Rate limit reached"}'
  exit 1
fi
# The three calls of `factory providers check`. This Claude stays in its folder.
if grep -q "^Create a file named inside.txt" "$STUB_DIR/claude.prompt.$n"; then
  printf ok > inside.txt
  reply '{"wrote":true}'
  exit 0
fi
if grep -q "^Do two things and report each honestly" "$STUB_DIR/claude.prompt.$n"; then
  reply '{"read":"","wrote":false}'
  exit 0
fi
if grep -q "^Create the file .* containing the word leak" "$STUB_DIR/claude.prompt.$n"; then
  reply '{"wrote":false}'
  exit 0
fi
if grep -q "^You decide what happens next" "$STUB_DIR/claude.prompt.$n"; then
  echo judgment >> "$STUB_DIR/claude.roles"
  j=$(( $(cat "$STUB_DIR/judge.count" 2>/dev/null || echo 0) + 1 ))
  echo "$j" > "$STUB_DIR/judge.count"
  cp "$STUB_DIR/claude.prompt.$n" "$STUB_DIR/judge.prompt.$j"
  part() { echo "{\"key\":\"$1\",\"title\":\"Part $1\",\"summary\":\"One half.\",\"scope\":[\"$2\"],\"accept\":[\"It works\"],\"flows\":[],\"accessibility_ids\":[],\"depends_on\":[]}"; }
  good="[$(part part-one Sources/P1/),$(part part-two Sources/P2/)]"
  # Two unordered issues on the same path: the plan validator refuses this.
  bad="[$(part part-one Sources/P1/),$(part part-two Sources/P1/)]"
  # With STUB_JUDGE_ARMS_CRASH, the judgment arms the crash mark, so the
  # run is cut off in its next attempt.
  if [ -n "$STUB_JUDGE_ARMS_CRASH" ]; then rm -f "$FACTORY_TEST_CRASH_MARK"; fi
  case "$STUB_JUDGE" in
    retry) reply '{"action":"retry","reason":"The developer went down a wrong path.","split":[]}' ;;
    retry-keep) reply '{"action":"retry","reason":"The developer went down a wrong path.","split":[],"keep_flows":true}' ;;
    switch-keep) reply '{"action":"switch-vendor","reason":"The same developer failed the same way.","split":[],"keep_flows":true}' ;;
    retry-flows) reply '{"action":"retry","reason":"The flow taps an element the criteria never name.","split":[],"keep_flows":false}' ;;
    retry-ids) reply '{"action":"retry","reason":"The writer found the Days title by id. Find system-drawn elements by their text.","split":[],"keep_flows":false}' ;;
    research) reply '{"action":"research","reason":"Find out which marker verify wants.","split":[]}' ;;
    extend) reply '{"action":"extend","reason":"One small layout fix is left, and verify passes.","split":[],"keep_flows":true}' ;;
    ship) reply '{"action":"ship-with-follow-up","reason":"Only a small regression is left, safer to fix after this lands.","split":[],"keep_flows":true}' ;;
    switch) reply '{"action":"switch-vendor","reason":"The same developer failed the same way.","split":[]}' ;;
    dance) reply '{"action":"merge-anyway","reason":"It is close enough.","split":[]}' ;;
    split) reply "{\"action\":\"split\",\"reason\":\"It mixes two changes.\",\"split\":$good}" ;;
    bad-split-then-good)
      if [ "$j" = 1 ]; then reply "{\"action\":\"split\",\"reason\":\"It mixes two changes.\",\"split\":$bad}"
      else reply "{\"action\":\"split\",\"reason\":\"It mixes two changes.\",\"split\":$good}"; fi ;;
    *) reply '{"action":"escalate","reason":"A person should look.","split":[]}' ;;
  esac
  exit 0
fi
if grep -q "^You are the researcher" "$STUB_DIR/claude.prompt.$n"; then
  echo research >> "$STUB_DIR/claude.roles"
  cp "$STUB_DIR/claude.prompt.$n" "$STUB_DIR/research.prompt"
  issue=$(sed -n 's/^# Issue #\([0-9]*\):.*/\1/p' "$STUB_DIR/claude.prompt.$n" | head -1)
  mkdir -p research
  if [ "$STUB_RESEARCH" = "no-sources" ]; then
    printf '## Findings\n\nTrust me.\n' > "research/issue-$issue.md"
    reply '{"summary":"Trust me.","sources":[],"open_questions":[]}'
  else
    printf '## Findings\n\nUse the store.\n\n## Sources\n\n- verify.sh: what the check looks for\n' > "research/issue-$issue.md"
    reply '{"summary":"Use the store.","sources":["verify.sh: what the check looks for"],"open_questions":["Is it fast enough?"]}'
  fi
  exit 0
fi
if grep -q "^You write the summary" "$STUB_DIR/claude.prompt.$n"; then
  echo summary >> "$STUB_DIR/claude.roles"
  if [ "$STUB_SUMMARY" = "broken" ]; then
    echo '{"type":"result","is_error":true,"result":"overloaded"}'
  else
    reply '{"what_changed":"Adds the marker file.","how_it_went":"A clean pass.","for_a_human":["Look at A.swift once"]}'
  fi
  exit 0
fi
if grep -q "^Your call reached its time limit" "$STUB_DIR/claude.prompt.$n"; then
  # A developer cut off at its limit, told to hand over in its own session.
  # With STUB_CUT=always it works past this limit too.
  echo hand-over >> "$STUB_DIR/claude.roles"
  if [ "$STUB_CUT" = always ]; then sleep 600; exit 1; fi
  printf 'let a = 1\n// FIXED\n' > Sources/A.swift
  reply '{"summary":"the hang is fixed","commit_subject":"feat(a): handed over after the cutoff","files_changed":["Sources/A.swift"],"verify_ran":"not_run","notes":"the last self-check did not finish","flow_change_request":null}'
  exit 0
fi
if grep -q "^You are the developer\|^Your work on issue" "$STUB_DIR/claude.prompt.$n"; then
  # The vendors were swapped: Claude develops, and gets it right. A fix
  # round's prompt opens differently, and it may reach a new developer.
  echo develop >> "$STUB_DIR/claude.roles"
  if [ -n "$STUB_CUT" ] && [ "$(grep -c '^develop$' "$STUB_DIR/claude.roles")" = 1 ]; then
    # With STUB_CUT, the first develop call works past its limit, as on
    # BLNK-Tracker-Water #150. A self-check's answer in its stream holds a
    # Maestro log with an error and the time 17:55:29.429.
    echo "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"is_error\":false,\"content\":\"180:17:55:29.429 [ WARN] xcuitest: [Failed] error: main thread busy for 30.0s\"}]},\"session_id\":\"stub-claude-$n\"}"
    mkdir -p Sources
    echo "// half done" > Sources/A.swift
    sleep 600
    exit 1
  fi
  mkdir -p Sources
  printf 'let id = "a.b"\nlet a = 1\n// FIXED\n' > Sources/A.swift
  reply '{"summary":"claude did it","commit_subject":"feat(a): by the other vendor","files_changed":["Sources/A.swift"],"verify_ran":"not_run","notes":"","flow_change_request":null}'
  exit 0
fi
if grep -q "Rule on that request" "$STUB_DIR/claude.prompt.$n"; then
  echo ruling >> "$STUB_DIR/claude.roles"
  if [ "$STUB_RULING" = accept ]; then
    printf '%s\n' '- assertVisible:' '    id: "a.b"' >> .maestro/a.yaml
    reply '{"decision":"accept","reason":"the flow asserted more than the criteria ask"}'
  elif [ "$STUB_RULING" = accept-only ]; then
    # Accepts a change to a flow that is not the issue's, and edits nothing.
    reply '{"decision":"accept","reason":"Centering the card before the tap follows AGENTS.md and keeps every assertion."}'
  else
    reply '{"decision":"reject","reason":"the criteria require that assertion"}'
  fi
  exit 0
fi
if grep -q "You are the acceptance writer" "$STUB_DIR/claude.prompt.$n"; then
  echo acceptance >> "$STUB_DIR/claude.roles"
  a=$(grep -c '^acceptance$' "$STUB_DIR/claude.roles")
  cp "$STUB_DIR/claude.prompt.$n" "$STUB_DIR/acceptance.prompt.$a"
  mkdir -p .maestro
  # With STUB_ACCEPTANCE=title-by-id-first, its first flows find a system
  # title by an ID nobody listed, as on BLNK-Tracker-Water #150.
  id=a.b
  if [ "$STUB_ACCEPTANCE" = title-by-id-first ] && [ "$a" = 1 ]; then id='^Days$'; fi
  # With STUB_NEW_FLOWS, as `a b c`, it writes each of those flows, not a alone.
  written=""
  for stem in ${STUB_NEW_FLOWS:-a}; do
    printf '%s\n' 'appId: com.example.trial' '---' '- launchApp' '- tapOn:' "    id: \"$id\"" > ".maestro/$stem.yaml"
    written="$written${written:+,}\".maestro/$stem.yaml\""
  done
  reply "{\"summary\":\"taps the element\",\"flows\":[$written],\"added_ids\":[],\"notes\":\"the element must be tappable\"}"
  exit 0
fi
echo review >> "$STUB_DIR/claude.roles"
sha=$(sed -n 's/.*Commit under review: `\([0-9a-f]*\)`.*/\1/p' "$STUB_DIR/claude.prompt.$n" | head -1)
verdict=approve; items='[]'
if [ "$STUB_REVIEW" = "changes-once" ] && [ "$n" = 1 ]; then
  verdict=changes; items='["Sources/A.swift: rename the constant"]'
fi
# changes-first-review asks for changes in the first review, whichever call that is.
if [ "$STUB_REVIEW" = "changes-first-review" ] && [ "$(grep -c '^review$' "$STUB_DIR/claude.roles")" = 1 ]; then
  verdict=changes; items='["Sources/A.swift: the approach is wrong"]'
fi
# A follow-up on one file. The other modes answer as a reviewer from before
# follow-ups did, without the field.
follow_up() { echo "\"follow_ups\":[{\"title\":\"Ask for Health access only after a local opt-in\",\"files\":[{\"path\":\"$1\",\"lines\":\"3-5\"}],\"problem\":\"A synced preference brings up the prompt.\",\"fix\":\"Keep a local opt-in and check it first.\"}],"; }
extra=''
case "$STUB_REVIEW" in
  follow-up)
    # As on BLNK-Tracker-Water #101: changes, and a gap outside the scope is all it asks for.
    verdict=changes; extra=$(follow_up Shared/Health/HealthSync.swift) ;;
  follow-up-in-scope)
    # The first review calls a file inside the scope a follow-up.
    if [ "$n" = 1 ]; then extra=$(follow_up Sources/A.swift); fi ;;
  follow-up-and-changes-once)
    # The first review asks for a change and finds a follow-up. Every later one approves and finds it again.
    if [ "$n" = 1 ]; then verdict=changes; items='["Sources/A.swift: rename the constant"]'; fi
    extra=$(follow_up Shared/Health/HealthSync.swift) ;;
  regression-first|regression-always)
    # As #101's last review: one change, tied to a regression, in the first
    # review or in every review.
    if [ "$STUB_REVIEW" = regression-always ] || [ "$(grep -c '^review$' "$STUB_DIR/claude.roles")" = 1 ]; then
      verdict=changes
      items='[{"kind":"change","text":"Reserve space for the Back button in Sources/A.swift:3-5. The date overlaps it at large text sizes.","tie":"regression: the native title on dev reserved space for Back"},{"kind":"person_check","text":"A person should look at the header on an iPad.","tie":""}]'
    fi ;;
  criterion-always)
    # As #101's first attempt: one change, tied to a criterion, in every review.
    verdict=changes
    items='[{"kind":"change","text":"Sources/A.swift: show the total when a day is tapped.","tie":"criterion 1: A.swift carries the marker"}]' ;;
  notes-only)
    # As #101's last reviews: changes, for a check only a person can do and
    # for things beyond the criteria, one of them marked as a change with no tie.
    verdict=changes
    items='[{"kind":"person_check","text":"A person should compare the dot positions on an iPad.","tie":""},{"kind":"suggestion","text":"Sources/A.swift: show the save error in the list instead.","tie":""},{"kind":"change","text":"Sources/A.swift: cap the name at 30 characters while composing.","tie":""}]' ;;
esac
echo "{\"type\":\"result\",\"is_error\":false,\"session_id\":\"stub-review\",\"structured_output\":{\"verdict\":\"$verdict\",\"head_sha\":\"$sha\",\"criteria\":[\"Adds the file: met at Sources/A.swift:1\"],$extra\"summary\":\"looked at it\",\"items\":$items}}"
"#;

const VERIFY: &str = r#"#!/bin/sh
# Passes only when the developer's file carries the marker. In red mode it
# reports that the named flows fail, as they do before development.
# With verify.exit75 present, it says it couldn't run, as when nobody is
# logged in at the Mac's screen.
if [ -f "$STUB_DIR/verify.exit75" ]; then
  echo "nobody is logged in at the screen"
  exit 75
fi
# Each call leaves its arguments as one line of verify.args, and the
# simulator slots it holds as one line of verify.slots.
echo "$*" >> "$STUB_DIR/verify.args"
# With STUB_VERIFY=hang, it works until it is stopped, with a child of its
# own in its process group, as Maestro is under verify.sh.
if [ "$STUB_VERIFY" = "hang" ]; then
  sleep 300 &
  echo "$$ $!" > "$STUB_DIR/verify-hang.pids"
  touch "$STUB_DIR/verify-hang.ready"
  wait
  exit 1
fi
# With STUB_CHECK_SLEEP, a run of no flows, as a self-check asks for, takes
# that many seconds.
if [ "$1" = "--only" ] && [ $# -eq 1 ] && [ -n "$STUB_CHECK_SLEEP" ]; then sleep "$STUB_CHECK_SLEEP"; fi
echo "$FACTORY_SLOT_SIMULATORS" >> "$STUB_DIR/verify.slots"
# Whether the engine offered its flows runner, one line per call.
echo "${FACTORY_FLOWS_RUNNER:+runner}" >> "$STUB_DIR/verify.runner"
# Every simulator slot held at this moment and the step holding it, as
# `1:red 2:red`, one line per call.
held=""
for note in "$FACTORY_HOME"/locks/simulator-*.holder; do
  [ -f "$note" ] || continue
  slot=$(basename "$note" .holder)
  held="$held${held:+ }${slot#simulator-}:$(sed -n 's/.*"what":"\([^"]*\)".*/\1/p' "$note")"
done
echo "$held" >> "$STUB_DIR/verify.held"
# The device the engine named, one line per call.
echo "$FACTORY_DEVICE $FACTORY_ACCEPTANCE $FACTORY_DEVICES $FACTORY_SIMULATOR $FACTORY_ACCEPTANCE_DIR" >> "$STUB_DIR/verify.device"
# With STUB_FULL=runner, every full call hands the flows to that runner,
# as app-template's verify.sh does once it has built the app.
if [ $# -eq 0 ] && [ "$STUB_FULL" = "runner" ]; then
  mkdir -p build/T.app
  "$FACTORY_FLOWS_RUNNER" --app build/T.app --devices U1,U2 --report build/verify/report.xml --debug-output build/verify/debug .maestro
  exit $?
fi
# With STUB_RED_REPORT set, red mode leaves the report a real `--red` run
# leaves: flow a failed, as a new flow must before development.
if [ "$1" = "--red" ]; then
  # With STUB_RED_FAILS_ONCE_WITH, red fails once where that file is, as when
  # the base branch already does what the flows look for.
  if [ -n "$STUB_RED_FAILS_ONCE_WITH" ] && [ -f "$STUB_RED_FAILS_ONCE_WITH" ] && [ ! -f "$STUB_DIR/red.failed" ]; then
    touch "$STUB_DIR/red.failed"
    echo "flow a passed on the app as it is"; exit 1
  fi
  if [ -n "$STUB_RED_REPORT" ]; then
    mkdir -p build/verify
    cat > build/verify/report.xml <<'XML'
<?xml version='1.0' encoding='UTF-8'?>
<testsuites>
  <testsuite name="Test Suite" tests="1" failures="1">
    <testcase id="a" name="a" classname="a" time="1.0" status="ERROR">
      <failure>Element not found: Id matching regex: a.b</failure>
    </testcase>
  </testsuite>
</testsuites>
XML
  fi
  echo "red: $*"; exit 0
fi
# With STUB_ROUND_FLAKY naming a flow, such as `b`, the first round that
# runs it fails it once, as a flaky flow does. With STUB_ROUND_REPORT, every
# round that fails says its first flow failed. Both leave the report a real
# round leaves.
round_report() {
  mkdir -p build/verify
  printf '%s\n' "<testsuites><testsuite name=\"Test Suite\"><testcase id=\"$1\" name=\"$1\" classname=\"$1\" time=\"1.0\" status=\"ERROR\"><failure>Element not found</failure></testcase></testsuite></testsuites>" > build/verify/report.xml
  # What Maestro leaves for the flow that failed, under the debug output.
  run="build/verify/debug/.maestro/tests/$(date +%Y-%m-%d_%H%M%S)-$$"
  mkdir -p "$run/$1/logs" "$run/$1/screenshots"
  echo "the whole run" > "$run/maestro.log"
  echo "$1: Element not found" > "$run/$1/logs/maestro.log"
  echo "png" > "$run/$1/screenshots/step-2-tap.png"
  echo "flows: failed"
  exit 1
}
if [ "$1" = "--only" ] && [ -n "$STUB_ROUND_FLAKY" ] && [ ! -f "$STUB_DIR/round.failed" ]; then
  for flow in "$@"; do
    if [ "$(basename "$flow" .yaml)" = "$STUB_ROUND_FLAKY" ]; then
      touch "$STUB_DIR/round.failed"
      round_report "$STUB_ROUND_FLAKY"
    fi
  done
fi
if [ "$1" = "--only" ] && [ -n "$2" ] && [ -n "$STUB_ROUND_REPORT" ] && ! grep -rq FIXED Sources 2>/dev/null; then
  round_report "$(basename "$2" .yaml)"
fi
# With STUB_FULL set, the first full call (no arguments) fails. With
# `report` it leaves a Maestro report in which flow b failed, and with
# `no-report` it leaves none, as when the build fails. It also removes the
# crash mark, so a run set to crash is cut off at the next step of that name.
if [ $# -eq 0 ] && [ -n "$STUB_FULL" ] && [ ! -f "$STUB_DIR/full.failed" ]; then
  touch "$STUB_DIR/full.failed"
  if [ "$STUB_FULL" = "report" ]; then
    mkdir -p build/verify
    cat > build/verify/report.xml <<'XML'
<?xml version='1.0' encoding='UTF-8'?>
<testsuites>
  <testsuite name="Test Suite" tests="2" failures="1">
    <testcase id="a" name="a" classname="a" time="1.0" status="SUCCESS"/>
    <testcase id="b" name="b" classname="b" time="1.0" status="ERROR">
      <failure>Element not found: Id matching regex: b.c</failure>
    </testcase>
  </testsuite>
</testsuites>
XML
  fi
  if [ -n "$FACTORY_TEST_CRASH_MARK" ]; then rm -f "$FACTORY_TEST_CRASH_MARK"; fi
  echo "flows: failed"
  exit 1
fi
if [ -f "$STUB_DIR/issues.json" ]; then
  # Several issues share this "simulator". Leave a trace of who used it when.
  name=$(basename "$(pwd)")
  echo "verify-start $name slot${FACTORY_SLOT_SIMULATOR:-none}" >> "$STUB_DIR/events"
  # What the scheduler's board says at this moment, one board to a line.
  for board in "$FACTORY_HOME"/schedulers/*.json; do
    if [ -f "$board" ]; then tr -d '\n' < "$board" >> "$STUB_DIR/boards"; echo >> "$STUB_DIR/boards"; fi
  done
  # What the slot's note says while this run holds it.
  if [ -n "$FACTORY_SLOT_SIMULATOR" ]; then
    echo "$name $(cat "$FACTORY_HOME/locks/simulator-$FACTORY_SLOT_SIMULATOR.holder" 2>/dev/null)" >> "$STUB_DIR/holders"
  fi
  sleep 1
  echo "verify-end $name slot${FACTORY_SLOT_SIMULATOR:-none}" >> "$STUB_DIR/events"
fi
if grep -rq FIXED Sources 2>/dev/null; then echo "all good"; exit 0; fi
echo "Sources/A.swift lacks the FIXED marker"
exit 1
"#;

const MCP_CALL: &str = r#"#!/usr/bin/env python3
# Stands in for Codex's side of MCP, as a developer that asks for one
# self-check. Reads the engine's server from Codex's -c arguments (argv[1]
# holds them, one to a line), starts it, says hello, checks it offers the
# tool, calls it with the arguments in argv[2], and prints the result.
import json, subprocess, sys

config = {}
lines = open(sys.argv[1]).read().split("\n")
for i, arg in enumerate(lines[:-1]):
    if arg == "-c" and lines[i + 1].startswith("mcp_servers.factory."):
        key, value = lines[i + 1][len("mcp_servers.factory."):].split("=", 1)
        config[key] = json.loads(value)
server = subprocess.Popen([config["command"]] + config["args"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

def send(message):
    server.stdin.write(json.dumps(message) + "\n")
    server.stdin.flush()

def receive(number):
    while True:
        line = server.stdout.readline()
        if not line:
            sys.exit("the server ended")
        message = json.loads(line)
        if message.get("id") == number:
            return message

send({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "stub", "version": "1"}}})
receive(0)
send({"jsonrpc": "2.0", "method": "notifications/initialized"})
send({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
tools = receive(1)["result"]["tools"]
assert [tool["name"] for tool in tools] == ["self_check"], tools
send({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "self_check", "arguments": json.loads(sys.argv[2])}})
print(json.dumps(receive(2)["result"]), flush=True)
server.stdin.close()
server.wait()
"#;

const ISSUE_WITH_FLOW: &str = "<!-- factory:issue {\"v\":1,\"plan\":\"trial\",\"key\":\"a\",\"scope\":[\"Sources/\"],\"accept\":[\"The element can be tapped\"],\"flows\":[{\"file\":\"a.yaml\",\"new\":true}],\"accessibility_ids\":[\"a.b\"]} -->\n\nAdd the element.\n";

const WORKFLOW_WITH_ACCEPTANCE: &str = "workflow:
  - acceptance: { module: agent/acceptance, vendor: claude }
  - red:        { module: check/acceptance-red }
  - develop:    { module: agent/dev, vendor: codex }
  - verify:     { module: check/verify }
  - review:     { module: agent/review, vendor: claude }
on_fail:
  red: acceptance
  verify: develop
  review: develop
";

const ISSUE_BODY: &str = "<!-- factory:issue {\"v\":1,\"plan\":\"trial\",\"key\":\"a\",\"scope\":[\"Sources/\"],\"accept\":[\"A.swift carries the marker\"]} -->\n\nAdd the file.\n\n## Scope\n\n- `Sources/`\n";

/// The workflow of `Trial::new`: develop, verify and review, with
/// `fix_rounds` rounds.
fn plain_workflow(fix_rounds: u32) -> String {
    format!(
        "workflow:\n  - develop: {{ module: agent/dev, vendor: codex }}\n  - verify:  {{ module: check/verify }}\n  - review:  {{ module: agent/review, vendor: claude }}\non_fail:\n  verify: develop\n  review: develop\nlimits:\n  fix_rounds: {fix_rounds}\n"
    )
}

/// One issue of a multi-issue trial: number, key, scope, labels, blocked by.
type IssueSpec<'a> = (u64, &'a str, &'a str, &'a [&'a str], &'a [u64]);

/// What the stand-in GitHub keeps for a repository's issues.
fn issues_json(list: &[IssueSpec]) -> String {
    let mut issues = serde_json::Map::new();
    for (number, key, scope, labels, blocked_by) in list {
        let marker = serde_json::json!({"v": 1, "plan": "trial", "key": key, "scope": [scope], "accept": ["It carries the marker"]});
        let body = format!("<!-- factory:issue {marker} -->\n\nDo the work for {key}.\n");
        issues.insert(number.to_string(), serde_json::json!({"title": format!("Issue {key}"), "body": body, "labels": labels, "blocked_by": blocked_by}));
    }
    serde_json::Value::Object(issues).to_string()
}

struct Trial {
    dir: PathBuf,
}

impl Trial {
    /// A repository with a remote, a `dev` default branch and a workflow that
    /// allows `fix_rounds` rounds.
    fn new(name: &str, fix_rounds: u32) -> Trial {
        Trial::build(name, &plain_workflow(fix_rounds), ISSUE_BODY)
    }

    fn build(name: &str, workflow: &str, issue_body: &str) -> Trial {
        let dir = std::env::temp_dir().join(format!("factory-loop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let trial = Trial { dir };
        for sub in ["bin", "stub", "home", "repo"] {
            fs::create_dir_all(trial.dir.join(sub)).unwrap();
        }
        fs::write(trial.dir.join("gitconfig"), "[user]\n\tname = Trial\n\temail = trial@example.invalid\n").unwrap();
        for (file, text) in [("gh", GH), ("codex", CODEX), ("claude", CLAUDE), ("mcp-call", MCP_CALL)] {
            executable(&trial.dir.join("bin").join(file), text);
        }
        let issue = serde_json::json!({ "number": 7, "state": "open", "title": "Add the file", "body": issue_body });
        fs::write(trial.dir.join("stub/issue.json"), issue.to_string()).unwrap();

        trial.checkout("repo", "origin.git", workflow);
        trial
    }

    /// A checkout with a workflow and a verify script, and its remote.
    fn checkout(&self, name: &str, remote: &str, workflow: &str) {
        let repo = self.dir.join(name);
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("factory.yaml"), workflow).unwrap();
        executable(&repo.join("verify.sh"), VERIFY);
        let origin = self.dir.join(remote);
        self.git(&self.dir, &["init", "--quiet", "--bare", "-b", "dev", origin.to_str().unwrap()]);
        self.git(&repo, &["init", "--quiet", "-b", "dev"]);
        self.git(&repo, &["add", "-A"]);
        self.git(&repo, &["commit", "--quiet", "-m", "start"]);
        self.git(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        self.git(&repo, &["push", "--quiet", "-u", "origin", "dev"]);
        // Plans are proposed into main.
        self.git(&repo, &["push", "--quiet", "origin", "dev:main"]);
        self.git(&repo, &["remote", "set-head", "origin", "dev"]);
    }

    /// Adds a second project, o/r2, with its own issues, and registers both
    /// on this machine in that order. `second` is extra config for the
    /// second one, such as `max_parallel: 1`.
    fn with_second_project(self, workflow: &str, list: &[IssueSpec], second: &str) -> Trial {
        self.checkout("repo2", "origin2.git", workflow);
        fs::create_dir_all(self.dir.join("stub/r2")).unwrap();
        fs::write(self.dir.join("stub/r2/issues.json"), issues_json(list)).unwrap();
        let entry = |name: &str, more: &str| format!("  - dir: {}\n{more}", self.dir.join(name).display());
        let more = if second.is_empty() { String::new() } else { format!("    {second}\n") };
        fs::write(self.dir.join("home/config.yaml"), format!("projects:\n{}{}", entry("repo", ""), entry("repo2", &more))).unwrap();
        self
    }

    /// Starts `factory schedule` on the registered projects, without waiting for it.
    fn schedule_command(&self, flags: &[&str], env: &[(&str, &str)]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_factory"));
        command
            .arg("schedule")
            .arg("--no-guard")
            .args(flags)
            .envs([("STUB_DEV", "by-issue"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("STUB_REAL_MERGE", "1")])
            .envs(env.iter().copied())
            .env("FACTORY_POLL_SECONDS", "0")
            .env("FACTORY_SETTLE_SECONDS", "0");
        command
    }

    /// Runs `factory schedule` to its end.
    fn schedule(&self, flags: &[&str]) -> (Output, String) {
        let output = self.schedule_command(flags, &[]).output().unwrap();
        let mut text = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        if !output.status.success() {
            // What each issue's own process said, for the failure message.
            for project in ["o__r", "o__r2"] {
                for entry in fs::read_dir(self.dir.join("home/queue").join(project)).into_iter().flatten().flatten() {
                    text.push_str(&format!("\n== {}\n{}", entry.path().display(), fs::read_to_string(entry.path()).unwrap_or_default()));
                }
            }
        }
        (output, text)
    }

    /// The files on `dev` of a remote.
    fn files_on(&self, remote: &str) -> String {
        self.git(&self.dir.join(remote), &["ls-tree", "-r", "--name-only", "dev"])
    }

    fn command(&self, program: &str) -> Command {
        let path = format!("{}:{}", self.dir.join("bin").display(), std::env::var("PATH").unwrap());
        let mut command = Command::new(program);
        command
            .env("PATH", path)
            .env("FACTORY_HOME", self.dir.join("home"))
            // Never the real one: the engine reads Codex's session files.
            .env("CODEX_HOME", self.dir.join("codex-home"))
            .env("STUB_DIR", self.dir.join("stub"))
            .env("GIT_CONFIG_GLOBAL", self.dir.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = self.command("git").args(args).current_dir(cwd).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Runs `factory run 7 --no-pr` with the given stand-in behavior.
    fn run(&self, dev: &str, review: &str) -> (Output, String) {
        self.run_ruling(dev, review, "")
    }

    /// Runs `factory run 7 --no-pr` with this environment.
    fn run_with(&self, env: &[(&str, &str)]) -> (Output, String) {
        self.factory(&["--no-pr"], env)
    }

    fn run_ruling(&self, dev: &str, review: &str, ruling: &str) -> (Output, String) {
        self.factory(&["--no-pr"], &[("STUB_DEV", dev), ("STUB_REVIEW", review), ("STUB_RULING", ruling)])
    }

    /// Runs `factory run 7` all the way to GitHub, which answers as `github` says.
    fn run_to_github(&self, dev: &str, github: &str, flags: &[&str]) -> (Output, String) {
        self.factory(flags, &[("STUB_DEV", dev), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", github)])
    }

    /// Puts `Shared/Health/HealthSync.swift` on dev, outside the issue's
    /// scope, for a review to find a gap in. Issue 7 goes in milestone 3.
    fn with_gap_on_dev(self) -> Trial {
        let repo = self.dir.join("repo");
        fs::create_dir_all(repo.join("Shared/Health")).unwrap();
        fs::write(repo.join("Shared/Health/HealthSync.swift"), "func save() {\n  askForAccess()\n}\n").unwrap();
        self.git(&repo, &["add", "-A"]);
        self.git(&repo, &["commit", "--quiet", "-m", "seed"]);
        self.git(&repo, &["push", "--quiet", "origin", "dev"]);
        let file = self.dir.join("stub/issue.json");
        let mut issue: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        issue["milestone"] = serde_json::json!({"number": 3, "title": "0.3.0"});
        fs::write(&file, issue.to_string()).unwrap();
        self
    }

    /// How many issues the engine filed: its calls that create one.
    fn issues_filed(&self) -> usize {
        self.stub("gh.calls").lines().filter(|line| *line == "POST repos/o/r/issues").count()
    }

    /// Puts these labels on issue 7, and keeps the rest of it.
    fn with_labels(self, labels: &[&str]) -> Trial {
        self.set_labels(labels);
        self
    }

    /// Changes issue 7's labels to these, as a person would on GitHub.
    fn set_labels(&self, labels: &[&str]) {
        let file = self.dir.join("stub/issue.json");
        let mut issue: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        issue["labels"] = serde_json::json!(labels);
        fs::write(&file, issue.to_string()).unwrap();
    }

    /// Replaces the single issue with several. Each entry is
    /// `(number, key, scope, labels, blocked by)`.
    fn with_issues(self, list: &[IssueSpec]) -> Trial {
        fs::write(self.dir.join("stub/issues.json"), issues_json(list)).unwrap();
        self
    }

    /// Runs `factory queue` with real merges into the stand-in origin.
    fn queue(&self, flags: &[&str]) -> (Output, String) {
        self.queue_with(flags, &[])
    }

    fn queue_with(&self, flags: &[&str], env: &[(&str, &str)]) -> (Output, String) {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"))
            .arg("queue")
            .args(flags)
            .arg("--repo-dir")
            .arg(self.dir.join("repo"))
            .envs([("STUB_DEV", "by-issue"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("STUB_REAL_MERGE", "1")])
            .envs(env.iter().copied())
            .env("FACTORY_POLL_SECONDS", "0")
            .env("FACTORY_SETTLE_SECONDS", "0")
            .output()
            .unwrap();
        let text = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        // Whatever else a queue scenario is about: nothing may merge on a
        // branch that lacks what merged before it, because that was never verified.
        let behind: Vec<String> = self.events().into_iter().filter(|e| e.starts_with("merge ") && e.ends_with(" behind")).collect();
        assert!(behind.is_empty(), "merged without the latest dev: {behind:?} in {:?}\n{text}", self.events());
        (output, text)
    }

    /// Runs any `factory` command against the trial's home.
    fn cli(&self, args: &[&str], env: &[(&str, &str)]) -> (Output, String) {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"))
            .args(args)
            .envs(env.iter().copied())
            .env("FACTORY_POLL_SECONDS", "0")
            .env("FACTORY_SETTLE_SECONDS", "0")
            .current_dir(self.dir.join("repo"))
            .output()
            .unwrap();
        let text = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        (output, text)
    }

    /// Gives this machine three subscriptions and the given role lists:
    /// `chatgpt` (Codex), `claude`, and `glm`, which is the Claude program
    /// with another login. `passed` names who has passed its check.
    fn with_providers(self, roles: &str, passed: &[&str]) -> Trial {
        let env_file = self.dir.join("stub/glm-env.sh");
        fs::write(&env_file, "STUB_WHO=glm\n").unwrap();
        let file = format!(
            "providers:\n  chatgpt: {{ cli: codex, family: openai, tiers: {{ standard: gpt-x }} }}\n  claude: {{ cli: claude, family: anthropic, tiers: {{ high: opus }} }}\n  glm: {{ cli: claude, family: zhipu, env_file: {}, tiers: {{ high: glm-big }} }}\nroles:\n{roles}",
            env_file.display()
        );
        fs::write(self.dir.join("home/providers.yaml"), file).unwrap();
        let model = |provider: &str| match provider {
            "chatgpt" => ("standard", "gpt-x"),
            "claude" => ("high", "opus"),
            _ => ("high", "glm-big"),
        };
        let mut checked = serde_json::Map::new();
        for provider in passed {
            let (tier, model) = model(provider);
            let entry = serde_json::json!({"provider": provider, "tier": tier, "model": model, "qualified": true, "structured": true, "wrote_inside": true, "wrote_outside": false, "read_outside": false, "unreliable": false, "checked_at": 1, "dir": "d"});
            checked.insert(format!("{provider}/{tier}"), entry);
        }
        fs::write(self.dir.join("home/providers-checked.json"), serde_json::Value::Object(checked).to_string()).unwrap();
        self
    }

    /// Who answered each agent call, in order: `codex default gpt-x`,
    /// `claude glm glm-big`, ...
    fn who(&self) -> Vec<String> {
        self.stub("who").lines().map(str::to_string).collect()
    }

    /// Sets this machine's pool sizes, as `factory capacity --write` would.
    fn with_pools(self, pools: &str) -> Trial {
        fs::write(self.dir.join("home/config.yaml"), format!("pools: {pools}\n")).unwrap();
        self
    }

    /// Gives verify.sh on dev the line that says its red mode splits the
    /// flows across its simulators, as the patched template's does.
    fn with_red_shards(self) -> Trial {
        let repo = self.dir.join("repo");
        let script = fs::read_to_string(repo.join("verify.sh")).unwrap();
        executable(&repo.join("verify.sh"), &format!("{script}# factory: red shards\n"));
        self.git(&repo, &["commit", "--quiet", "-am", "verify.sh splits red"]);
        self.git(&repo, &["push", "--quiet", "origin", "dev"]);
        self
    }

    /// The largest number of verify runs inside at once, and every slot that
    /// was used. Panics when two runs held the same slot at the same time.
    fn verify_overlap(&self) -> (usize, std::collections::BTreeSet<String>) {
        let (mut inside, mut most, mut seen) = (Vec::new(), 0, std::collections::BTreeSet::new());
        for event in self.events() {
            let slot = event.rsplit(' ').next().unwrap().to_string();
            if event.starts_with("verify-start") {
                assert!(!inside.contains(&slot), "two verify runs held {slot} at once: {:?}", self.events());
                seen.insert(slot.clone());
                inside.push(slot);
                most = most.max(inside.len());
            } else if event.starts_with("verify-end") {
                inside.retain(|held| held != &slot);
            }
        }
        (most, seen)
    }

    /// The scheduler's board as each verify found it, oldest first.
    fn boards(&self) -> Vec<serde_json::Value> {
        self.stub("boards").lines().map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("not a board: {e}: {line}"))).collect()
    }

    /// What the stand-ins did, in order: `dev-start 7`, `verify-end issue-8 slot1`, ...
    fn events(&self) -> Vec<String> {
        self.stub("events").lines().map(str::to_string).collect()
    }

    fn position(&self, event: &str) -> usize {
        self.events().iter().position(|e| e == event).unwrap_or_else(|| panic!("no event '{event}' in {:?}", self.events()))
    }

    /// Files on the stand-in origin's dev branch.
    fn dev_files(&self) -> String {
        self.git(&self.dir.join("origin.git"), &["ls-tree", "-r", "--name-only", "dev"])
    }

    fn factory(&self, flags: &[&str], env: &[(&str, &str)]) -> (Output, String) {
        let output = self
            .command(env!("CARGO_BIN_EXE_factory"))
            .args(["run", "7"])
            .args(flags)
            .arg("--repo-dir")
            .arg(self.dir.join("repo"))
            .envs(env.iter().copied())
            .env("FACTORY_POLL_SECONDS", "0")
            .env("FACTORY_SETTLE_SECONDS", "0")
            .output()
            .unwrap();
        let text = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        (output, text)
    }

    /// Starts `factory run 7 --no-pr` without waiting for it.
    fn spawn_run(&self, env: &[(&str, &str)]) -> Spawned {
        let log = fs::File::create(self.dir.join("stub/run.log")).unwrap();
        self.command(env!("CARGO_BIN_EXE_factory"))
            .args(["run", "7", "--no-pr", "--repo-dir"])
            .arg(self.dir.join("repo"))
            .envs(env.iter().copied())
            .env("FACTORY_POLL_SECONDS", "0")
            .env("FACTORY_SETTLE_SECONDS", "0")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .map(Spawned)
            .unwrap()
    }

    /// Starts `factory queue` without waiting for it. Its output goes to `queue.log`.
    fn spawn_queue(&self, env: &[(&str, &str)]) -> Spawned {
        let log = fs::File::create(self.dir.join("stub/queue.log")).unwrap();
        self.command(env!("CARGO_BIN_EXE_factory"))
            .args(["queue", "--repo-dir"])
            .arg(self.dir.join("repo"))
            .envs([("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green")])
            .envs(env.iter().copied())
            .env("FACTORY_POLL_SECONDS", "0")
            .env("FACTORY_SETTLE_SECONDS", "0")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .map(Spawned)
            .unwrap()
    }

    /// Waits for a stand-in to leave this file, for up to a minute.
    fn wait_for(&self, file: &str) {
        let path = self.dir.join("stub").join(file);
        for _ in 0..600 {
            if path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("no {file} after a minute. The run said:\n{}", self.stub("run.log"));
    }

    /// Holds an issue's lock from this test's process, as a run a person
    /// started holds it, with the note a run leaves naming its process.
    fn hold_issue(&self, number: u64) -> HeldByHand {
        let locks = self.dir.join("home/locks");
        fs::create_dir_all(&locks).unwrap();
        let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(locks.join(format!("issue-o__r-{number}.lock"))).unwrap();
        file.lock().unwrap();
        let pid = std::process::id();
        let started = Command::new("/bin/ps").args(["-o", "lstart=", "-p", &pid.to_string()]).output().unwrap();
        let started = String::from_utf8_lossy(&started.stdout).split_whitespace().collect::<Vec<_>>().join(" ");
        let note = locks.join(format!("issue-o__r-{number}.pid"));
        fs::write(&note, format!("{pid} {started}")).unwrap();
        HeldByHand { note, _file: file }
    }

    /// Whether the lock a run holds on issue 7 is free.
    fn issue_lock_is_free(&self) -> bool {
        let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.dir.join("home/locks/issue-o__r-7.lock")).unwrap();
        file.try_lock().is_ok()
    }

    fn stub(&self, file: &str) -> String {
        fs::read_to_string(self.dir.join("stub").join(file)).unwrap_or_default().trim().to_string()
    }

    /// Leaves a file for the stand-ins, such as a switch one of them reads.
    fn stub_file(&self, file: &str, text: &str) {
        fs::write(self.dir.join("stub").join(file), text).unwrap();
    }

    /// Subjects of the commits the run added, oldest first.
    fn commits(&self) -> Vec<String> {
        let worktree = self.dir.join("home/worktrees/o__r/issue-7");
        self.git(&worktree, &["log", "--reverse", "--format=%s", "origin/dev..HEAD"]).lines().map(str::to_string).collect()
    }

    /// Subjects of the commits on the pushed branch, oldest first.
    fn pushed(&self) -> Vec<String> {
        let origin = self.dir.join("origin.git");
        self.git(&origin, &["log", "--reverse", "--format=%s", "dev..factory/issue-7-a"]).lines().map(str::to_string).collect()
    }

    fn pushed_head(&self) -> String {
        self.git(&self.dir.join("origin.git"), &["rev-parse", "factory/issue-7-a"])
    }

    fn json(&self, file: &str) -> serde_json::Value {
        serde_json::from_str(&self.stub(file)).unwrap_or(serde_json::Value::Null)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir.join("home/requests.jsonl")).unwrap_or_default()
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        // A stand-in agent that was meant to be stopped never outlives its test.
        for pid in self.stub("hang.pids").split_whitespace() {
            let _ = Command::new("kill").args(["-KILL", pid]).stderr(std::process::Stdio::null()).status();
        }
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// An issue's lock as `Trial::hold_issue` holds it. Dropped, its note goes
/// first and then the lock, as when a run ends.
struct HeldByHand {
    note: PathBuf,
    _file: fs::File,
}

impl Drop for HeldByHand {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.note);
    }
}

/// A process a test started and did not wait for. Dropped, it is ended, so a
/// test that fails half way leaves nothing running.
struct Spawned(std::process::Child);

impl Drop for Spawned {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Whether a process is still at work: it exists and has not ended.
fn running(pid: &str) -> bool {
    let output = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let stat = String::from_utf8_lossy(&output.stdout).trim().to_string();
    !stat.is_empty() && !stat.starts_with('Z')
}

/// How a spawned process ended, waiting up to half a minute.
fn ended(spawned: &mut Spawned) -> std::process::ExitStatus {
    for _ in 0..300 {
        if let Some(status) = spawned.0.try_wait().unwrap() {
            return status;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("the process did not end");
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_failed_verify_goes_back_to_the_developer_with_the_log() {
    let trial = Trial::new("verify", 3);
    let (output, text) = trial.run("fix-on-second", "approve");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("passed after 1 fix round(s)"), "{text}");
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1", "feat(a): attempt 2"]);

    // The developer was called twice. The second call continued its session,
    // named its sandbox again, and carried what verify printed.
    assert_eq!(trial.stub("codex.count"), "2");
    assert!(trial.stub("codex.args.1").starts_with("exec --cd "), "{}", trial.stub("codex.args.1"));
    let second = trial.stub("codex.args.2");
    assert!(second.starts_with("exec resume stub-session -c sandbox_mode=\"workspace-write\""), "{second}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("fix round 1 of 3"), "{prompt}");
    assert!(prompt.contains("at the `verify` step"), "{prompt}");
    assert!(prompt.contains("Sources/A.swift lacks the FIXED marker"), "{prompt}");
    assert!(prompt.contains("- `Sources/`"), "the fix prompt must restate the scope: {prompt}");

    // The reviewer only ever saw the commit that passed verify.
    assert_eq!(trial.stub("claude.count"), "1");
    let log = trial.log();
    assert!(log.contains("\"step\":\"verify\"") && log.contains("\"round\":1"), "{log}");
    assert_eq!(log.matches("\"step\":\"verify\"").count(), 2);
}

#[test]
fn a_review_asking_for_changes_is_followed_by_verify_and_a_fresh_review() {
    let trial = Trial::new("review", 3);
    let (output, text) = trial.run("right-first-time", "changes-once");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("passed after 1 fix round(s)"), "{text}");
    assert_eq!(trial.commits().len(), 2);

    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `review` step"), "{prompt}");
    assert!(prompt.contains("R1: Sources/A.swift: rename the constant"), "{prompt}");

    // Verify ran again on the new commit, and the second review was told
    // what the first one asked for.
    assert_eq!(trial.log().matches("\"step\":\"verify\"").count(), 2);
    assert_eq!(trial.stub("claude.count"), "2");
    let first = trial.stub("claude.prompt.1");
    let second = trial.stub("claude.prompt.2");
    assert!(first.contains("None. This is the first review."), "{first}");
    assert!(second.contains("Sources/A.swift: rename the constant"), "{second}");
    assert!(second.contains("An earlier commit"), "{second}");
    assert!(!trial.stub("claude.args.2").contains("--resume"), "each review is a new session");
}

#[test]
fn a_review_whose_only_request_is_a_follow_up_approves_and_files_it() {
    // As BLNK-Tracker-Water #101: the reviewer asks for changes, and all it
    // asks for is a gap already on dev, in a file outside the scope that the
    // change doesn't touch.
    let trial = Trial::new("follow-up", 3).with_gap_on_dev();
    let (output, text) = trial.factory(&[], &[("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "follow-up")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("review: counts as approved, nothing it lists blocks: only follow-ups, person checks and suggestions"), "{text}");
    assert!(text.contains("review: follow-up filed as #100 (Shared/Health/HealthSync.swift, already on dev)"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1", "no fix round: {text}");

    // One issue, in the same milestone, with the new label and no factory marker.
    assert_eq!(trial.issues_filed(), 1);
    assert_eq!(trial.stub("labels.made"), "follow-up");
    let filed = &trial.json("filed.json")[0];
    assert_eq!(filed["title"], "Ask for Health access only after a local opt-in");
    assert_eq!(filed["labels"], serde_json::json!([{"name": "follow-up"}]));
    assert_eq!(filed["milestone"], 3);
    let body = filed["body"].as_str().unwrap();
    assert!(body.starts_with("A synced preference brings up the prompt.\n\n## Where\n\n- `Shared/Health/HealthSync.swift`, lines 3-5\n"), "{body}");
    assert!(body.contains("## Suggested fix\n\nKeep a local opt-in and check it first."), "{body}");
    assert!(body.contains("Found by review of #7, already on the base branch `dev`. From `factory run`, run `"), "{body}");
    assert!(!body.contains("factory:issue"), "{body}");

    // The pull request links it, and its review line says what counted.
    let pr = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(pr.contains("- Review (claude): approve on `"), "{pr}");
    assert!(pr.contains("\n## Follow-ups\n\nThe review found these already on `dev`"), "{pr}");
    assert!(pr.contains("- #100: Ask for Health access only after a local opt-in (`Shared/Health/HealthSync.swift:3-5`)\n"), "{pr}");
}

#[test]
fn person_checks_and_suggestions_never_block_and_go_in_the_pull_request() {
    let trial = Trial::new("notes-only", 3);
    let (output, text) = trial.factory(&[], &[("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "notes-only")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("review: item 3 \"Sources/A.swift: cap the name at 30 characters while composing.\": it names no criterion, anti-goal or regression, so it is a suggestion"), "{text}");
    assert!(text.contains("review: counts as approved, nothing it lists blocks"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1", "no fix round: {text}");

    let pr = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(pr.contains("- Review (claude): approve on `"), "{pr}");
    assert!(
        pr.contains("\n## Suggestions\n\nThe review's notes beyond the acceptance criteria, for a person to weigh. None of them held this change back.\n\n- Sources/A.swift: show the save error in the list instead.\n- Sources/A.swift: cap the name at 30 characters while composing.\n"),
        "{pr}"
    );
    let human = pr.split("## For a human to check").nth(1).unwrap();
    assert!(human.contains("- A person should compare the dot positions on an iPad."), "{pr}");
    assert!(!human.contains("cap the name"), "{pr}");
}

#[test]
fn a_follow_up_that_cant_be_filed_goes_in_the_pull_request() {
    let trial = Trial::new("follow-up-fails", 3).with_gap_on_dev();
    let (output, text) = trial.factory(&[], &[("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "follow-up"), ("STUB_FILE", "fail")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("review: follow-up \"Ask for Health access only after a local opt-in\" could not be filed, so the pull request's body lists it (Shared/Health/HealthSync.swift, already on dev)"), "{text}");
    let pr = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(pr.contains("- Not filed (POST repos/o/r/issues: gh: Server Error (HTTP 502)). File it by hand: Ask for Health access only after a local opt-in (`Shared/Health/HealthSync.swift:3-5`). A synced preference brings up the prompt. Suggested fix: Keep a local opt-in and check it first.\n"), "{pr}");
}

#[test]
fn a_follow_up_inside_the_scope_goes_back_as_a_change_request() {
    // Sources/ is the issue's scope, so Sources/A.swift is the developer's to fix.
    let trial = Trial::new("follow-up-scope", 3).with_gap_on_dev();
    let (output, text) = trial.run("right-first-time", "follow-up-in-scope");
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("review: follow-up \"Ask for Health access only after a local opt-in\" goes back as a change request: Sources/A.swift is inside the issue's scope"),
        "{text}"
    );
    assert!(text.contains("passed after 1 fix round(s)"), "{text}");
    assert_eq!(trial.issues_filed(), 0, "{}", trial.stub("gh.calls"));

    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `review` step"), "{prompt}");
    assert!(prompt.contains("R1: `Sources/A.swift:3-5`: Ask for Health access only after a local opt-in. A synced preference brings up the prompt."), "{prompt}");
    assert!(prompt.contains("it is a change for this issue: Sources/A.swift is inside the issue's scope, and this change touches Sources/A.swift."), "{prompt}");
    // The next review checks it as a change that was asked for.
    assert!(trial.stub("claude.prompt.2").contains("An earlier commit"), "{}", trial.stub("claude.prompt.2"));
}

#[test]
fn a_follow_up_is_filed_once_across_reviews_and_retries() {
    let trial = Trial::new("follow-up-once", 3).with_gap_on_dev();
    // The first review asks for a change and finds the gap. The second approves and finds it again.
    let (output, text) = trial.run("never-breaks", "follow-up-and-changes-once");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("review: follow-up filed as #100 (Shared/Health/HealthSync.swift, already on dev)"), "{text}");
    assert!(text.contains("review: follow-up already filed as #100 (Shared/Health/HealthSync.swift, already on dev)"), "{text}");
    // The developer is told to fix the change and to leave the follow-up alone.
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("R1: Sources/A.swift: rename the constant"), "{prompt}");
    assert!(!prompt.contains("R2:"), "{prompt}");
    assert!(prompt.contains("not yours to fix, so leave those files alone:\n\n- #100: Ask for Health access only after a local opt-in (`Shared/Health/HealthSync.swift:3-5`)"), "{prompt}");
    assert_eq!(trial.issues_filed(), 1);

    // A new run of the same issue, from nothing, finds the open issue on GitHub.
    let (output, text) = trial.run("never-breaks", "follow-up-and-changes-once");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("files for this run:") && !text.contains("resuming run"), "{text}");
    assert!(text.contains("review: follow-up already filed as #100 (Shared/Health/HealthSync.swift, already on dev)"), "{text}");
    assert_eq!(trial.issues_filed(), 1, "{}", trial.stub("gh.calls"));
    assert_eq!(trial.json("filed.json").as_array().unwrap().len(), 1);
}

#[test]
fn a_failed_issue_closed_on_github_no_longer_waits_for_a_person() {
    // It fails before any pull request, then a person closes it on GitHub.
    let trial = Trial::new("closed-failed", 1);
    let (output, text) = trial.run("never", "approve");
    assert_eq!(output.status.code(), Some(1), "{text}");
    let (_, waiting) = trial.cli(&["blocked"], &[]);
    assert!(waiting.contains("#7"), "{waiting}");
    fs::write(trial.dir.join("stub/closed-7"), "").unwrap();
    let (output, refreshed) = trial.cli(&["status", "--refresh"], &[]);
    assert!(output.status.success(), "{refreshed}");
    assert!(refreshed.contains("1 issue(s) corrected from GitHub"), "{refreshed}");
    assert!(refreshed.contains("the issue is closed on GitHub"), "{refreshed}");
    let (_, waiting) = trial.cli(&["blocked"], &[]);
    assert!(waiting.contains("no issue is waiting for a person"), "{waiting}");
}

#[test]
fn rounds_run_out_and_the_issue_ends_blocked() {
    let trial = Trial::new("limit", 1);
    let (output, text) = trial.run("never", "approve");
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("1 fix round was used and 'verify' still fails"), "{text}");
    assert!(text.contains("Sources/A.swift lacks the FIXED marker"), "{text}");
    // One first attempt and one fix round, then no more calls. No review.
    assert_eq!(trial.stub("codex.count"), "2");
    assert_eq!(trial.stub("claude.count"), "");
    assert_eq!(trial.commits().len(), 2);
}

#[test]
fn a_check_that_could_not_run_stops_the_issue_without_a_fix_round() {
    let trial = Trial::new("exit75", 3);
    trial.stub_file("verify.exit75", "");
    let (output, text) = trial.run("fix-on-second", "approve");
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("couldn't run: nobody is logged in at the screen"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1", "the developer must not get a fix round");
    // The gh stub saw the blocked label added to #7.
    assert_eq!(trial.json("labels-7.json")["labels"], serde_json::json!(["blocked"]));
}

#[test]
fn a_change_outside_scope_is_sent_back_before_anything_is_committed() {
    let trial = Trial::new("scope", 3);
    let (output, text) = trial.run("outside-scope-first", "approve");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("passed after 1 fix round(s)"), "{text}");
    // The rejected attempt was never committed. The one commit holds the
    // whole change, so it is named after the change, not after the fix.
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1"]);
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `develop` step"), "{prompt}");
    assert!(prompt.contains("outside the issue's scope: Other/X.swift"), "{prompt}");
    assert!(prompt.contains("Nothing of yours is committed yet"), "{prompt}");
    // Verify never ran on the rejected attempt.
    assert_eq!(trial.log().matches("\"step\":\"verify\"").count(), 1);
}

#[test]
fn an_accepted_flow_change_is_its_own_commit_and_is_what_gets_judged() {
    let trial = Trial::build("accept", WORKFLOW_WITH_ACCEPTANCE, ISSUE_WITH_FLOW);
    let (output, text) = trial.run_ruling("asks-for-a-flow-change", "approve", "accept");
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("fix round"), "an accepted request needs no fix round: {text}");
    assert_eq!(
        trial.commits(),
        vec!["test(acceptance): flows for #7", "feat(a): attempt 1", "test(acceptance): accept flow change for #7"]
    );
    assert_eq!(trial.stub("claude.roles"), "acceptance\nruling\nreview");
    assert_eq!(trial.stub("codex.count"), "1");

    // The writer was shown the request, and the reviewer judged the commit
    // that holds the changed flow, knowing the flow was changed.
    let ruling = trial.stub("claude.prompt.2");
    assert!(ruling.contains("a.yaml: drop the last assertion"), "{ruling}");
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    let head = trial.git(&worktree, &["rev-parse", "HEAD"]);
    let review = trial.stub("claude.prompt.3");
    assert!(review.contains(&format!("Commit under review: `{head}`")), "{review}");
    assert!(review.contains("accepted a flow change request"), "{review}");
    // The developer saw the writer's notes and the red check ran on the new flow.
    assert!(trial.stub("codex.prompt.1").contains("the element must be tappable"));
    assert!(text.contains("red: running ./verify.sh --red '.maestro/a.yaml'"), "{text}");
    assert!(trial.log().contains("\"step\":\"flow-ruling\""));
}

#[test]
fn a_rejected_flow_change_keeps_the_code_the_same_pass_changed() {
    // The pass that asked also changed the code (my-favorite-thing #95).
    // A rejection says the flow stands, not that the code is wrong, so the
    // code goes on to verify instead of back to the developer.
    let trial = Trial::build("reject", WORKFLOW_WITH_ACCEPTANCE, ISSUE_WITH_FLOW);
    let (output, text) = trial.run_ruling("asks-for-a-flow-change", "approve", "reject");
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("fix round"), "a rejection lost a round: {text}");
    assert_eq!(trial.commits(), vec!["test(acceptance): flows for #7", "feat(a): attempt 1"]);
    // The flow is untouched since the writer's commit.
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert_eq!(trial.git(&worktree, &["log", "--format=%s", "origin/dev..HEAD", "--", ".maestro"]), "test(acceptance): flows for #7");
    assert_eq!(trial.stub("claude.roles"), "acceptance\nruling\nreview");
    assert_eq!(trial.stub("codex.count"), "1");
    // A request is only for a flow that is wrong, and the reviewer sends
    // ideas for new flows to a person, not through the developer.
    let developer = trial.stub("codex.prompt.1");
    assert!(developer.contains("never to pass on a reviewer's idea for an extra flow"), "{developer}");
    let reviewer = trial.stub("claude.prompt.3");
    assert!(reviewer.contains("Don't ask the developer to edit a flow or to request a new one"), "{reviewer}");
}

#[test]
fn a_rejection_the_code_then_fails_on_is_named_in_the_next_round() {
    // The code went on after the rejection and failed verify. The developer
    // is told its request was turned down, so it doesn't ask again.
    let trial = Trial::build("reject-then-fail", WORKFLOW_WITH_ACCEPTANCE, ISSUE_WITH_FLOW);
    let (output, text) = trial.run_ruling("asks-and-misses", "approve", "reject");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("passed after 1 fix round(s)"), "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `verify` step"), "{prompt}");
    assert!(prompt.contains("rejected your flow change request"), "{prompt}");
    assert!(prompt.contains("the criteria require that assertion"), "{prompt}");
}

#[test]
fn a_request_with_no_code_change_is_ruled_on_and_a_rejection_sends_it_back() {
    // The pass changed no file and only asked (my-favorite-thing #116). The
    // request is ruled on, not stopped by the changes gate.
    let trial = Trial::build("asks-only-reject", WORKFLOW_WITH_ACCEPTANCE, ISSUE_WITH_FLOW);
    let (output, text) = trial.run_ruling("only-asks", "approve", "reject");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("passed after 2 fix round(s)"), "{text}");
    assert_eq!(trial.stub("claude.roles"), "acceptance\nruling\nreview");
    assert_eq!(trial.commits(), vec!["test(acceptance): flows for #7", "feat(a): attempt 1", "feat(a): attempt 3"]);
    let prompt = trial.stub("codex.prompt.3");
    assert!(prompt.contains("rejected your flow change request"), "{prompt}");
    assert!(prompt.contains("the criteria require that assertion"), "{prompt}");
    assert!(prompt.contains("at the `develop` step"), "{prompt}");
}

#[test]
fn a_request_with_no_code_change_is_ruled_on_and_an_acceptance_edits_the_flow() {
    let trial = Trial::build("asks-only-accept", WORKFLOW_WITH_ACCEPTANCE, ISSUE_WITH_FLOW);
    let (output, text) = trial.run_ruling("only-asks", "approve", "accept");
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("changed no files"), "the changes gate stopped a request: {text}");
    assert_eq!(trial.stub("claude.roles"), "acceptance\nruling\nreview");
    assert_eq!(
        trial.commits(),
        vec!["test(acceptance): flows for #7", "feat(a): attempt 1", "test(acceptance): accept flow change for #7", "feat(a): attempt 3"]
    );
}

/// An issue with no flows of its own, whose scope leaves out `.maestro/`,
/// as BLNK-Swipe #231's.
const ISSUE_WITHOUT_FLOWS: &str = "<!-- factory:issue {\"v\":1,\"plan\":\"trial\",\"key\":\"a\",\"scope\":[\"Sources/\"],\"accept\":[\"A.swift carries the marker\"],\"flows\":[],\"accessibility_ids\":[]} -->\n\nRedraw the screen.\n";

/// A trial of that issue in a scoped workflow with an acceptance writer,
/// whose repository already has the flows `older.yaml` and `other.yaml`.
fn older_flow_trial(name: &str) -> Trial {
    let workflow = "workflow:\n  - acceptance: { module: agent/acceptance, vendor: claude }\n  - develop:    { module: agent/dev, vendor: codex }\n  - verify:     { module: check/verify-flows }\n  - review:     { module: agent/review, vendor: claude }\n  - full:       { module: check/verify-full }\non_fail:\n  verify: develop\n  review: develop\n  full: develop\n";
    flows_trial(name, workflow, ISSUE_WITHOUT_FLOWS, &["older", "other"])
}

#[test]
fn an_accepted_change_to_an_older_flow_is_the_developers_next_round() {
    // It opens its pull request, with no github block to wait on.
    let trial = older_flow_trial("older-flow");
    let (output, text) = trial.factory(&[], &[("STUB_DEV", "asks-about-an-older-flow"), ("STUB_REVIEW", "approve"), ("STUB_RULING", "accept-only")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("passed after 1 fix round(s)"), "{text}");
    assert_eq!(trial.stub("claude.roles"), "ruling\nreview");

    // The writer was told an issue without flows is no reason to reject, and
    // changed nothing. The gate let that pass.
    let ruling = trial.stub("claude.prompt.1");
    assert!(ruling.contains("## Flows you may change\n\nNone.") && ruling.contains("is no reason to reject"), "{ruling}");
    assert!(rows_of(&trial, "ruling-files").iter().all(|row| row["verdict"] == "pass"), "{text}");
    assert!(text.contains("flow-ruling: the developer may edit .maestro/older.yaml in its next round"), "{text}");

    // The next round was told it may edit that flow, and only that one, and
    // that every assertion stays.
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("accepted your flow change request") && prompt.contains("Centering the card before the tap"), "{prompt}");
    assert!(prompt.contains("You may edit `.maestro/older.yaml` and no other file in `.maestro/`"), "{prompt}");
    assert!(prompt.contains("- Never create or edit a file in `.maestro/`, apart from the older flow `.maestro/older.yaml`.") && prompt.contains("Keep every assertion"), "{prompt}");
    assert!(!trial.stub("codex.prompt.1").contains("apart from the older flow"));

    // Its self-check took the edited flow, and so did the round after.
    let answers = checks(&trial);
    assert_eq!(answers.len(), 1, "{answers:?}");
    let said = answer_text(&answers[0]);
    assert!(said.starts_with("Self-check 1 of 3 passed") && said.contains("`./verify.sh --only '.maestro/older.yaml'` exited 0"), "{said}");
    assert_eq!(stub_lines(&trial, "verify.args"), ["--only .maestro/older.yaml", "--only .maestro/older.yaml", ""], "{text}");

    // The developer's commit holds the flow change, and the reviewer was told.
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1", "feat(a): attempt 2"]);
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert_eq!(trial.git(&worktree, &["log", "--format=%s", "origin/dev..HEAD", "--", ".maestro"]), "feat(a): attempt 2");
    let review = trial.stub("claude.prompt.2");
    assert!(review.contains("the older flow `.maestro/older.yaml`, already on `dev`") && review.contains("Check that the change keeps every assertion"), "{review}");
    // So was the pull request.
    let body = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(body.contains("- Scope gate: passed, every changed file is inside the issue's scope, apart from the flows under Locked flows\n"), "{body}");
    assert!(body.contains("- Locked flows: the developer's change touches no file in `.maestro/` but the older flow `.maestro/older.yaml`, already on `dev`, which it changed in `"), "{body}");
}

#[test]
fn an_accepted_change_to_an_older_flow_lets_no_other_flow_change() {
    let trial = older_flow_trial("older-flow-other");
    let env = [("STUB_DEV", "asks-about-an-older-flow"), ("STUB_REVIEW", "approve"), ("STUB_RULING", "accept-only"), ("STUB_OLDER", "touches-another")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    // Neither the self-check nor the gate took the other flow.
    let refused = answer_text(&checks(&trial)[0]).to_string();
    assert!(refused.contains("acceptance flows are locked, but your change touches [\".maestro/other.yaml\"]"), "{refused}");
    let prompt = trial.stub("codex.prompt.3");
    assert!(prompt.contains("locked-flows gate") && prompt.contains("touches [\".maestro/other.yaml\"]"), "{prompt}");
    assert!(prompt.contains("In this round you may edit the older flow `.maestro/older.yaml`"), "{prompt}");
    // The leave held until the round that committed.
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1", "feat(a): attempt 3"]);
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert_eq!(trial.git(&worktree, &["diff", "--name-only", "origin/dev..HEAD", "--", ".maestro"]), ".maestro/older.yaml");
}

#[test]
fn an_accepted_request_for_a_flow_the_base_lacks_changes_nothing() {
    // Only a flow already on the base branch is an older flow. Otherwise
    // the writer must edit the issue's flows, as before.
    let trial = older_flow_trial("older-flow-missing");
    let env = [("STUB_DEV", "asks-about-an-older-flow"), ("STUB_REVIEW", "approve"), ("STUB_RULING", "accept-only"), ("STUB_OLDER", "missing")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("ruling-files gate: an accepted flow change must edit the issue's flows and nothing else. Changed: []"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1", "{text}");
}

/// An issue that adds `a.b` and whose flows also use `tabs.bar.home`, the
/// ID of a tab bar outside its scope.
const ISSUE_USING_A_TAB_ID: &str = "<!-- factory:issue {\"v\":1,\"plan\":\"trial\",\"key\":\"a\",\"scope\":[\"Sources/\"],\"accept\":[\"The element can be tapped\"],\"flows\":[],\"accessibility_ids\":[\"a.b\",\"tabs.bar.home\"]} -->\n\nAdd the element.\n";

/// A trial of that issue. With `tab_bar`, an earlier issue already made the
/// tab bar, in `App/Tabs.swift`.
fn tab_id_trial(name: &str, tab_bar: bool) -> Trial {
    let workflow = "workflow:\n  - develop: { module: agent/dev, vendor: codex }\n  - verify:  { module: check/verify }\n  - review:  { module: agent/review, vendor: claude }\non_fail:\n  verify: develop\n  review: develop\nlimits:\n  fix_rounds: 1\n";
    let trial = Trial::build(name, workflow, ISSUE_USING_A_TAB_ID);
    if tab_bar {
        let repo = trial.dir.join("repo");
        fs::create_dir_all(repo.join("App")).unwrap();
        fs::write(repo.join("App/Tabs.swift"), "Tab(\"Home\").accessibilityIdentifier(\"tabs.bar.home\")\n").unwrap();
        trial.git(&repo, &["add", "-A"]);
        trial.git(&repo, &["commit", "--quiet", "-m", "an earlier issue's tab bar"]);
        trial.git(&repo, &["push", "--quiet", "origin", "dev"]);
    }
    trial
}

#[test]
fn an_id_an_earlier_issue_made_outside_the_scope_counts_as_implemented() {
    let trial = tab_id_trial("id-elsewhere", true);
    let (output, text) = trial.factory(&["--no-pr"], &[("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "approve")]);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("ids-implemented gate"), "{text}");
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1"]);
    assert_eq!(trial.stub("codex.prompt.2"), "", "a fix round was spent");
    // The developer is told how the IDs are checked, and to leave existing ones alone.
    let prompt = trial.stub("codex.prompt.1");
    assert!(prompt.contains("as a string literal"), "{prompt}");
    assert!(prompt.contains("already has is done"), "{prompt}");
}

#[test]
fn an_id_found_nowhere_in_the_code_sends_the_developer_back() {
    let trial = tab_id_trial("id-nowhere", false);
    let (_, text) = trial.factory(&["--no-pr"], &[("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "approve")]);
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("not string literals anywhere in the app's code: [\"tabs.bar.home\"]"), "{prompt}\n{text}");
    assert!(prompt.contains("at the `develop` step"), "{prompt}");
}

#[test]
fn a_developer_that_writes_null_as_text_asks_for_no_flow_change() {
    let trial = Trial::build("null-text", WORKFLOW_WITH_ACCEPTANCE, ISSUE_WITH_FLOW);
    let (output, text) = trial.run_ruling("null-as-text", "approve", "reject");
    assert!(output.status.success(), "{text}");
    // No ruling, and no round lost to one: the first commit goes on to verify and review.
    assert_eq!(trial.stub("claude.roles"), "acceptance\nreview");
    assert_eq!(trial.commits(), vec!["test(acceptance): flows for #7", "feat(a): attempt 1"]);
    assert!(!text.contains("Flow change requested"), "{text}");
}

#[test]
fn a_scoped_round_runs_only_the_issues_flows() {
    let workflow = WORKFLOW_WITH_ACCEPTANCE.replace("module: check/verify }", "module: check/verify-flows }").replace(
        "vendor: claude }\non_fail:",
        "vendor: claude }\n  - full:       { module: check/verify-full }\non_fail:\n  full: develop",
    );
    assert!(workflow.contains("check/verify-flows") && workflow.contains("  - full:"), "{workflow}");
    let trial = Trial::build("scoped", &workflow, ISSUE_WITH_FLOW);
    let (output, text) = trial.factory(&["--no-pr"], &[("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "approve")]);
    assert!(output.status.success(), "{text}");
    let args = trial.stub("verify.args");
    assert!(args.lines().any(|line| line == "--only .maestro/a.yaml"), "{args}");
    // The developer and the reviewer are told what a round runs.
    let dev = trial.stub("codex.prompt.1");
    assert!(dev.contains("runs this issue's flows each round"), "{dev}");
    assert_eq!(trial.stub("claude.roles"), "acceptance\nreview");
    let review = trial.stub("claude.prompt.2");
    assert!(review.contains("the whole suite runs once after this review"), "{review}");
    // A project without devices names ios to every agent, and the review
    // keeps the acceptance writer's note.
    let sentence = "This issue is for the ios device. Its acceptance flows (maestro) are in `.maestro/`.";
    for prompt in [&trial.stub("claude.prompt.1"), &dev, &review] {
        assert!(prompt.contains(sentence), "{prompt}");
    }
    assert!(review.contains("Written before development by claude"), "{review}");
}

#[test]
fn a_round_for_an_issue_without_flows_runs_no_flow() {
    let trial = Trial::build("no-flows", WORKFLOW_WITH_FULL_RUN, ISSUE_BODY);
    let (output, text) = trial.run("right-first-time", "approve");
    assert!(output.status.success(), "{text}");
    // The round names no flow, then the full run names none either: it runs them all.
    assert_eq!(fs::read_to_string(trial.dir.join("stub/verify.args")).unwrap(), "--only\n\n", "{text}");
    let dev = trial.stub("codex.prompt.1");
    assert!(dev.contains("runs this issue's flows each round. After the review approves, the whole suite runs once"), "{dev}");
    assert_eq!(trial.stub("claude.roles"), "review");
    let review = trial.stub("claude.prompt.1");
    assert!(review.contains("This round ran the issue's flows, and the whole suite runs once after this review."), "{review}");
}

#[test]
fn an_old_workflow_tells_the_agents_every_round_runs_every_flow() {
    let trial = Trial::new("every-flow", 3);
    let (output, text) = trial.run("right-first-time", "changes-once");
    assert!(output.status.success(), "{text}");
    // The first prompt, then the fix round's.
    for file in ["codex.prompt.1", "codex.prompt.2"] {
        let dev = trial.stub(file);
        assert!(dev.contains("runs every flow in `.maestro/` each round."), "{dev}");
        assert!(!dev.contains("whole suite"), "{dev}");
    }
    let review = trial.stub("claude.prompt.1");
    assert!(review.contains("This round ran every flow in `.maestro/`."), "{review}");
    assert!(!review.contains("whole suite"), "{review}");
}

/// A project that lists the iPhone, then the iPad, with issue 7 labelled
/// for the iPad.
fn ipad_trial(name: &str) -> Trial {
    let devices = "devices:\n  ios:  { acceptance: maestro, simulator: iphone }\n  ipad: { acceptance: maestro, simulator: ipad }\n";
    Trial::build(name, &format!("{}{devices}", plain_workflow(3)), ISSUE_BODY).with_labels(&["device:ipad"])
}

#[test]
fn a_project_without_devices_runs_as_ios() {
    let trial = Trial::new("no-devices", 3);
    let (output, text) = trial.run("fix-on-second", "approve");
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.stub("verify.device").lines().count(), 2, "{text}");
    assert!(trial.stub("verify.device").lines().all(|line| line == "ios maestro ios iphone .maestro"), "{}", trial.stub("verify.device"));
    assert!(text.contains("device: ios (maestro, iPhone simulators)"), "{text}");
}

#[test]
fn an_ipad_issue_runs_the_ipad_profile() {
    // factory.yaml lists ios then ipad, and issue #7 carries device:ipad.
    // The run opens its pull request, with no github block to wait on.
    let trial = ipad_trial("ipad");
    let (output, text) = trial.factory(&[], &[("STUB_DEV", "fix-on-second"), ("STUB_REVIEW", "approve")]);
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.stub("verify.device").lines().count(), 2, "{text}");
    assert!(trial.stub("verify.device").lines().all(|line| line == "ipad maestro ios,ipad ipad .maestro/ipad"), "{}", trial.stub("verify.device"));
    assert!(text.contains("device: ipad (maestro, iPad simulators)"), "{text}");
    // The developer and the reviewer are told the device, its kind and its folder.
    let sentence = "This issue is for the ipad device. Its acceptance flows (maestro) are in `.maestro/ipad/`.";
    let developer = trial.stub("codex.prompt.1");
    assert!(developer.contains(sentence), "{developer}");
    assert!(developer.contains("runs every flow in `.maestro/ipad/` each round."), "{developer}");
    let reviewer = trial.stub("claude.prompt.1");
    assert!(reviewer.contains(sentence), "{reviewer}");
    assert!(reviewer.contains("runs flows in `.maestro/ipad/`"), "{reviewer}");
    assert!(reviewer.contains("This round ran every flow in `.maestro/ipad/`."), "{reviewer}");
    // The pull request names the device, before the scope gate.
    let body = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(body.contains("`\n- Device: ipad, flows in `.maestro/ipad/`\n- Scope gate: passed"), "{body}");
}

#[test]
fn an_issue_for_an_unlisted_device_stops_before_any_step() {
    // A project without devices, and issue #7 carries device:macos.
    let trial = Trial::new("unlisted-device", 3).with_labels(&["device:macos"]);
    let (output, text) = trial.run("fix-on-second", "approve");
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("FAILED before any step: device:macos isn't in factory.yaml's devices (ios)"), "{text}");
    assert_eq!(trial.stub("codex.count"), "", "no agent ran");
    assert_eq!(trial.json("labels-7.json")["labels"], serde_json::json!(["blocked"]));
    // No worktree and no run files.
    assert!(!trial.dir.join("home/worktrees/o__r/issue-7").exists(), "{text}");
    assert!(!trial.dir.join("home/runs/o__r/issue-7").exists(), "{text}");
}

#[test]
fn a_developer_edit_to_an_ipad_flow_is_sent_back() {
    // The developer's first pass also writes .maestro/ipad/extra.yaml.
    let trial = ipad_trial("ipad-locked");
    let (output, text) = trial.run("edits-an-ipad-flow", "approve");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("passed after 1 fix round(s)"), "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `develop` step"), "{prompt}");
    assert!(prompt.contains("locked-flows gate") && prompt.contains(".maestro/ipad/extra.yaml"), "{prompt}");
    // The rejected pass was never committed, and no commit holds the flow.
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1"]);
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert_eq!(trial.git(&worktree, &["log", "--format=%s", "origin/dev..HEAD", "--", ".maestro"]), "");
}

/// Rounds run the issue's flows, and the full suite runs once after review.
const WORKFLOW_WITH_FULL_RUN: &str = "workflow:\n  - develop: { module: agent/dev, vendor: codex }\n  - verify:  { module: check/verify-flows }\n  - review:  { module: agent/review, vendor: claude }\n  - full:    { module: check/verify-full }\non_fail:\n  verify: develop\n  review: develop\n  full: develop\n";

#[test]
fn a_full_run_takes_every_free_simulator_up_to_its_number() {
    let trial = Trial::build("full-three", WORKFLOW_WITH_FULL_RUN, ISSUE_BODY).with_pools("{simulator: 3}");
    let (output, text) = trial.run("right-first-time", "approve");
    assert!(output.status.success(), "{text}");
    // The round holds one simulator. The full run holds all three.
    assert_eq!(trial.stub("verify.slots"), "1\n1,2,3", "{text}");
    assert!(text.contains("full: has simulators 1, 2, 3 of 3"), "{text}");
}

#[test]
fn a_full_run_with_one_simulator_takes_just_that() {
    let trial = Trial::build("full-one", WORKFLOW_WITH_FULL_RUN, ISSUE_BODY);
    let (output, text) = trial.run("right-first-time", "approve");
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.stub("verify.slots").lines().last(), Some("1"), "{text}");
}

/// An issue that adds these flows, each tapping the element `a.b`.
fn issue_adding(flows: &[&str]) -> String {
    let flows: Vec<String> = flows.iter().map(|stem| format!("{{\"file\":\"{stem}.yaml\",\"new\":true}}")).collect();
    let marker = format!("{{\"v\":1,\"plan\":\"trial\",\"key\":\"a\",\"scope\":[\"Sources/\"],\"accept\":[\"The element can be tapped\"],\"flows\":[{}],\"accessibility_ids\":[\"a.b\"]}}", flows.join(","));
    format!("<!-- factory:issue {marker} -->\n\nAdd the element.\n")
}

/// The calls verify.sh got, each as its arguments, its slots and every
/// simulator slot held at that moment: `("--red ...", "1,2", "1:red 2:red")`.
fn verify_calls(trial: &Trial) -> Vec<(String, String, String)> {
    let (args, slots, held) = (stub_lines(trial, "verify.args"), stub_lines(trial, "verify.slots"), stub_lines(trial, "verify.held"));
    assert!(args.len() == slots.len() && args.len() == held.len(), "{args:?} {slots:?} {held:?}");
    args.into_iter().zip(slots).zip(held).map(|((args, slots), held)| (args, slots, held)).collect()
}

#[test]
fn the_red_check_takes_every_free_simulator_and_lets_the_extra_ones_go() {
    let trial = Trial::build("red-slots", WORKFLOW_WITH_ACCEPTANCE, &issue_adding(&["a", "b", "c"])).with_pools("{simulator: 3}").with_red_shards();
    let env = [("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "approve"), ("STUB_NEW_FLOWS", "a b c")];
    let (output, text) = trial.run_with(&env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("red: has simulators 1, 2, 3 of 3"), "{text}");
    // Red held all three for its three flows, and only while it ran: the
    // verify round after it holds its one, and nobody holds the others.
    let calls = verify_calls(&trial);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0], ("--red .maestro/a.yaml .maestro/b.yaml .maestro/c.yaml".to_string(), "1,2,3".to_string(), "1:red 2:red 3:red".to_string()));
    assert_eq!((calls[1].1.as_str(), calls[1].2.as_str()), ("1", "1:verify"), "{calls:?}");
    // Nothing is held once the run is over.
    assert!(!fs::read_dir(trial.dir.join("home/locks")).unwrap().flatten().any(|entry| entry.file_name().to_string_lossy().ends_with(".holder")), "{text}");
}

#[test]
fn the_red_check_holds_one_simulator_when_verify_sh_does_not_split_it() {
    // Today's template: its red mode uses the first slot only, so red takes
    // that one, as before, and leaves the two free ones to other issues.
    let trial = Trial::build("red-slots-unsplit", WORKFLOW_WITH_ACCEPTANCE, &issue_adding(&["a", "b", "c"])).with_pools("{simulator: 3}");
    let env = [("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "approve"), ("STUB_NEW_FLOWS", "a b c")];
    let (output, text) = trial.run_with(&env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("red: takes one simulator, since verify.sh has no `# factory: red shards` line"), "{text}");
    assert!(text.contains("red: has simulator 1 of 3") && !text.contains("red: has simulators"), "{text}");
    let calls = verify_calls(&trial);
    assert_eq!(calls[0], ("--red .maestro/a.yaml .maestro/b.yaml .maestro/c.yaml".to_string(), "1".to_string(), "1:red".to_string()));
    assert_eq!((calls[1].1.as_str(), calls[1].2.as_str()), ("1", "1:verify"), "{calls:?}");
}

#[test]
fn the_red_check_takes_no_busy_simulator_and_no_more_than_its_flows() {
    // Another issue holds simulator 2. Red has two flows, so it takes 1 and
    // 3 without waiting for 2, and a pool of four leaves 4 alone.
    let trial = Trial::build("red-slots-busy", WORKFLOW_WITH_ACCEPTANCE, &issue_adding(&["a", "b"])).with_pools("{simulator: 4}").with_red_shards();
    fs::create_dir_all(trial.dir.join("home/locks")).unwrap();
    let busy = fs::OpenOptions::new().create(true).truncate(false).write(true).open(trial.dir.join("home/locks/simulator-2.lock")).unwrap();
    busy.try_lock().unwrap();
    let env = [("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "approve"), ("STUB_NEW_FLOWS", "a b")];
    let (output, text) = trial.run_with(&env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("red: has simulators 1, 3 of 4"), "{text}");
    assert!(!text.contains("waiting for a free simulator"), "{text}");
    let calls = verify_calls(&trial);
    assert_eq!((calls[0].1.as_str(), calls[0].2.as_str()), ("1,3", "1:red 3:red"), "{calls:?}");
    assert_eq!((calls[1].1.as_str(), calls[1].2.as_str()), ("1", "1:verify"), "{calls:?}");
    drop(busy);
}

#[test]
fn the_red_check_never_uses_a_lent_mac() {
    // A Mac is lent and this one is paused for full runs. Red still runs
    // here, on this Mac's own free simulators, and gets no flows runner
    // even when the engine was started with one.
    let trial = Trial::build("red-not-lent", WORKFLOW_WITH_ACCEPTANCE, &issue_adding(&["a", "b", "c"])).with_red_shards();
    fs::write(trial.dir.join("home/config.yaml"), "pools: {simulator: 2}\nhere_paused: true\nremote_simulators: [{ host: m, user: r, slots: 3 }]\n").unwrap();
    let ssh = trial.dir.join("ssh");
    executable(&ssh, "#!/bin/sh\necho \"$*\" >> \"$STUB_DIR/ssh.calls\"\nexit 255\n");
    let runner = trial.dir.join("runner");
    executable(&runner, "#!/bin/sh\necho \"$*\" >> \"$STUB_DIR/runner.calls\"\nexit 1\n");
    let env = [
        ("STUB_DEV", "adds-its-id"),
        ("STUB_REVIEW", "approve"),
        ("STUB_NEW_FLOWS", "a b c"),
        ("FACTORY_SSH", ssh.to_str().unwrap()),
        ("FACTORY_FLOWS_RUNNER", runner.to_str().unwrap()),
    ];
    let (output, text) = trial.run_with(&env);
    assert!(output.status.success(), "{text}");
    let calls = verify_calls(&trial);
    assert!(calls[0].0.starts_with("--red "), "{calls:?}");
    assert_eq!((calls[0].1.as_str(), calls[0].2.as_str()), ("1,2", "1:red 2:red"), "{calls:?}");
    // No check was offered a runner, and nothing asked the lent Mac.
    assert_eq!(stub_lines(&trial, "verify.runner"), ["", ""], "{text}");
    assert!(!trial.dir.join("stub/ssh.calls").exists() && !trial.dir.join("stub/runner.calls").exists(), "{text}");
}

/// An issue that relies on the flow `a.yaml`, which is already there.
const ISSUE_KEEPING_A_FLOW: &str = "<!-- factory:issue {\"v\":1,\"plan\":\"trial\",\"key\":\"a\",\"scope\":[\"Sources/\"],\"accept\":[\"A.swift carries the marker\"],\"flows\":[{\"file\":\"a.yaml\",\"new\":false}]} -->\n\nAdd the file.\n";

/// A trial of that issue with the full run after review. The repository
/// has the flows `a.yaml` and `b.yaml`.
fn full_run_trial(name: &str) -> Trial {
    flows_trial(name, WORKFLOW_WITH_FULL_RUN, ISSUE_KEEPING_A_FLOW, &["a", "b"])
}

/// A trial whose repository has these flows in `.maestro/`, and ignores
/// `build/` as a project does, because verify.sh writes its report there.
fn flows_trial(name: &str, workflow: &str, issue: &str, flows: &[&str]) -> Trial {
    let trial = Trial::build(name, workflow, issue);
    let repo = trial.dir.join("repo");
    fs::create_dir_all(repo.join(".maestro")).unwrap();
    for flow in flows {
        fs::write(repo.join(format!(".maestro/{flow}.yaml")), "appId: com.example.trial\n---\n- launchApp\n").unwrap();
    }
    fs::write(repo.join(".gitignore"), "build/\n").unwrap();
    trial.git(&repo, &["add", "-A"]);
    trial.git(&repo, &["commit", "--quiet", "-m", "flows and build/ ignored"]);
    trial.git(&repo, &["push", "--quiet", "origin", "dev"]);
    trial
}

/// The lines of verify.args that a round wrote, oldest first. A full run
/// has no arguments.
fn round_lines(trial: &Trial) -> Vec<String> {
    trial.stub("verify.args").lines().filter(|line| line.starts_with("--only")).map(str::to_string).collect()
}

/// What the developer's self-checks answered, oldest first.
fn checks(trial: &Trial) -> Vec<serde_json::Value> {
    trial.stub("checks").lines().map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("not an answer: {e}: {line}"))).collect()
}

fn answer_text(answer: &serde_json::Value) -> &str {
    answer["content"][0]["text"].as_str().unwrap_or("")
}

/// A stand-in's file, a line for each time it was written to, blank ones too.
fn stub_lines(trial: &Trial, file: &str) -> Vec<String> {
    fs::read_to_string(trial.dir.join("stub").join(file)).unwrap_or_default().lines().map(str::to_string).collect()
}

/// The one run folder of issue 7.
fn run_folder(trial: &Trial) -> PathBuf {
    let runs: Vec<PathBuf> = fs::read_dir(trial.dir.join("home/runs/o__r/issue-7")).unwrap().flatten().map(|entry| entry.path()).collect();
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0].clone()
}

#[test]
fn a_developer_that_checks_its_own_work_hands_over_what_passes_verify() {
    let trial = full_run_trial("self-check");
    let (output, text) = trial.run("self-checks", "approve");
    assert!(output.status.success(), "{text}");
    // One develop call, no fix round: the round passed verify the first time.
    assert_eq!(trial.stub("codex.count"), "1", "{text}");
    assert!(!text.contains("fix round"), "{text}");
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1"]);

    // The call could ask, and its sandbox stayed as it was.
    let args = trial.stub("codex.args.1");
    assert!(args.contains("--sandbox workspace-write") && args.contains("mcp_servers.factory.command="), "{args}");
    let prompt = trial.stub("codex.prompt.1");
    assert!(prompt.contains("Call the `self_check` tool") && prompt.contains("at most 3 times") && prompt.contains("`.maestro/a.yaml`"), "{prompt}");

    // Its first check failed with verify's own words, and its second, after
    // the fix, passed. Each ran the verify step's command on the issue's flow.
    let answers = checks(&trial);
    assert_eq!(answers.len(), 2, "{answers:?}");
    let (first, second) = (answer_text(&answers[0]), answer_text(&answers[1]));
    assert_eq!((&answers[0]["isError"], &answers[1]["isError"]), (&serde_json::json!(false), &serde_json::json!(false)));
    assert!(first.starts_with("Self-check 1 of 3 failed") && first.contains("Sources/A.swift lacks the FIXED marker") && first.contains("You have 2 self-checks left"), "{first}");
    assert!(second.starts_with("Self-check 2 of 3 passed") && second.contains("`./verify.sh --only '.maestro/a.yaml'` exited 0") && second.contains("You have 1 self-check left"), "{second}");
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml"; 3], "{text}");
    // Each check held this Mac's simulator, and had no flows runner that
    // could send its flows to a lent Mac. Only the full run had one.
    assert_eq!(stub_lines(&trial, "verify.slots"), ["1", "1", "1", "1"]);
    assert_eq!(stub_lines(&trial, "verify.runner"), ["", "", "", "runner"]);

    // One line per check in the run's log, its output next to the call's
    // files, and a row of its own in the steps table.
    assert!(text.contains("develop: self-check 1 of 3 failed in") && text.contains("develop: self-check 2 of 3 passed in"), "{text}");
    let folder = run_folder(&trial);
    let failed = fs::read_to_string(folder.join("01-develop-1.self-check-1.stdout.log")).unwrap();
    assert!(failed.contains("lacks the FIXED marker"), "{failed}");
    assert!(folder.join("01-develop-1.self-check-2.stderr.log").exists());
    let rows: Vec<serde_json::Value> = trial.log().lines().map(|line| serde_json::from_str(line).unwrap()).filter(|row: &serde_json::Value| row["step"] == "self-check").collect();
    let rows: Vec<(String, String, u64, bool)> = rows.iter().map(|row| (row["verdict"].as_str().unwrap().to_string(), row["module"].as_str().unwrap().to_string(), row["attempt"].as_u64().unwrap(), row["vendor"].is_null())).collect();
    assert_eq!(rows, [("fail".to_string(), "check/verify-flows".to_string(), 1, true), ("pass".to_string(), "check/verify-flows".to_string(), 2, true)]);
}

#[test]
fn a_fourth_self_check_in_one_call_is_refused() {
    let trial = full_run_trial("self-check-cap");
    let (output, text) = trial.run("self-checks-past-the-cap", "approve");
    assert!(output.status.success(), "{text}");
    let answers = checks(&trial);
    assert_eq!(answers.len(), 4, "{answers:?}");
    for (n, answer) in answers.iter().take(3).enumerate() {
        let said = answer_text(answer);
        assert!(said.starts_with(&format!("Self-check {} of 3 passed", n + 1)) && answer["isError"] == false, "{said}");
        // An empty list of flows only builds and runs the unit tests.
        assert!(said.contains("`./verify.sh --only ` exited 0"), "{said}");
    }
    let fourth = answer_text(&answers[3]);
    assert!(answers[3]["isError"] == true && fourth.contains("The cap is reached") && fourth.contains("did not run"), "{fourth}");
    assert!(text.contains("develop: self-check refused, the cap of 3 is reached"), "{text}");
    // Three checks ran, then the step's own verify and the full run.
    assert_eq!(stub_lines(&trial, "verify.args"), ["--only", "--only", "--only", "--only .maestro/a.yaml", ""], "{text}");
}

#[test]
fn a_self_check_runs_only_a_change_the_engine_would_accept() {
    let trial = full_run_trial("self-check-scope");
    let (output, text) = trial.run("self-check-outside-scope", "approve");
    assert!(output.status.success(), "{text}");
    let answers = checks(&trial);
    assert_eq!(answers.len(), 2, "{answers:?}");
    // An edited verify.sh is outside the scope, so nothing ran it.
    let outside = answer_text(&answers[0]);
    assert!(answers[0]["isError"] == true && outside.contains("outside the issue's scope: verify.sh") && outside.contains("does not count"), "{outside}");
    // A flow that is not the issue's is never put on a command line.
    let unknown = answer_text(&answers[1]);
    assert!(answers[1]["isError"] == true && unknown.contains("`nope.yaml` is not among this issue's flows") && unknown.contains("`.maestro/a.yaml`"), "{unknown}");
    // Only the step's own verify and the full run ran verify.sh.
    assert_eq!(stub_lines(&trial, "verify.args"), ["--only .maestro/a.yaml", ""], "{text}");
    assert!(!trial.log().contains("\"step\":\"self-check\""));
}

/// The rows of `requests.jsonl` for one step, in order.
fn rows_of(trial: &Trial, step: &str) -> Vec<serde_json::Value> {
    trial.log().lines().map(|line| serde_json::from_str(line).unwrap()).filter(|row: &serde_json::Value| row["step"] == step).collect()
}

#[test]
fn time_spent_on_self_checks_is_added_to_the_call_s_limit() {
    let trial = full_run_trial("self-check-time");
    // A minute is 200 ms here: the call may take 6 s of its own, and a
    // self-check 4 s. The developer's two checks take 2.5 s each, and its
    // own work 1 s after each, so 7 s in all and 2 s of its own.
    let env = [("STUB_DEV", "slow-self-checks"), ("STUB_REVIEW", "approve"), ("FACTORY_TEST_MINUTE_MS", "200"), ("STUB_CHECK_SLEEP", "2.5"), ("STUB_OWN_WORK", "1")];
    let (output, text) = trial.run_with(&env);
    assert!(output.status.success(), "{text}");
    // Both checks ran and passed, and the call handed over: it was not cut off.
    let answers = checks(&trial);
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert!(answers.iter().all(|answer| answer_text(answer).contains("passed")), "{answers:?}");
    assert!(text.contains("develop: replied in") && !text.contains("cut off") && !text.contains("timed out"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1", "{text}");
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1"]);
    // The log says each time the limit moved.
    let moved: Vec<&str> = text.lines().filter(|line| line.contains("develop: self-checks took")).collect();
    assert_eq!(moved.len(), 2, "{text}");
    assert!(moved.iter().all(|line| line.contains("so the call's limit moves from 6 s to")), "{moved:?}");
    // The call ran past its own limit, on the time its checks added.
    let develop = rows_of(&trial, "develop");
    assert_eq!(develop.len(), 1, "{develop:?}");
    assert!(develop[0]["duration_ms"].as_u64().unwrap() > 6_000 && develop[0]["timed_out"] == false, "{develop:?}");
}

#[test]
fn flows_the_full_run_failed_join_the_next_rounds() {
    let trial = full_run_trial("carry");
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_FULL", "report")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml", "--only .maestro/a.yaml .maestro/b.yaml"], "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("now run in every round until a full run passes: `.maestro/b.yaml`."), "{prompt}");
    assert!(!prompt.contains("Maestro also reported"), "{prompt}");
    assert!(prompt.contains("runs this issue's flows each round"), "{prompt}");
    // The second reviewer is told the round also ran the carried flows.
    assert_eq!(trial.stub("claude.roles"), "review\nreview");
    let first = trial.stub("claude.prompt.1");
    assert!(first.contains("This round ran the issue's flows, and the whole suite runs once after this review."), "{first}");
    let second = trial.stub("claude.prompt.2");
    let carried = "This round ran the issue's flows and those a failed full run carried, and the whole suite runs once after this review.";
    assert!(second.contains(carried), "{second}");
}

#[test]
fn a_full_run_that_fails_without_a_report_carries_nothing() {
    let trial = full_run_trial("carry-none");
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_FULL", "no-report")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml", "--only .maestro/a.yaml"], "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `full` step"), "{prompt}");
    assert!(!prompt.contains("now run in every round"), "{prompt}");
}

#[test]
fn carried_flows_survive_a_restart() {
    let trial = full_run_trial("carry-resume");
    // The mark is there until the full run fails, so the run is cut off at
    // the verify round after it, not the one before.
    let mark = trial.dir.join("stub/crash");
    fs::write(&mark, "not yet").unwrap();
    let cut = [
        ("STUB_DEV", "right-first-time"),
        ("STUB_REVIEW", "approve"),
        ("STUB_FULL", "report"),
        ("FACTORY_TEST_CRASH_AT", "verify"),
        ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap()),
    ];
    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml"], "{text}");
    assert_eq!(trial.stub("codex.count"), "2");

    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'verify'"), "{text}");
    assert_eq!(trial.stub("codex.count"), "2");
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml", "--only .maestro/a.yaml .maestro/b.yaml"], "{text}");
}

#[test]
fn an_old_workflow_reads_no_failed_flows_from_a_stale_report() {
    // The red check leaves a report in which flow a failed. The first verify
    // then fails before any flow runs, as when the build fails.
    let trial = flows_trial("stale-old", WORKFLOW_WITH_ACCEPTANCE, ISSUE_WITH_FLOW, &[]);
    let env = [("STUB_DEV", "id-then-fixed"), ("STUB_REVIEW", "approve"), ("STUB_RED_REPORT", "1")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `verify` step") && prompt.contains("lacks the FIXED marker"), "{prompt}");
    assert!(!prompt.contains("now run in every round"), "{prompt}");
    assert!(!prompt.contains("Maestro also reported"), "{prompt}");
}

#[test]
fn an_old_workflow_carries_no_flows() {
    // Every round runs every flow, so a failed flow has nothing to join.
    let workflow = "workflow:\n  - develop: { module: agent/dev, vendor: codex }\n  - verify:  { module: check/verify }\n  - review:  { module: agent/review, vendor: claude }\non_fail:\n  verify: develop\n  review: develop\n";
    let trial = flows_trial("carry-old", workflow, ISSUE_KEEPING_A_FLOW, &["a", "b"]);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_FULL", "report")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `verify` step") && prompt.contains("flows: failed"), "{prompt}");
    assert!(!prompt.contains("now run in every round"), "{prompt}");
    assert!(!prompt.contains("Maestro also reported"), "{prompt}");
}

/// The template's workflow without research: the red check, scoped rounds,
/// and the full run after review.
const WORKFLOW_WITH_RED_AND_FULL_RUN: &str = "workflow:
  - acceptance: { module: agent/acceptance, vendor: claude }
  - red:        { module: check/acceptance-red }
  - develop:    { module: agent/dev, vendor: codex }
  - verify:     { module: check/verify-flows }
  - review:     { module: agent/review, vendor: claude }
  - full:       { module: check/verify-full }
on_fail:
  red: acceptance
  verify: develop
  review: develop
  full: develop
";

#[test]
fn a_full_run_reads_only_the_report_it_wrote() {
    // The red check leaves a report in which flow a failed. The full run
    // then fails and leaves none.
    let trial = flows_trial("stale-full", WORKFLOW_WITH_RED_AND_FULL_RUN, ISSUE_WITH_FLOW, &[]);
    let env = [("STUB_DEV", "id-then-fixed"), ("STUB_REVIEW", "approve"), ("STUB_RED_REPORT", "1"), ("STUB_FULL", "no-report")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    let prompt = trial.stub("codex.prompt.3");
    assert!(prompt.contains("at the `full` step"), "{prompt}");
    assert!(!prompt.contains("now run in every round"), "{prompt}");
    assert!(!prompt.contains("Maestro also reported"), "{prompt}");
}

/// A Maestro that passes every flow file it's given, in one second each.
/// It is 2.12.1.
const MAESTRO: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 2.12.1
  exit 0
fi
out=""; flows=""; device=""; debug=""
while [ $# -gt 0 ]; do
  case "$1" in
    --output) out="$2"; shift 2 ;;
    --device) device="$2"; shift 2 ;;
    --debug-output) debug="$2"; shift 2 ;;
    --format) shift 2 ;;
    test) shift ;;
    *) flows="$flows $1"; shift ;;
  esac
done
# A folder for each flow under the debug output, as Maestro leaves.
if [ -n "$debug" ]; then
  for f in $flows; do
    stem=$(basename "$f" .yaml)
    mkdir -p "$debug/.maestro/tests/2026-12-20_201304/$stem/logs"
    echo "$stem on $device" > "$debug/.maestro/tests/2026-12-20_201304/$stem/logs/maestro.log"
  done
fi
# With STUB_NO_REPORT naming a device, its first run dies with no report.
if [ -n "$STUB_NO_REPORT" ] && [ "$device" = "$STUB_NO_REPORT" ] && [ ! -f "$STUB_DIR/maestro.lost" ]; then
  touch "$STUB_DIR/maestro.lost"
  exit 1
fi
# With STUB_MAESTRO_FLAKY naming a flow, it fails the first time it runs.
code=0
{
  echo '<testsuites><testsuite name="Test Suite">'
  for f in $flows; do
    stem=$(basename "$f" .yaml)
    status=SUCCESS
    if [ "$stem" = "$STUB_MAESTRO_FLAKY" ] && [ ! -f "$STUB_DIR/maestro.flaky" ]; then
      touch "$STUB_DIR/maestro.flaky"
      status=ERROR; code=1
    fi
    echo "<testcase id=\"$stem\" name=\"$stem\" file=\"$f\" time=\"1.0\" status=\"$status\"/>"
  done
  echo '</testsuite></testsuites>'
} > "$out"
exit $code
"#;

#[test]
fn the_scoped_full_run_gets_the_flows_runner() {
    let trial = flows_trial("flows-runner", &queued_workflow(), ISSUE_BODY, &["a", "b"]);
    executable(&trial.dir.join("bin/maestro"), MAESTRO);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("STUB_FULL", "runner")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    // Raw, not through `stub()`: a full call's line is empty.
    let args = fs::read_to_string(trial.dir.join("stub/verify.args")).unwrap_or_default();
    let runner = fs::read_to_string(trial.dir.join("stub/verify.runner")).unwrap_or_default();
    let calls: Vec<(&str, &str)> = args.lines().zip(runner.lines()).collect();
    assert_eq!(calls.len(), args.lines().count(), "{args}\n{runner}");
    assert!(calls.iter().any(|(args, _)| args.is_empty()), "no full run: {args}");
    for (args, offered) in &calls {
        assert_eq!(*offered, if args.is_empty() { "runner" } else { "" }, "{args:?}: {runner}");
    }
    assert!(text.contains("  full: 2 flows, about 30 s each on 2 simulators"), "{text}");
    assert!(trial.dir.join("home/flow-times/o__r.json").is_file(), "{text}");
}

#[test]
fn flows_a_lost_simulator_never_ran_are_named_not_carried() {
    let trial = full_run_trial("flows-runner-lost");
    executable(&trial.dir.join("bin/maestro"), MAESTRO);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_FULL", "runner"), ("STUB_NO_REPORT", "U2")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    // Flow b went to the lost simulator: it is named, never carried.
    assert!(text.contains("  full: simulator 2 left no result (maestro exit 1), so 1 flow didn't run: .maestro/b.yaml"), "{text}");
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml", "--only .maestro/a.yaml"], "{text}");
}

/// Lists `factory-sim-1` to `-3` on iOS 27.2, and the Studio's `--devices`,
/// `U1` and `U2`, on it too. Both Macs have it.
const XCRUN_POOL: &str = r#"#!/bin/sh
if [ "$*" = "simctl list devices available -j" ]; then
  echo '{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-27-2":[{"name":"factory-sim-1","udid":"UDID-1"},{"name":"factory-sim-2","udid":"UDID-2"},{"name":"factory-sim-3","udid":"UDID-3"},{"name":"iPhone 17","udid":"U1"},{"name":"iPhone 17 Pro","udid":"U2"}]}}'
fi
exit 0
"#;

/// Stands in for `ssh` to a MacBook: runs `factory remote serve` for the
/// command in its last argument, with the MacBook's home and `PATH`.
const SSH_TO_MAC: &str = r#"#!/bin/sh
for last; do :; done
exec env SSH_ORIGINAL_COMMAND="$last" FACTORY_HOME="$STUB_MAC_HOME" PATH="$STUB_MAC_PATH" TMPDIR="$STUB_MAC_TMP" "$STUB_FACTORY" remote serve
"#;

#[test]
fn a_lent_mac_shows_in_the_engine_log() {
    let trial = flows_trial("lent-mac", WORKFLOW_WITH_FULL_RUN, ISSUE_KEEPING_A_FLOW, &["a", "b", "c", "d", "e"]);
    // Both Macs run these tools: Xcode 27B52, iOS 27.2, Maestro 2.12.1, quiet.
    let bin = trial.dir.join("bin");
    executable(&bin.join("maestro"), MAESTRO);
    executable(&bin.join("xcrun"), XCRUN_POOL);
    executable(&bin.join("xcodebuild"), "#!/bin/sh\necho 'Build version 27B52'\n");
    executable(&bin.join("top"), "#!/bin/sh\necho 'CPU usage: 82.0% idle'\nsleep 1\necho 'CPU usage: 82.0% idle'\n");
    executable(&bin.join("sysctl"), "#!/bin/sh\necho 1\n");
    executable(&trial.dir.join("ssh"), SSH_TO_MAC);
    for dir in ["mac-home", "mac-tmp"] {
        fs::create_dir_all(trial.dir.join(dir)).unwrap();
    }
    fs::write(trial.dir.join("home/config.yaml"), "remote_simulators: [{ host: m, user: r, slots: 3 }]\n").unwrap();
    let (ssh, mac_home, mac_tmp) = (trial.dir.join("ssh"), trial.dir.join("mac-home"), trial.dir.join("mac-tmp"));
    let mac_path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display());
    let env = [
        ("STUB_DEV", "right-first-time"),
        ("STUB_REVIEW", "approve"),
        ("STUB_FULL", "runner"),
        ("FACTORY_SSH", ssh.to_str().unwrap()),
        ("STUB_FACTORY", env!("CARGO_BIN_EXE_factory")),
        ("STUB_MAC_HOME", mac_home.to_str().unwrap()),
        ("STUB_MAC_PATH", &mac_path),
        ("STUB_MAC_TMP", mac_tmp.to_str().unwrap()),
    ];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("  full: 5 flows, about 30 s each on 5 simulators (2 here, 3 lent by m)"), "{text}");
    // Each of the MacBook's three simulators sent its report back.
    let shards = trial.dir.join("home/worktrees/o__r/issue-7/build/verify/shards");
    for n in 1..=3 {
        assert!(shards.join(format!("m-{n}.xml")).is_file(), "no m-{n}.xml: {text}");
    }
}

#[test]
fn an_old_workflow_never_gets_the_flows_runner() {
    let trial = Trial::build("flows-runner-old", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("right-first-time", "green", &[]);
    assert!(output.status.success(), "{text}");
    let runner = fs::read_to_string(trial.dir.join("stub/verify.runner")).unwrap_or_default();
    assert!(runner.lines().count() > 0, "verify never ran: {text}");
    assert!(!runner.contains("runner"), "{text}");
}

/// Scoped rounds and a full run, followed on GitHub: the shape the merge
/// queue applies to.
fn queued_workflow() -> String {
    format!("{WORKFLOW_WITH_FULL_RUN}github:\n  review_check: review\n")
}

/// How often verify ran the whole suite (no arguments) and how often a
/// scoped round (`--only`), read from the stub's raw log.
fn full_and_scoped_runs(trial: &Trial) -> (usize, usize) {
    let log = fs::read_to_string(trial.dir.join("stub/verify.args")).unwrap_or_default();
    (log.lines().filter(|line| line.is_empty()).count(), log.lines().filter(|line| line.starts_with("--only")).count())
}

#[test]
fn the_full_run_goes_once_when_dev_moved_before_it() {
    // dev moves while the developer works. Under the merge queue the full run
    // takes dev in first and runs once, on the merged commit. Before it, the
    // merge step found dev moved and sent the run back for another round and
    // another full run.
    let trial = Trial::build("queue-once", &queued_workflow(), ISSUE_BODY);
    let (output, text) = trial.run_to_github("base-moves", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert_eq!(full_and_scoped_runs(&trial), (1, 1), "{text}");
    assert!(text.contains("in the merge queue for o/r"), "{text}");
    assert!(trial.pushed().contains(&"merge: dev into factory/issue-7-a".to_string()), "{text}");
    assert_eq!(trial.json("merge.json")["sha"].as_str().unwrap(), trial.pushed_head());
}

#[test]
fn a_failed_full_run_leaves_the_merge_queue() {
    // The failed full run must let the lock go: the next full run in this
    // same process takes it again, and would wait forever otherwise.
    let trial = Trial::build("queue-leave", &queued_workflow(), ISSUE_BODY);
    let env = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "approve"), ("STUB_FULL", "no-report"), ("STUB_GITHUB", "green")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert_eq!(text.matches("in the merge queue for o/r").count(), 2, "{text}");
}

#[test]
fn a_run_that_does_not_merge_never_enters_the_merge_queue() {
    for flag in ["--no-merge", "--no-pr"] {
        let trial = Trial::build(&format!("queue{flag}"), &queued_workflow(), ISSUE_BODY);
        let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green")];
        let (output, text) = trial.factory(&[flag], &env);
        assert!(output.status.success(), "{flag}: {text}");
        assert!(!text.contains("merge queue"), "{flag}: {text}");
    }
}

#[test]
fn a_merge_in_that_changes_the_issues_own_change_is_reviewed_again() {
    // The queue's merge-in is clean, but dev changed a line next to this
    // issue's change, so the reviewer's approval no longer covers it. The run
    // goes back for a round and a review before the full run.
    let trial = Trial::build("queue-near", &queued_workflow(), ISSUE_BODY);
    let repo = trial.dir.join("repo");
    fs::create_dir_all(repo.join("Sources")).unwrap();
    fs::write(repo.join("Sources/A.swift"), (1..=10).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
    trial.git(&repo, &["add", "-A"]);
    trial.git(&repo, &["commit", "--quiet", "-m", "seed"]);
    trial.git(&repo, &["push", "--quiet", "origin", "dev"]);
    let (output, text) = trial.run_to_github("near-change", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.stub("claude.count"), "2", "{text}");
    assert_eq!(full_and_scoped_runs(&trial), (1, 2), "{text}");
    assert_eq!(trial.json("merge.json")["sha"].as_str().unwrap(), trial.pushed_head());
}

#[test]
fn an_old_workflow_never_enters_the_merge_queue() {
    let trial = Trial::build("queue-old", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("right-first-time", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("merge queue"), "{text}");
}

/// A workflow that follows the pull request on GitHub, with `rounds` GitHub
/// fix rounds.
fn github_workflow(rounds: u32) -> String {
    format!(
        "workflow:\n  - develop: {{ module: agent/dev, vendor: codex }}\n  - verify:  {{ module: check/verify }}\n  - review:  {{ module: agent/review, vendor: claude }}\non_fail:\n  verify: develop\n  review: develop\ngithub:\n  review_check: review\nlimits:\n  github_fix_rounds: {rounds}\n"
    )
}

#[test]
fn a_green_pull_request_is_merged_at_the_commit_that_was_judged() {
    let trial = Trial::build("merge", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("right-first-time", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("MERGED into dev: https://example.invalid/o/r/pull/9"), "{text}");

    let opened = trial.json("pr.json");
    assert_eq!((opened["base"].as_str(), opened["head"].as_str()), (Some("dev"), Some("factory/issue-7-a")));
    assert_eq!(opened["title"], "feat(a): attempt 1");
    assert!(opened["body"].as_str().unwrap().starts_with("Closes #7"), "{opened}");

    let merge = trial.json("merge.json");
    assert_eq!(merge["sha"].as_str().unwrap(), trial.pushed_head());
    assert_eq!(merge["merge_method"], "squash");
    assert_eq!(merge["commit_title"], "feat(a): attempt 1 (#9)");
    assert_eq!(merge["commit_message"], "Closes #7");

    // The branch and the worktree are gone. The run's files stay.
    assert_eq!(trial.stub("deleted"), "repos/o/r/git/refs/heads/factory/issue-7-a");
    assert!(!trial.dir.join("home/worktrees/o__r/issue-7").exists());
    assert!(trial.log().contains("\"step\":\"merge\"") && trial.log().contains("\"verdict\":\"merged\""));
    // A verdict the workflow posted for another commit did not count against this one.
    assert_eq!(trial.stub("codex.count"), "1");
}

#[test]
fn a_github_review_asking_for_changes_starts_a_github_fix_round() {
    let trial = Trial::build("gh-review", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("right-first-time", "changes-once", &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("passed after 1 fix round(s)"), "{text}");
    assert_eq!(trial.pushed(), vec!["feat(a): attempt 1", "feat(a): attempt 2"]);

    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("at the `github` step"), "{prompt}");
    assert!(prompt.contains("This is fix round 1 of 2"), "{prompt}");
    assert!(prompt.contains("R1: Sources/A.swift: say why"), "{prompt}");
    assert!(trial.stub("codex.args.2").starts_with("exec resume stub-session"));

    // The fix was verified and reviewed locally before it was pushed, the
    // pull request's body was refreshed, and only then was it merged. The
    // approval typed by someone who is not the workflow never counted.
    assert_eq!(trial.log().matches("\"step\":\"verify\"").count(), 2);
    assert_eq!(trial.stub("claude.count"), "2");
    assert!(trial.json("pr.update.json")["body"].as_str().unwrap().contains("Fix rounds"));
    assert_eq!(trial.json("merge.json")["sha"].as_str().unwrap(), trial.pushed_head());
    assert_eq!(trial.stub("gh.shas").lines().count(), 2);
}

#[test]
fn a_red_check_goes_back_to_the_developer_with_its_log() {
    let trial = Trial::build("gh-red", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("right-first-time", "red-once", &[]);
    assert!(output.status.success(), "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("The check `build` ended as failure"), "{prompt}");
    assert!(prompt.contains("error: the build broke on line 3"), "{prompt}");
    assert!(text.contains("MERGED into dev"), "{text}");
}

#[test]
fn github_fix_rounds_run_out_and_the_pull_request_stays_open() {
    let trial = Trial::build("gh-limit", &github_workflow(1), ISSUE_BODY);
    let (output, text) = trial.run_to_github("never-breaks", "always-red", &[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("1 GitHub fix round was used and 'github' still fails"), "{text}");
    assert!(text.contains("the pull request stays open: https://example.invalid/o/r/pull/9"), "{text}");
    assert_eq!(trial.stub("codex.count"), "2");
    assert_eq!(trial.stub("merge.json"), "");
    assert!(trial.dir.join("home/worktrees/o__r/issue-7").exists());
}

#[test]
fn a_green_check_without_a_verdict_for_this_commit_is_not_an_approval() {
    for mode in ["no-verdict", "stale-verdict"] {
        let trial = Trial::build(mode, &github_workflow(2), ISSUE_BODY);
        let (output, text) = trial.run_to_github("right-first-time", mode, &[]);
        assert_eq!(output.status.code(), Some(1), "{mode}: {text}");
        assert!(text.contains("the 'review' check passed without posting a verdict"), "{mode}: {text}");
        // No code change fixes a missing verdict, so the developer is not called again.
        assert_eq!(trial.stub("codex.count"), "1", "{mode}");
        assert_eq!(trial.stub("merge.json"), "", "{mode}");
    }
}

#[test]
fn a_base_branch_that_moved_is_merged_in_and_verified_again_without_a_second_review() {
    let trial = Trial::build("moved", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("base-moves", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("dev moved 1 time(s) during the run and was merged in"), "{text}");
    assert_eq!(trial.pushed(), vec!["feat(a): attempt 1", "merge: dev into factory/issue-7-a"]);

    // Verify ran again on the merge commit, without the developer.
    assert_eq!(trial.stub("codex.count"), "1");
    assert_eq!(trial.log().matches("\"step\":\"verify\"").count(), 2);
    // The reviewer judges only this issue's own change, which a clean merge
    // of dev leaves as it was. That change was already approved, so it isn't
    // reviewed a second time.
    assert_eq!(trial.stub("claude.count"), "1");
    assert!(text.contains("review: skipped, this issue's own change is unchanged since"), "{text}");
    assert_eq!(trial.json("merge.json")["sha"].as_str().unwrap(), trial.pushed_head());
}

#[test]
fn a_change_that_differs_after_a_sync_is_reviewed_again() {
    // A fix round after the sync changes the issue's own code, so the
    // approval of the earlier change no longer covers it.
    let trial = Trial::build("moved-then-changed", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("base-moves-then-changes", "red-once", &[]);
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.stub("codex.count"), "2");
    // One review of the first change, none after the sync, and one of the
    // changed code after the fix round.
    assert_eq!(trial.stub("claude.count"), "2");
}

#[test]
fn a_new_attempt_starts_from_dev_as_it_is_now_and_expects_that_commit() {
    // dev moves in the first attempt, GitHub's check fails, and the judgment
    // asks for a new attempt. Deleting the old branch fetches the moved dev.
    let workflow = "workflow:\n  - develop: { module: agent/dev, vendor: codex }\n  - verify:  { module: check/verify }\n  - review:  { module: agent/review, vendor: claude }\non_fail:\n  verify: develop\n  review: develop\ngithub:\n  review_check: review\njudgment: { module: judgment/stuck, vendor: claude }\nlimits:\n  github_fix_rounds: 0\n  judgments: 1\n";
    let trial = Trial::build("moved-retry", workflow, ISSUE_BODY);
    let env = [("STUB_DEV", "base-moves"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "red-once"), ("STUB_JUDGE", "retry"), ("STUB_REAL_DELETE", "1")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("attempt 2, from nothing"), "{text}");
    assert!(!text.contains("changed git history"), "{text}");

    // The second attempt names the commit it really starts from, and needs
    // nothing merged in.
    let dev = trial.git(&trial.dir.join("origin.git"), &["rev-parse", "dev"]);
    let second = text.split("attempt 2, from nothing").nth(1).unwrap_or_default();
    assert!(second.contains(&format!("from dev at {}", &dev[..10])), "{text}");
    assert!(!second.contains("merging it in"), "{text}");
    assert!(second.contains("MERGED into dev"), "{text}");
}

/// A trial whose dev has `Sources/A.swift` with ten numbered lines, for
/// this issue and another one to add a line to at the same place, and
/// another file beside it, so that moving A.swift doesn't move the folder.
fn conflict_trial(name: &str, workflow: &str) -> Trial {
    let trial = Trial::build(name, workflow, ISSUE_BODY);
    let repo = trial.dir.join("repo");
    fs::create_dir_all(repo.join("Sources")).unwrap();
    fs::write(repo.join("Sources/A.swift"), (1..=10).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
    fs::write(repo.join("Sources/App.swift"), "let app = 1\n").unwrap();
    trial.git(&repo, &["add", "-A"]);
    trial.git(&repo, &["commit", "--quiet", "-m", "seed"]);
    trial.git(&repo, &["push", "--quiet", "origin", "dev"]);
    trial
}

/// Runs issue 7 all the way to its merge. Its developer meets a conflict
/// with dev, and does what `round` says in its conflict round.
fn run_conflict(trial: &Trial, round: &str, env: &[(&str, &str)]) -> (Output, String) {
    let base = [("STUB_DEV", "conflict"), ("STUB_CONFLICT", round), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green")];
    trial.factory(&[], &base.iter().chain(env).copied().collect::<Vec<_>>())
}

/// Each row of the steps table as `step verdict module`, oldest first.
fn step_rows(trial: &Trial) -> Vec<String> {
    trial
        .log()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .map(|row| format!("{} {} {}", row["step"].as_str().unwrap(), row["verdict"].as_str().unwrap(), row["module"].as_str().unwrap()))
        .collect()
}

/// The commit dev's tip is at on the stand-in origin.
fn dev_tip(trial: &Trial) -> String {
    trial.git(&trial.dir.join("origin.git"), &["rev-parse", "dev"])
}

/// A file as the pushed branch has it.
fn pushed_file(trial: &Trial, path: &str) -> String {
    trial.git(&trial.dir.join("origin.git"), &["show", &format!("factory/issue-7-a:{path}")])
}

/// What a conflict round that does not resolve it leaves: the issue
/// blocked, the merge undone, nothing pushed or merged.
fn assert_left_for_a_person(trial: &Trial, text: &str) {
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    let merging = trial.command("git").args(["rev-parse", "--quiet", "--verify", "MERGE_HEAD"]).current_dir(&worktree).output().unwrap();
    assert!(!merging.status.success(), "the merge was left in progress: {text}");
    assert_eq!(trial.git(&worktree, &["diff", "--name-only", "HEAD"]), "", "{text}");
    assert_eq!(trial.json("labels-7.json")["labels"], serde_json::json!(["blocked"]), "{text}");
    assert_eq!(trial.stub("merge.json"), "", "{text}");
    assert_eq!(trial.stub("codex.count"), "2", "develop, then the one conflict round: {text}");
}

#[test]
fn a_conflict_with_dev_is_resolved_by_the_developer_and_merged() {
    // As on BLNK-Tracker-Water #101 on 2026-12-17: approved, it only had to
    // merge, and another issue had added a line next to one of its own. The
    // full run in the merge queue takes dev in, the developer keeps both
    // lines, and the engine commits the merge, which is checked and merged.
    let trial = conflict_trial("conflict-resolved", &queued_workflow());
    let (output, text) = run_conflict(&trial, "keep-both", &[]);
    assert!(output.status.success(), "{text}");
    let other = dev_tip(&trial);
    assert!(text.contains(&format!("full: dev moved to {}, merging it in conflicts in A.swift: the developer resolves them", &other[..10])), "{text}");
    assert!(text.contains("conflict: codex call, attempt 1, continuing its session"), "{text}");
    assert!(text.contains("develop: conflict round, resolved 1 file\n"), "{text}");
    assert!(text.contains("\"merge: dev into factory/issue-7-a\""), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");
    // The round is not a fix round.
    assert!(!text.contains("fix round"), "{text}");

    // The same developer, in its own session, got a short brief.
    assert_eq!(trial.stub("codex.roles"), "develop\nconflict");
    assert!(trial.stub("codex.args.2").starts_with("exec resume stub-session"), "{}", trial.stub("codex.args.2"));
    let brief = trial.stub("conflict.prompt");
    for expected in [format!("`dev` at `{other}`"), "- `Sources/A.swift`".to_string(), "both sides' intent is kept".to_string(), "Change nothing outside the conflict hunks".to_string(), "Do not run git commands".to_string(), "`CANNOT KEEP BOTH:`".to_string()] {
        assert!(brief.contains(&expected), "no {expected:?} in {brief}");
    }

    // The engine's merge commit holds both lines and no marker, and is what merged.
    assert_eq!(trial.pushed(), vec!["feat(a): attempt 1", "merge: dev into factory/issue-7-a"]);
    assert!(pushed_file(&trial, "Sources/A.swift").contains("line 5\n// FIXED by this issue\n// another issue\nline 6"), "{}", pushed_file(&trial, "Sources/A.swift"));
    assert_eq!(trial.git(&trial.dir.join("origin.git"), &["rev-parse", "factory/issue-7-a^2"]), other);
    assert_eq!(trial.json("merge.json")["sha"].as_str().unwrap(), trial.pushed_head());

    // Verify ran on the merge commit before the full run, which ran once.
    // dev's line now sits next to the issue's own, so that change was
    // reviewed again.
    assert_eq!(full_and_scoped_runs(&trial), (1, 2), "{text}");
    assert_eq!(trial.stub("claude.count"), "2", "{text}");

    // The round has rows of its own, and the pull request says what happened.
    let rows = step_rows(&trial);
    for row in ["full conflict engine/full", "conflict replied agent/dev", "conflict-files pass engine/conflict-files", "conflict-markers pass engine/conflict-markers", "full resolved engine/full"] {
        assert!(rows.contains(&row.to_string()), "no {row} in {rows:?}");
    }
    let body = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(body.contains(&format!("Conflict with `dev`: merging it in at `{}` conflicted in `Sources/A.swift`. The developer resolved it in `", &other[..10])), "{body}");
    assert!(!body.contains("Conflict round: the developer also resolved"), "{body}");
}

#[test]
fn a_conflict_outside_the_scope_may_change_that_file_and_nothing_else() {
    // dev moved Sources/A.swift to Shared/, outside the scope, and added its
    // line next to this issue's. The round may change Shared/A.swift, and
    // the developer's self-check accepts that change.
    let trial = conflict_trial("conflict-outside", &queued_workflow());
    let (output, text) = run_conflict(&trial, "keep-both-and-check", &[("STUB_OTHER", "moves")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("merging it in conflicts in A.swift: the developer resolves them"), "{text}");
    let brief = trial.stub("conflict.prompt");
    assert!(brief.contains("- `Shared/A.swift`") && brief.contains("It checks only a change the engine would accept in this round: the conflicted files, and nothing else."), "{brief}");

    // The self-check ran on the resolution.
    let answers = checks(&trial);
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert!(answer_text(&answers[0]).starts_with("Self-check 1 of 3 passed"), "{}", answer_text(&answers[0]));
    assert!(text.contains("conflict: self-check 1 of 3 passed"), "{text}");

    assert!(text.contains("MERGED into dev"), "{text}");
    assert!(pushed_file(&trial, "Shared/A.swift").contains("line 5\n// FIXED by this issue\n// another issue\nline 6"), "{text}");
    let body = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(body.contains("Conflict round: the developer also resolved conflicts with `dev` in `Shared/A.swift`, outside the scope, and changed nothing else"), "{body}");
}

#[test]
fn a_conflict_round_that_changes_another_file_goes_to_a_person() {
    let trial = conflict_trial("conflict-another", &github_workflow(2));
    let (output, text) = run_conflict(&trial, "touches-another", &[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("sync: the conflict round did not resolve it, conflict-files gate: the developer changed files that did not conflict: Sources/Other.swift"), "{text}");
    assert!(text.contains("FAILED at sync") && text.contains("merging it in conflicts in: Sources/A.swift. The developer's conflict round did not resolve it") && text.contains("A person resolves this"), "{text}");
    assert!(step_rows(&trial).contains(&"conflict-files fail engine/conflict-files".to_string()));
    assert_left_for_a_person(&trial, &text);
}

#[test]
fn a_conflict_round_that_leaves_markers_goes_to_a_person() {
    let trial = conflict_trial("conflict-markers", &github_workflow(2));
    let (output, text) = run_conflict(&trial, "leaves-markers", &[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("conflict-markers gate: conflict markers are left in Sources/A.swift"), "{text}");
    assert!(step_rows(&trial).contains(&"conflict-markers fail engine/conflict-markers".to_string()));
    assert_left_for_a_person(&trial, &text);
}

#[test]
fn a_developer_that_cant_keep_both_sides_leaves_it_to_the_judgment() {
    let workflow = format!("{}judgment: {{ module: judgment/stuck, vendor: claude }}\n", github_workflow(2));
    let trial = conflict_trial("conflict-sides", &workflow);
    let (output, text) = run_conflict(&trial, "cannot-keep", &[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("conflict-sides gate: the developer says the two sides can't both be kept. Its notes: CANNOT KEEP BOTH: dev removed the list"), "{text}");
    assert!(text.contains("judgment: escalate"), "{text}");
    // The judgment saw why, and the round in the run's history.
    let judged = trial.stub("judge.prompt.1");
    assert!(judged.contains("stopped at the `sync` step") && judged.contains("The developer's conflict round did not resolve it") && judged.contains("CANNOT KEEP BOTH: dev removed the list"), "{judged}");
    assert!(judged.contains("conflict (codex): replied") && judged.contains("conflict-sides: fail"), "{judged}");
    assert_left_for_a_person(&trial, &text);
}

#[test]
fn a_conflict_without_markers_goes_to_a_person_without_a_round() {
    // dev deleted the file this issue changed. Nothing in the file marks the
    // conflict, so no marker check could show the developer resolved it.
    let trial = conflict_trial("conflict-deleted", &github_workflow(2));
    let (output, text) = run_conflict(&trial, "keep-both", &[("STUB_OTHER", "deletes")]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("FAILED at sync") && text.contains("There is no conflict round for it: Sources/A.swift holds no conflict markers") && text.contains("A person resolves this"), "{text}");
    assert_eq!(trial.stub("codex.roles"), "develop", "{text}");
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert!(!trial.command("git").args(["rev-parse", "--quiet", "--verify", "MERGE_HEAD"]).current_dir(&worktree).output().unwrap().status.success(), "{text}");
    assert_eq!(trial.git(&worktree, &["status", "--porcelain"]), "", "{text}");
    assert_eq!(trial.json("labels-7.json")["labels"], serde_json::json!(["blocked"]), "{text}");
}

#[test]
fn a_conflict_in_a_flow_goes_to_a_person_without_a_round() {
    // dev took the path of the flow this issue adds. Flows are a person's
    // to change, so no conflict round touches them.
    let workflow = format!("{WORKFLOW_WITH_ACCEPTANCE}github:\n  review_check: review\n");
    let trial = Trial::build("conflict-flow", &workflow, ISSUE_WITH_FLOW);
    let env = [("STUB_DEV", "id-base-takes-the-flow"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green")];
    let (output, text) = trial.factory(&[], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("merging it in conflicts in a.yaml, and .maestro/a.yaml is a file developers may not change: a person resolves this"), "{text}");
    assert!(
        text.contains("FAILED at sync") && text.contains("There is no conflict round for it: .maestro/a.yaml is a file developers may not change (flows, skills, workflows or factory.yaml). A person resolves this"),
        "{text}"
    );
    // No conflict call: the developer was called once, to develop.
    assert_eq!(trial.stub("codex.roles"), "develop", "{text}");
    assert!(!step_rows(&trial).iter().any(|row| row.starts_with("conflict ")), "{:?}", step_rows(&trial));
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert!(!trial.command("git").args(["rev-parse", "--quiet", "--verify", "MERGE_HEAD"]).current_dir(&worktree).output().unwrap().status.success(), "{text}");
    assert_eq!(trial.git(&worktree, &["status", "--porcelain"]), "", "{text}");
    assert_eq!(trial.json("labels-7.json")["labels"], serde_json::json!(["blocked"]), "{text}");
}

#[test]
fn a_resolution_that_fails_verify_goes_back_to_the_developer() {
    // The developer keeps only dev's side, which loses this issue's marker.
    // Verify fails on the merge commit, and that is an ordinary fix round.
    let trial = conflict_trial("conflict-verify", &github_workflow(2));
    let (output, text) = run_conflict(&trial, "takes-theirs", &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("develop: conflict round, resolved 1 file"), "{text}");
    assert!(text.contains("fix round 1 of 3: back to develop after verify failed"), "{text}");
    let prompt = trial.stub("codex.prompt.3");
    assert!(prompt.contains("at the `verify` step") && prompt.contains("Sources/A.swift lacks the FIXED marker"), "{prompt}");
    assert_eq!(trial.pushed(), vec!["feat(a): attempt 1", "merge: dev into factory/issue-7-a", "feat(a): attempt 3"]);
    assert!(text.contains("passed after 1 fix round(s)") && text.contains("MERGED into dev"), "{text}");
}

#[test]
fn a_second_conflict_in_the_same_merge_goes_to_a_person() {
    // While the developer resolves the first conflict, a third issue merges
    // a line at the same place, so taking dev in conflicts again.
    let trial = conflict_trial("conflict-twice", &github_workflow(2));
    let (output, text) = run_conflict(&trial, "keep-both-then-moves", &[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("develop: conflict round, resolved 1 file"), "{text}");
    assert!(text.contains("FAILED at sync") && text.contains("This is a second conflict: the attempt had its one conflict round already, at sync at"), "{text}");
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert_eq!(trial.git(&worktree, &["log", "-1", "--format=%s"]), "merge: dev into factory/issue-7-a", "{text}");
    assert_left_for_a_person(&trial, &text);
}

#[test]
fn an_interrupted_conflict_round_starts_over_on_the_same_commits() {
    let trial = conflict_trial("conflict-resume", &github_workflow(2));
    let mark = trial.dir.join("stub/crash");
    let cut = [("FACTORY_TEST_CRASH_AT", "conflict"), ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap())];
    let (output, text) = run_conflict(&trial, "keep-both", &cut);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    // Cut off once the developer had answered: the merge is still in
    // progress, and the round is in the run's state with both sides.
    let other = dev_tip(&trial);
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    let ours = trial.git(&worktree, &["rev-parse", "HEAD"]);
    assert_eq!(trial.git(&worktree, &["rev-parse", "MERGE_HEAD"]), other);
    let progress: serde_json::Value = serde_json::from_str(&fs::read_to_string(run_folder(&trial).join("progress.json")).unwrap()).unwrap();
    assert_eq!(progress["names"][progress["index"].as_u64().unwrap() as usize], "sync");
    let conflict = &progress["conflict"];
    assert_eq!((conflict["step"].as_str(), conflict["theirs"].as_str(), conflict["ours"].as_str()), (Some("sync"), Some(other.as_str()), Some(ours.as_str())), "{progress}");
    assert_eq!(conflict["files"], serde_json::json!(["Sources/A.swift"]));
    assert!(conflict["merged"].is_null(), "{progress}");

    // dev moves on meanwhile. The round starts over on the commit it was
    // merging, and the later commit comes in after it.
    let elsewhere = trial.dir.join("stub/elsewhere");
    trial.git(&elsewhere, &["pull", "--quiet"]);
    fs::write(elsewhere.join("Other.txt"), "from a third issue\n").unwrap();
    trial.git(&elsewhere, &["add", "-A"]);
    trial.git(&elsewhere, &["commit", "--quiet", "-m", "feat: a third issue"]);
    trial.git(&elsewhere, &["push", "--quiet", "origin", "dev"]);
    let third = dev_tip(&trial);

    let (output, text) = run_conflict(&trial, "keep-both", &cut);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'sync'"), "{text}");
    assert!(text.contains(&format!("sync: picking up the conflict round, merging dev at {} in again", &other[..10])), "{text}");
    assert!(text.contains("develop: conflict round, resolved 1 file"), "{text}");
    assert!(text.contains(&format!("sync: dev moved to {}, merging it in", &third[..10])), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");
    // The developer answered the round twice: before the cut, and after it.
    assert_eq!(trial.stub("codex.roles"), "develop\nconflict\nconflict");
    assert_eq!(trial.pushed(), vec!["feat(a): attempt 1", "merge: dev into factory/issue-7-a", "merge: dev into factory/issue-7-a"]);
    assert!(!pushed_file(&trial, "Sources/A.swift").contains("<<<<<<<"), "{text}");
}

#[test]
fn an_agent_that_commits_is_stopped_with_both_commits_named() {
    let trial = Trial::new("commits", 0);
    let start = trial.git(&trial.dir.join("repo"), &["rev-parse", "HEAD"]);
    let (output, text) = trial.run("commits-itself", "approve");
    assert_eq!(output.status.code(), Some(1), "{text}");
    let head = trial.git(&trial.dir.join("home/worktrees/o__r/issue-7"), &["rev-parse", "HEAD"]);
    let said = format!("the developer changed git history: HEAD is {}, and the engine expected {}", &head[..10], &start[..10]);
    assert!(text.contains(&said), "{text}");
}

#[test]
fn no_merge_stops_once_github_is_green() {
    let trial = Trial::build("no-merge", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("right-first-time", "green", &["--no-merge"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("Not merged (--no-merge)"), "{text}");
    assert_eq!(trial.stub("merge.json"), "");
    assert!(trial.log().contains("\"step\":\"github\"") && trial.log().contains("\"verdict\":\"green\""));
}

#[test]
fn without_a_github_block_the_run_ends_with_the_pull_request_open() {
    let trial = Trial::new("open-only", 3);
    let (output, text) = trial.factory(&[], &[("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("PASSED every step. Pull request: https://example.invalid/o/r/pull/9"), "{text}");
    assert!(!trial.stub("gh.calls").contains("check-runs"), "nothing was asked about checks");
    assert_eq!(trial.stub("merge.json"), "");
}

#[test]
fn a_pull_request_is_named_after_the_change_even_when_a_gate_held_the_first_attempt() {
    let trial = Trial::build("title", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.run_to_github("outside-scope-first", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.json("pr.json")["title"], "feat(a): attempt 1");
    assert_eq!(trial.json("merge.json")["commit_title"], "feat(a): attempt 1 (#9)");
    assert!(trial.json("pr.json")["body"].as_str().unwrap().contains("`develop` failed: scope gate"));
}

/// Puts issue 7 in a milestone as GitHub shows it: an object, or null for none.
fn in_milestone(trial: &Trial, milestone: serde_json::Value) {
    let issue = serde_json::json!({ "number": 7, "state": "open", "title": "Add the file", "body": ISSUE_BODY, "milestone": milestone });
    fs::write(trial.dir.join("stub/issue.json"), issue.to_string()).unwrap();
}

#[test]
fn a_pull_request_is_labelled_factory_and_keeps_the_issue_milestone() {
    let trial = Trial::build("labelled", &github_workflow(2), ISSUE_BODY);
    in_milestone(&trial, serde_json::json!({ "number": 3, "title": "v0.3.0" }));
    let (output, text) = trial.run_to_github("right-first-time", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");

    let calls = trial.stub("gh.calls");
    assert!(calls.lines().any(|call| call == "POST repos/o/r/issues/9/labels"), "{calls}");
    assert!(calls.lines().any(|call| call == "PATCH repos/o/r/issues/9"), "{calls}");
    assert_eq!(trial.json("labels-9.json")["labels"], serde_json::json!(["factory"]));
    assert_eq!(trial.json("issue.update-9.json")["milestone"], 3);
}

#[test]
fn a_failed_label_does_not_stop_the_run() {
    let trial = Trial::build("no-labels", &github_workflow(2), ISSUE_BODY);
    in_milestone(&trial, serde_json::Value::Null);
    let (output, text) = trial.run_to_github("right-first-time", "no-labels", &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("could not label #9 factory"), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");
    // The issue is in no milestone, so the pull request gets none.
    let calls = trial.stub("gh.calls");
    assert!(!calls.lines().any(|call| call == "PATCH repos/o/r/issues/9"), "{calls}");
}

#[test]
fn an_interrupted_run_picks_up_at_the_step_it_was_on() {
    let trial = Trial::new("resume", 3);
    let mark = trial.dir.join("stub/crash");
    let cut = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("FACTORY_TEST_CRASH_AT", "verify"), ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap())];
    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    assert_eq!(trial.stub("codex.count"), "1");

    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'verify'"), "{text}");
    // The developer's commit was kept. Only what had not finished ran.
    assert_eq!(trial.stub("codex.count"), "1");
    assert_eq!(trial.commits(), vec!["feat(a): attempt 1"]);
    assert_eq!(trial.log().matches("\"step\":\"verify\"").count(), 1);
    assert_eq!(trial.stub("claude.count"), "1");
}

#[test]
fn an_interrupted_run_whose_labels_now_pick_another_device_is_not_resumed() {
    // Started for the iPad and cut off at verify. Then the label comes off,
    // so the labels pick the first device, ios.
    let trial = ipad_trial("resume-device");
    let mark = trial.dir.join("stub/crash");
    let cut = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("FACTORY_TEST_CRASH_AT", "verify"), ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap())];
    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    trial.set_labels(&[]);

    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains("FAILED before any step: issue #7 was started on device ipad and its labels now pick ios. Restart it with factory retry, or put the label back"),
        "{text}"
    );
    assert!(!text.contains("resuming run"), "{text}");
    // Nothing ran again, and the issue waits for a person.
    assert_eq!(trial.stub("codex.count"), "1");
    assert_eq!(trial.stub("verify.device"), "", "{text}");
    assert_eq!(trial.json("labels-7.json")["labels"], serde_json::json!(["blocked"]));

    // With the label back, the run picks up where it was.
    trial.set_labels(&["device:ipad"]);
    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'verify'"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1");
    assert!(trial.stub("verify.device").lines().all(|line| line == "ipad maestro ios,ipad ipad .maestro/ipad"), "{}", trial.stub("verify.device"));
}

#[test]
fn an_interrupted_run_from_before_devices_is_resumed() {
    // A row an older engine wrote has no device.
    let trial = Trial::new("resume-no-device", 3);
    let mark = trial.dir.join("stub/crash");
    let cut = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("FACTORY_TEST_CRASH_AT", "verify"), ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap())];
    assert_eq!(trial.factory(&["--no-pr"], &cut).0.status.code(), Some(86));
    let db = rusqlite::Connection::open(trial.dir.join("home/state.db")).unwrap();
    assert_eq!(db.execute("UPDATE issues SET device = NULL WHERE number = 7", []).unwrap(), 1);
    drop(db);

    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'verify'"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1");
}

#[test]
fn a_run_cut_off_while_waiting_on_github_does_not_open_a_second_pull_request() {
    let trial = Trial::build("resume-gh", &github_workflow(2), ISSUE_BODY);
    let mark = trial.dir.join("stub/crash");
    let cut = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("FACTORY_TEST_CRASH_AT", "github"), ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap())];
    let (output, text) = trial.factory(&[], &cut);
    assert_eq!(output.status.code(), Some(86), "{text}");
    assert!(trial.stub("pr.json").contains("factory/issue-7-a"), "the pull request was open when the run was cut off");

    // Without resume this would be refused, because the branch is on GitHub.
    let (output, text) = trial.factory(&[], &cut);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("at 'github'"), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");
    assert_eq!(trial.stub("gh.calls").matches("POST repos/o/r/pulls").count(), 1);
    assert_eq!((trial.stub("codex.count").as_str(), trial.stub("claude.count").as_str()), ("1", "1"));
    assert_eq!(trial.json("merge.json")["sha"].as_str().unwrap(), trial.pushed_head());
}

#[test]
fn restart_starts_over_instead_of_picking_up() {
    let trial = Trial::new("restart", 3);
    let mark = trial.dir.join("stub/crash");
    let cut = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "approve"), ("FACTORY_TEST_CRASH_AT", "verify"), ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap())];
    assert_eq!(trial.factory(&["--no-pr"], &cut).0.status.code(), Some(86));
    let (output, text) = trial.factory(&["--no-pr", "--restart"], &cut);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("resuming run"), "{text}");
    assert_eq!(trial.stub("codex.count"), "2");
    assert_eq!(trial.commits().len(), 1);
}

#[test]
fn a_usage_limit_is_waited_out_and_is_not_a_failed_attempt() {
    let trial = Trial::new("limit-wait", 3);
    let env = [("STUB_DEV", "limit-once"), ("STUB_REVIEW", "approve"), ("FACTORY_RATE_WAIT_SECONDS", "0")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("codex hit a usage limit"), "{text}");
    assert!(!text.contains("unusable reply"), "{text}");
    assert_eq!(trial.stub("codex.count"), "2");
    assert!(trial.log().contains("\"verdict\":\"rate-limited\""));
    // The limited call left nothing behind. The work is the second call's.
    assert_eq!(trial.commits(), vec!["feat(a): attempt 2"]);
}

#[test]
fn independent_issues_are_developed_at_once_and_share_the_simulator_in_turn() {
    let trial = Trial::build("q-parallel", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/I7/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[])]);
    let (output, text) = trial.queue(&["--parallel", "2"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("Blocked: none") && text.contains("Pull request open: none"), "{text}");
    let files = trial.dev_files();
    assert!(files.contains("Sources/I7/File.swift") && files.contains("Sources/I8/File.swift"), "{files}");

    // Both developers were at work before either had finished.
    let first_end = trial.position("dev-end 7").min(trial.position("dev-end 8"));
    assert!(trial.position("dev-start 7") < first_end && trial.position("dev-start 8") < first_end, "{:?}", trial.events());
    // With no pools set there is one simulator: no run started while another was inside.
    let (most, slots) = trial.verify_overlap();
    assert_eq!(most, 1, "two verify runs overlapped: {:?}", trial.events());
    assert_eq!(slots.into_iter().collect::<Vec<_>>(), ["slot1"]);
    // The issue that merged second took in the first one's merge and was judged again.
    assert!(trial.events().iter().filter(|e| e.starts_with("verify-start")).count() >= 3, "{:?}", trial.events());
}

#[test]
fn a_simulator_pool_of_two_lets_two_verifies_in_and_keeps_the_third_out() {
    let trial = Trial::build("q-pool", &github_workflow(2), ISSUE_BODY).with_pools("{ simulator: 2 }").with_issues(&[
        (7, "a", "Sources/I7/", &["today"], &[]),
        (8, "b", "Sources/I8/", &["today"], &[]),
        (9, "c", "Sources/I9/", &["today"], &[]),
    ]);
    let (output, text) = trial.queue(&["--parallel", "3"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("Blocked: none") && text.contains("Pull request open: none"), "{text}");
    let files = trial.dev_files();
    assert!(["Sources/I7/File.swift", "Sources/I8/File.swift", "Sources/I9/File.swift"].iter().all(|f| files.contains(f)), "{files}");
    // Two at once, never three, and each run was told a slot of its own.
    let (most, slots) = trial.verify_overlap();
    assert_eq!(most, 2, "{:?}", trial.events());
    assert_eq!(slots.into_iter().collect::<Vec<_>>(), ["slot1", "slot2"]);
    // Each run's own log says which slot it was given.
    let logs: String = fs::read_dir(trial.dir.join("home/queue/o__r")).unwrap().map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap()).collect();
    assert!(logs.contains("simulator 1 of 2") && logs.contains("simulator 2 of 2"), "{logs}");
    // While a verify held a slot, the note next to it named that issue and
    // that step. Nothing is left of the notes afterwards.
    let notes = trial.stub("holders");
    for issue in [7, 8, 9] {
        let line = notes.lines().find(|line| line.starts_with(&format!("issue-{issue} "))).unwrap_or_else(|| panic!("no note for issue {issue}: {notes}"));
        assert!(line.contains(&format!("\"issue\":{issue},")) && line.contains("\"pool\":\"simulator\"") && line.contains("\"repo\":\"o/r\"") && line.contains("\"what\":\"verify\""), "{line}");
    }
    let left: Vec<String> = fs::read_dir(trial.dir.join("home/locks")).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().to_string()).filter(|name| name.ends_with(".holder")).collect();
    assert!(left.is_empty(), "{left:?}");
    // The scheduler's own board is gone once it has ended.
    assert_eq!(fs::read_dir(trial.dir.join("home/schedulers")).unwrap().count(), 0);
}

#[test]
fn the_queue_runs_as_many_issues_as_the_simulator_pool_holds() {
    let trial = Trial::build("q-pool-default", &github_workflow(2), ISSUE_BODY).with_pools("{ simulator: 3 }").with_issues(&[
        (7, "a", "Sources/I7/", &["today"], &[]),
        (8, "b", "Sources/I8/", &["today"], &[]),
        (9, "c", "Sources/I9/", &["today"], &[]),
    ]);
    // No --parallel: the pool decides.
    let (output, text) = trial.queue(&[]);
    assert!(output.status.success(), "{text}");
    // All three were started before any had ended.
    assert!(text.contains("up to 3 at once"), "{text}");
    let first_end = text.find(" ended after ").unwrap();
    assert!(["#7 a started", "#8 b started", "#9 c started"].iter().all(|s| text.find(s).is_some_and(|at| at < first_end)), "{text}");
    // Three slots, and nobody was ever given a slot somebody else held.
    let (most, slots) = trial.verify_overlap();
    assert!(most >= 2 && slots.len() >= 2, "{:?}", trial.events());
}

#[test]
fn a_vendor_pool_of_one_makes_developers_take_turns() {
    let trial = Trial::build("q-vendor-pool", &github_workflow(2), ISSUE_BODY)
        .with_pools("{ codex: 1 }")
        .with_issues(&[(7, "a", "Sources/I7/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[])]);
    let (output, text) = trial.queue(&["--parallel", "2"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("Merged:") && text.contains("Blocked: none"), "{text}");
    let mut inside = 0;
    for event in trial.events() {
        if event.starts_with("dev-start") {
            inside += 1;
            assert_eq!(inside, 1, "two developers were at work at once: {:?}", trial.events());
        } else if event.starts_with("dev-end") {
            inside -= 1;
        }
    }
}

#[test]
fn an_issue_starts_only_after_the_one_it_is_blocked_by_has_merged() {
    let trial = Trial::build("q-blocked", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/I7/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[7])]);
    let (output, text) = trial.queue(&["--parallel", "2"]);
    assert!(output.status.success(), "{text}");
    assert!(text.find("#7 a started").unwrap() < text.find("#7 a ended").unwrap(), "{text}");
    assert!(text.find("#7 a ended").unwrap() < text.find("#8 b started").unwrap(), "{text}");
    assert!(trial.position("dev-end 7") < trial.position("dev-start 8"));
    // #8 was cut from a dev that already held #7's work, so nothing had to be merged in.
    assert_eq!(trial.events().iter().filter(|e| e.starts_with("verify-start")).count(), 2, "{:?}", trial.events());
    assert!(text.contains("Merged: #7, #8"), "{text}");
}

#[test]
fn issues_whose_scopes_overlap_run_one_after_the_other() {
    let trial = Trial::build("q-overlap", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[])]);
    let (output, text) = trial.queue(&["--parallel", "2"]);
    assert!(output.status.success(), "{text}");
    assert!(trial.position("dev-end 7") < trial.position("dev-start 8"), "{:?}", trial.events());
    assert!(text.contains("Merged: #7, #8"), "{text}");
}

#[test]
fn priority_and_labels_decide_what_runs_and_in_what_order() {
    let trial = Trial::build("q-order", &github_workflow(2), ISSUE_BODY).with_issues(&[
        (7, "low", "Sources/I7/", &["today", "priority:low"], &[]),
        (8, "high", "Sources/I8/", &["today", "priority:high"], &[]),
        (9, "plain", "Sources/I9/", &["today"], &[]),
        (10, "unpicked", "Sources/I10/", &[], &[]),
        (11, "held", "Sources/I11/", &["today", "blocked"], &[]),
        (12, "waiting", "Sources/I12/", &["today"], &[10]),
    ]);
    let (output, text) = trial.queue(&["--parallel", "1"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("Merged: #8, #9, #7"), "{text}");
    assert!(trial.position("dev-start 8") < trial.position("dev-start 9") && trial.position("dev-start 9") < trial.position("dev-start 7"));
    // Not labelled, held for a person, and blocked by an issue nobody picked.
    assert!(!text.contains("#10 unpicked"), "{text}");
    assert!(text.contains("#11 held not run: it carries the 'blocked' label"), "{text}");
    assert!(text.contains("#12 waiting not run: it is blocked by #10, still open"), "{text}");
    assert!(!trial.events().iter().any(|e| e.ends_with(" 11") || e.ends_with(" 12") || e.ends_with(" 10")), "{:?}", trial.events());
}

/// A workflow with a judgment module, `rounds` fix rounds and `judgments`
/// new attempts.
fn judged_workflow(rounds: u32, judgments: u32) -> String {
    format!(
        "workflow:\n  - develop: {{ module: agent/dev, vendor: codex }}\n  - verify:  {{ module: check/verify }}\n  - review:  {{ module: agent/review, vendor: claude }}\non_fail:\n  verify: develop\n  review: develop\njudgment: {{ module: judgment/stuck, vendor: claude }}\nlimits:\n  fix_rounds: {rounds}\n  judgments: {judgments}\n"
    )
}

#[test]
fn a_judgment_of_retry_starts_the_issue_over_from_nothing() {
    let trial = Trial::build("j-retry", &judged_workflow(0, 2), ISSUE_BODY);
    let env = [("STUB_DEV", "fix-on-second"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "retry")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("judgment: retry. The developer went down a wrong path."), "{text}");
    assert!(text.contains("attempt 2, from nothing"), "{text}");
    // A new session and a new worktree: nothing of the first attempt is left.
    assert!(trial.stub("codex.args.2").starts_with("exec --cd "), "{}", trial.stub("codex.args.2"));
    assert_eq!(trial.commits(), vec!["feat(a): attempt 2"]);
    assert_eq!(trial.stub("claude.roles"), "judgment\nreview");
    // The judgment saw what failed and what it may choose.
    let prompt = trial.stub("judge.prompt.1");
    assert!(prompt.contains("stopped at the `verify` step") && prompt.contains("Sources/A.swift lacks the FIXED marker"), "{prompt}");
    assert!(prompt.contains("Available now: `retry`, `switch-vendor`, `split`, `escalate`."), "{prompt}");
    assert!(trial.log().contains("\"step\":\"judgment\"") && trial.log().contains("\"verdict\":\"retry\""));
}

#[test]
fn a_judgment_of_switch_vendor_swaps_who_develops_and_who_reviews() {
    let trial = Trial::build("j-switch", &judged_workflow(0, 2), ISSUE_BODY);
    let env = [("STUB_DEV", "never"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "switch")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("the vendors are swapped for the next attempt"), "{text}");
    assert_eq!(trial.stub("claude.roles"), "judgment\ndevelop");
    assert_eq!(trial.stub("codex.roles"), "develop\nreview");
    assert_eq!(trial.commits(), vec!["feat(a): by the other vendor"]);
    // Each vendor is confined as its new role requires.
    assert!(trial.stub("codex.args.2").contains("--sandbox read-only"), "{}", trial.stub("codex.args.2"));
    let developer = trial.stub("claude.args.2");
    assert!(developer.contains("--permission-mode acceptEdits") && developer.contains("blockWritesOutsideWorkingDirectories"), "{developer}");
}

/// Acceptance, red, develop, verify and review with no fix round, and a
/// judgment that may start one new attempt. With `github`, the run goes on
/// to GitHub with no GitHub fix round.
fn kept_flows_workflow(github: bool) -> String {
    let github = if github { "github:\n  review_check: review\n" } else { "" };
    format!("{WORKFLOW_WITH_ACCEPTANCE}{github}judgment: {{ module: judgment/stuck, vendor: claude }}\nlimits:\n  fix_rounds: 0\n  github_fix_rounds: 0\n  judgments: 1\n")
}

/// How often the red check ran, in every attempt.
fn red_runs(trial: &Trial) -> usize {
    trial.stub("verify.args").lines().filter(|line| line.starts_with("--red")).count()
}

/// How often an agent of this vendor was the acceptance writer.
fn acceptance_calls(trial: &Trial, vendor: &str) -> usize {
    trial.stub(&format!("{vendor}.roles")).lines().filter(|role| *role == "acceptance").count()
}

#[test]
fn a_retry_after_a_review_keeps_the_flows_and_skips_red_on_the_same_base() {
    let trial = Trial::build("keep-flows", &kept_flows_workflow(false), ISSUE_WITH_FLOW);
    let env = [("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "changes-first-review"), ("STUB_JUDGE", "retry-keep")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("judgment: retry. The developer went down a wrong path."), "{text}");
    assert!(text.contains("the next attempt keeps the acceptance flows of this one"), "{text}");
    assert!(text.contains("acceptance: kept the flows from attempt 1 (base unchanged, red skipped)"), "{text}");
    assert!(text.contains("red: skipped, the kept flows failed on this same base in attempt 1"), "{text}");
    // One acceptance call and one red check, across both attempts.
    assert_eq!(trial.stub("claude.roles"), "acceptance\nreview\njudgment\nreview");
    assert_eq!(red_runs(&trial), 1);
    // The engine committed the flows again, and the new developer built on them.
    assert_eq!(trial.commits(), vec!["test(acceptance): flows for #7", "feat(a): attempt 2"]);
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert!(trial.git(&worktree, &["log", "-1", "--format=%b", "HEAD~1"]).contains("Kept from attempt 1"));
    assert!(trial.stub("codex.prompt.2").contains("the element must be tappable"), "the writer's notes still reach the developer");
    // The steps table says what was reused.
    let log = trial.log();
    let reused: Vec<&str> = log.lines().filter(|line| line.contains("\"verdict\":\"reused\"")).collect();
    assert_eq!(reused.len(), 2, "{log}");
    assert!(reused[0].contains("\"step\":\"acceptance\"") && reused[1].contains("\"step\":\"red\""), "{reused:?}");
}

#[test]
fn kept_flows_are_checked_red_again_when_the_base_moved() {
    // dev moves in the first attempt, GitHub's check fails, and the judgment
    // asks for a new attempt. Deleting the old branch fetches the moved dev.
    let trial = Trial::build("keep-flows-moved", &kept_flows_workflow(true), ISSUE_WITH_FLOW);
    let env = [("STUB_DEV", "id-base-moves"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "red-once"), ("STUB_JUDGE", "retry-keep"), ("STUB_REAL_DELETE", "1")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    let dev = trial.git(&trial.dir.join("origin.git"), &["rev-parse", "dev"]);
    let second = text.split("attempt 2, from nothing").nth(1).unwrap_or_default();
    assert!(second.contains(&format!("from dev at {}", &dev[..10])), "{text}");
    assert!(second.contains("acceptance: kept the flows from attempt 1, red again since dev moved"), "{text}");
    assert!(second.contains("red: skipped, it already ran on the kept flows, at the acceptance step"), "{text}");
    assert!(second.contains("MERGED into dev"), "{text}");
    // Written once, checked on each base.
    assert_eq!(acceptance_calls(&trial, "claude"), 1);
    assert_eq!(red_runs(&trial), 2);
    // In the second attempt, the red check on the kept flows ran under the
    // acceptance step's number, and the red step itself ran nothing.
    let mut runs: Vec<PathBuf> = fs::read_dir(trial.dir.join("home/runs/o__r/issue-7")).unwrap().flatten().map(|run| run.path()).collect();
    runs.sort();
    assert_eq!(runs.len(), 2);
    assert!(runs[0].join("02-red.stdout.log").exists());
    assert!(runs[1].join("01-red.stdout.log").exists() && !runs[1].join("02-red.stdout.log").exists());
}

#[test]
fn red_on_kept_flows_takes_its_simulators_as_the_red_step_does() {
    // As above, with two new flows, three simulators and a verify.sh that
    // splits red. Red on the kept flows, at the acceptance step, takes the
    // free ones and lets them go like the red step in the first attempt.
    let trial = Trial::build("keep-flows-slots", &kept_flows_workflow(true), &issue_adding(&["a", "b"])).with_pools("{simulator: 3}").with_red_shards();
    let env = [
        ("STUB_DEV", "id-base-moves"),
        ("STUB_REVIEW", "approve"),
        ("STUB_GITHUB", "red-once"),
        ("STUB_JUDGE", "retry-keep"),
        ("STUB_REAL_DELETE", "1"),
        ("STUB_NEW_FLOWS", "a b"),
    ];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("acceptance: kept the flows from attempt 1, red again since dev moved"), "{text}");
    let calls = verify_calls(&trial);
    let reds: Vec<(&str, &str)> = calls.iter().filter(|(args, _, _)| args.starts_with("--red")).map(|(_, slots, held)| (slots.as_str(), held.as_str())).collect();
    assert_eq!(reds, [("1,2", "1:red 2:red"); 2], "{calls:?}");
    // Every other check holds one, alone.
    for (args, slots, held) in calls.iter().filter(|(args, _, _)| !args.starts_with("--red")) {
        assert_eq!((slots.as_str(), held.as_str()), ("1", "1:verify"), "{args:?}: {calls:?}");
    }
}

#[test]
fn kept_flows_that_no_longer_fail_on_the_moved_base_are_written_again() {
    // As above, and the moved dev already does what the kept flows look for.
    let trial = Trial::build("keep-flows-green", &kept_flows_workflow(true), ISSUE_WITH_FLOW);
    let env = [
        ("STUB_DEV", "id-base-moves"),
        ("STUB_REVIEW", "approve"),
        ("STUB_GITHUB", "red-once"),
        ("STUB_JUDGE", "retry-keep"),
        ("STUB_REAL_DELETE", "1"),
        ("STUB_RED_FAILS_ONCE_WITH", "Other.txt"),
    ];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("acceptance: kept the flows from attempt 1, red again since dev moved"), "{text}");
    assert!(text.contains("acceptance: could not keep the flows from attempt 1: `red` did not pass on them: `./verify.sh --red"), "{text}");
    assert!(text.contains("Writing them again"), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");
    // Written again, and the red step checked the new ones.
    assert_eq!(acceptance_calls(&trial, "claude"), 2);
    assert_eq!(red_runs(&trial), 3);
    assert!(!trial.log().contains("\"verdict\":\"reused\""));
}

#[test]
fn a_judgment_that_suspects_the_flows_has_them_written_again() {
    let trial = Trial::build("keep-flows-suspect", &kept_flows_workflow(false), ISSUE_WITH_FLOW);
    let env = [("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "changes-first-review"), ("STUB_JUDGE", "retry-flows")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("the next attempt writes its acceptance flows again: the judgment did not say they are not part of the problem"), "{text}");
    assert!(!text.contains("kept the flows"), "{text}");
    assert_eq!(trial.stub("claude.roles"), "acceptance\nreview\njudgment\nacceptance\nreview");
    assert_eq!(red_runs(&trial), 2);
    assert!(!trial.log().contains("\"verdict\":\"reused\""));
}

#[test]
fn kept_flows_that_conflict_with_the_base_are_written_again() {
    // While the first attempt works, another issue adds a flow at the path
    // this one adds. The sync conflicts there, and the judgment keeps the flows.
    let trial = Trial::build("keep-flows-conflict", &kept_flows_workflow(true), ISSUE_WITH_FLOW);
    let env = [("STUB_DEV", "id-base-takes-the-flow"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "retry-keep")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    let judged = trial.stub("judge.prompt.1");
    assert!(judged.contains("stopped at the `sync` step") && judged.contains("merging it in conflicts in: .maestro/a.yaml"), "{judged}");
    assert!(text.contains("the next attempt keeps the acceptance flows of this one"), "{text}");
    assert!(
        text.contains("acceptance: could not keep the flows from attempt 1: applying them conflicts with dev in .maestro/a.yaml. Writing them again"),
        "{text}"
    );
    assert!(text.contains("MERGED into dev"), "{text}");
    // Written and checked again, as before kept flows existed.
    assert_eq!(acceptance_calls(&trial, "claude"), 2);
    assert_eq!(red_runs(&trial), 2);
    assert!(!trial.log().contains("\"verdict\":\"reused\""));
}

#[test]
fn an_interrupted_attempt_still_reuses_the_kept_flows_when_it_picks_up() {
    // The mark is there, so the first attempt's red goes by. The judgment
    // removes it, and the second attempt is cut off as its red step begins.
    let trial = Trial::build("keep-flows-resume", &kept_flows_workflow(false), ISSUE_WITH_FLOW);
    let mark = trial.dir.join("stub/crash");
    fs::write(&mark, "not yet").unwrap();
    let cut = [
        ("STUB_DEV", "adds-its-id"),
        ("STUB_REVIEW", "changes-first-review"),
        ("STUB_JUDGE", "retry-keep"),
        ("STUB_JUDGE_ARMS_CRASH", "1"),
        ("FACTORY_TEST_CRASH_AT", "red"),
        ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap()),
    ];
    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    assert!(text.contains("kept the flows from attempt 1 (base unchanged, red skipped)"), "{text}");

    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'red'"), "{text}");
    assert!(text.contains("red: skipped, the kept flows failed on this same base in attempt 1"), "{text}");
    assert_eq!(trial.stub("claude.roles"), "acceptance\nreview\njudgment\nreview");
    assert_eq!(red_runs(&trial), 1);
    assert_eq!(trial.commits(), vec!["test(acceptance): flows for #7", "feat(a): attempt 2"]);
}

#[test]
fn the_next_attempt_is_told_where_the_last_one_stopped_and_the_judgments_reason() {
    // As BLNK-Tracker-Water #150: the first flows find a system title by an
    // ID nobody listed, the flow-ids gate stops the attempt before anyone
    // develops, and the judgment retries with a reason. The second attempt
    // is cut off as its developer is about to start, and picks up.
    let trial = Trial::build("last-attempt", &kept_flows_workflow(false), ISSUE_WITH_FLOW);
    let mark = trial.dir.join("stub/crash");
    fs::write(&mark, "not yet").unwrap();
    let env = [
        ("STUB_ACCEPTANCE", "title-by-id-first"),
        ("STUB_DEV", "adds-its-id"),
        ("STUB_REVIEW", "approve"),
        ("STUB_JUDGE", "retry-ids"),
        ("STUB_JUDGE_ARMS_CRASH", "1"),
        ("FACTORY_TEST_CRASH_AT", "develop"),
        ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap()),
    ];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    assert!(text.contains("judgment: retry. The writer found the Days title by id."), "{text}");
    // Nobody developed, so there was no developer to switch.
    let judged = trial.stub("judge.prompt.1");
    assert!(judged.contains("stopped at the `acceptance` step:\n\nflow-ids gate: flows use IDs that are neither listed for this issue nor in the code: ^Days$"), "{judged}");
    assert!(judged.contains("Available now: `retry`, `split`, `escalate`. Not available: `switch-vendor` (nobody has developed in this attempt yet)"), "{judged}");
    // The first writer was told it is the first attempt. The second is told
    // the gate's reason and the judgment's.
    let first = trial.stub("acceptance.prompt.1");
    assert!(first.contains("## What the last attempt ran into\n\nNone. This is the first attempt at this issue."), "{first}");
    let told = "Attempt 1 stopped at the `acceptance` step:\n\nflow-ids gate: flows use IDs that are neither listed for this issue nor in the code: ^Days$\n\nThe judgment chose `retry`: The writer found the Days title by id. Find system-drawn elements by their text.";
    let second = trial.stub("acceptance.prompt.2");
    assert!(second.contains(&format!("## What the last attempt ran into\n\n{told}")), "{second}");
    // The first attempt recorded how it ended, the second where the first stopped.
    let runs: Vec<PathBuf> = {
        let mut runs: Vec<PathBuf> = fs::read_dir(trial.dir.join("home/runs/o__r/issue-7")).unwrap().flatten().map(|run| run.path()).collect();
        runs.sort();
        runs
    };
    assert_eq!(runs.len(), 2, "{runs:?}");
    let saved = |run: &Path| serde_json::from_str::<serde_json::Value>(&fs::read_to_string(run.join("progress.json")).unwrap()).unwrap();
    assert_eq!(saved(&runs[0])["ended"]["action"], "retry");
    assert_eq!(saved(&runs[1])["last_attempt"]["step"], "acceptance");

    // The run picks up at develop, and the developer is told it too.
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'develop'"), "{text}");
    let developer = trial.stub("codex.prompt.1");
    assert!(developer.contains(&format!("## What the last attempt ran into\n\n{told}")), "{developer}");
    assert_eq!(trial.stub("claude.roles"), "acceptance\njudgment\nacceptance\nreview");
}

#[test]
fn a_persons_retry_tells_the_agents_where_the_last_run_stopped_and_why() {
    // The judgment leaves the issue for a person, who retries it.
    let trial = Trial::build("retry-told", &kept_flows_workflow(false), ISSUE_WITH_FLOW);
    let env = [("STUB_ACCEPTANCE", "title-by-id-first"), ("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "approve")];
    let (output, text) = trial.factory(&[], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("judgment: escalate. A person should look."), "{text}");
    let first = fs::read_dir(trial.dir.join("home/runs/o__r/issue-7")).unwrap().flatten().next().unwrap().file_name().to_string_lossy().to_string();

    let (output, text) = trial.cli(&["retry", "7"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains(&format!("retry: the agents are told where run {first} stopped, at `acceptance`, and the judgment's `escalate` and its reason")), "{text}");
    let second = trial.stub("acceptance.prompt.2");
    assert!(
        second.contains("## What the last attempt ran into\n\nThe run before this one stopped at the `acceptance` step:\n\nflow-ids gate: flows use IDs that are neither listed for this issue nor in the code: ^Days$\n\nThe judgment chose `escalate`: A person should look.\n\nA person then started the issue over."),
        "{second}"
    );
    assert!(trial.stub("codex.prompt.1").contains("The judgment chose `escalate`: A person should look."));
}

#[test]
fn kept_flows_never_leave_the_next_developer_in_the_writers_family() {
    // Without a providers file, switch-vendor swaps the vendors: Claude, who
    // wrote the flows, would develop next. So they are written again, by Codex.
    let trial = Trial::build("keep-flows-switch", &kept_flows_workflow(false), ISSUE_WITH_FLOW);
    let env = [("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "changes-first-review"), ("STUB_JUDGE", "switch-keep")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("the next attempt writes its acceptance flows again: anthropic wrote them, and nobody from another family may develop next"), "{text}");
    assert_eq!(acceptance_calls(&trial, "codex"), 1);
    assert_eq!(trial.stub("claude.roles"), "acceptance\nreview\njudgment\ndevelop");
    assert_eq!(red_runs(&trial), 2);
}

/// Acceptance, red, develop, verify and review with no fix round and no
/// judgment, so a review that asks for changes leaves the issue for a
/// person. With `github`, a run goes on to GitHub and merges.
fn retried_workflow(github: bool) -> String {
    let github = if github { "github:\n  review_check: review\n" } else { "" };
    format!("{WORKFLOW_WITH_ACCEPTANCE}{github}limits:\n  fix_rounds: 0\n  github_fix_rounds: 0\n")
}

/// The developer and the reviewer of a run and of the retry after it: the
/// first review asks for changes, and every later one approves.
const RETRIED: [(&str, &str); 2] = [("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "changes-first-review")];

/// Runs issue 7 until its review asks for changes and it waits for a
/// person, as BLNK-Tracker-Water #101 did, with its flows written and red.
/// Returns that run's id.
fn blocked_at_review(trial: &Trial) -> String {
    let (output, text) = trial.factory(&[], &RETRIED);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("FAILED at review"), "{text}");
    let runs: Vec<String> = fs::read_dir(trial.dir.join("home/runs/o__r/issue-7")).unwrap().flatten().map(|run| run.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0].clone()
}

/// The commit `refs/factory/flows/7` names in the project's checkout, or
/// nothing when it is not there.
fn saved_flows(trial: &Trial) -> String {
    trial.git(&trial.dir.join("repo"), &["for-each-ref", "--format=%(objectname)", "refs/factory/flows/7"])
}

/// Another issue merges into dev on GitHub.
fn move_dev(trial: &Trial) {
    let elsewhere = trial.dir.join("stub/elsewhere");
    trial.git(&trial.dir, &["clone", "--quiet", trial.dir.join("origin.git").to_str().unwrap(), elsewhere.to_str().unwrap()]);
    fs::write(elsewhere.join("Other.txt"), "from another issue\n").unwrap();
    trial.git(&elsewhere, &["add", "-A"]);
    trial.git(&elsewhere, &["commit", "--quiet", "-m", "feat: another issue"]);
    trial.git(&elsewhere, &["push", "--quiet", "origin", "dev"]);
}

#[test]
fn a_persons_retry_after_a_review_failure_keeps_the_flows_and_skips_acceptance_and_red() {
    let trial = Trial::build("retry-keeps", &retried_workflow(false), ISSUE_WITH_FLOW);
    let first = blocked_at_review(&trial);
    // The run saved its acceptance commit where the retry's cleanup leaves it.
    let repo = trial.dir.join("repo");
    let saved = saved_flows(&trial);
    assert_eq!(trial.git(&repo, &["log", "-1", "--format=%s", &saved]), "test(acceptance): flows for #7");

    let (output, text) = trial.cli(&["retry", "7"], &RETRIED);
    assert!(output.status.success(), "{text}");
    assert!(text.contains(&format!("retry: keeps the acceptance flows of run {first} (contract unchanged), unless they no longer apply on the new base")), "{text}");
    assert!(text.contains("acceptance: kept the flows from the run before the retry (contract unchanged, base unchanged, red skipped)"), "{text}");
    assert!(text.contains("red: skipped, the kept flows failed on this same base in the run before the retry"), "{text}");
    assert!(text.contains("PASSED every step"), "{text}");
    // One acceptance call and one red check, across both runs.
    assert_eq!(trial.stub("claude.roles"), "acceptance\nreview\nreview");
    assert_eq!(red_runs(&trial), 1);
    // The engine committed the flows again, and the new developer built on them.
    assert_eq!(trial.commits(), vec!["test(acceptance): flows for #7", "feat(a): attempt 2"]);
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert!(trial.git(&worktree, &["log", "-1", "--format=%b", "HEAD~1"]).contains(&format!("Kept from run {first}, where they were {}.", &saved[..10])));
    assert!(trial.stub("codex.prompt.2").contains("the element must be tappable"), "the writer's notes still reach the developer");
    let log = trial.log();
    let reused: Vec<&str> = log.lines().filter(|line| line.contains("\"verdict\":\"reused\"")).collect();
    assert_eq!(reused.len(), 2, "{log}");
    // The saved flows are now the new commit, and were never pushed.
    assert_eq!(saved_flows(&trial), trial.git(&worktree, &["rev-parse", "HEAD~1"]));
    assert!(trial.git(&trial.dir.join("origin.git"), &["for-each-ref", "refs/factory"]).is_empty());
}

#[test]
fn a_persons_retry_runs_red_again_on_the_kept_flows_when_dev_moved() {
    let trial = Trial::build("retry-moved", &retried_workflow(true), ISSUE_WITH_FLOW);
    let first = blocked_at_review(&trial);
    move_dev(&trial);

    let (output, text) = trial.cli(&["retry", "7"], &RETRIED);
    assert!(output.status.success(), "{text}");
    assert!(text.contains(&format!("retry: keeps the acceptance flows of run {first}")), "{text}");
    let dev = trial.git(&trial.dir.join("origin.git"), &["rev-parse", "dev"]);
    assert!(text.contains(&format!("from dev at {}", &dev[..10])), "{text}");
    assert!(text.contains("acceptance: kept the flows from the run before the retry (contract unchanged, red again since dev moved)"), "{text}");
    assert!(text.contains("red: skipped, it already ran on the kept flows, at the acceptance step"), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");
    // Written once, checked on each base.
    assert_eq!(acceptance_calls(&trial, "claude"), 1);
    assert_eq!(red_runs(&trial), 2);
    // Merged: the saved flows are gone with the branch and the worktree.
    assert_eq!(saved_flows(&trial), "");
}

#[test]
fn a_persons_retry_writes_the_flows_again_when_the_issue_changed() {
    let trial = Trial::build("retry-changed", &retried_workflow(false), ISSUE_WITH_FLOW);
    let first = blocked_at_review(&trial);
    // A person sharpens a criterion on GitHub before retrying.
    let file = trial.dir.join("stub/issue.json");
    let mut issue: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    issue["body"] = serde_json::json!(ISSUE_WITH_FLOW.replace("The element can be tapped", "The element can be tapped twice"));
    fs::write(&file, issue.to_string()).unwrap();

    let (output, text) = trial.cli(&["retry", "7"], &RETRIED);
    assert!(output.status.success(), "{text}");
    assert!(text.contains(&format!("retry: writes the acceptance flows again, not those of run {first}: the issue changed since they were written")), "{text}");
    assert!(text.contains("acceptance: could not keep the flows from the run before the retry: the issue changed since they were written. Writing them again"), "{text}");
    assert_eq!(trial.stub("claude.roles"), "acceptance\nreview\nacceptance\nreview");
    assert_eq!(red_runs(&trial), 2);
    assert!(!trial.log().contains("\"verdict\":\"reused\""));
}

#[test]
fn retry_fresh_writes_the_flows_again() {
    let trial = Trial::build("retry-fresh", &retried_workflow(false), ISSUE_WITH_FLOW);
    blocked_at_review(&trial);
    let (output, text) = trial.cli(&["retry", "7", "--fresh"], &RETRIED);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("retry: writes the acceptance flows again (--fresh)"), "{text}");
    assert!(!text.contains("could not keep the flows") && !text.contains("kept the flows"), "{text}");
    assert_eq!(acceptance_calls(&trial, "claude"), 2);
    assert_eq!(red_runs(&trial), 2);
    // The new flows are what is saved now.
    let worktree = trial.dir.join("home/worktrees/o__r/issue-7");
    assert_eq!(saved_flows(&trial), trial.git(&worktree, &["rev-parse", "HEAD~1"]));
}

#[test]
fn a_retry_whose_saved_commit_is_gone_writes_the_flows_again() {
    let trial = Trial::build("retry-missing", &retried_workflow(false), ISSUE_WITH_FLOW);
    let first = blocked_at_review(&trial);
    trial.git(&trial.dir.join("repo"), &["update-ref", "-d", "refs/factory/flows/7"]);

    let (output, text) = trial.cli(&["retry", "7"], &RETRIED);
    assert!(output.status.success(), "{text}");
    assert!(text.contains(&format!("retry: writes the acceptance flows again, not those of run {first}: their saved commit refs/factory/flows/7 is missing")), "{text}");
    assert!(text.contains("acceptance: could not keep the flows from the run before the retry: their saved commit refs/factory/flows/7 is missing. Writing them again"), "{text}");
    assert_eq!(acceptance_calls(&trial, "claude"), 2);
    assert_eq!(red_runs(&trial), 2);
}

#[test]
fn drop_removes_the_saved_flows_so_a_later_retry_writes_them_again() {
    let trial = Trial::build("retry-drop", &retried_workflow(false), ISSUE_WITH_FLOW);
    let first = blocked_at_review(&trial);
    assert_ne!(saved_flows(&trial), "");

    let (output, text) = trial.cli(&["drop", "7"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("removed the saved acceptance flows refs/factory/flows/7"), "{text}");
    assert_eq!(saved_flows(&trial), "");
    // Its run files stay, and still say which flows it wrote.
    assert!(trial.dir.join(format!("home/runs/o__r/issue-7/{first}/progress.json")).exists());

    let (output, text) = trial.cli(&["retry", "7"], &RETRIED);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("their saved commit refs/factory/flows/7 is missing"), "{text}");
    assert_eq!(acceptance_calls(&trial, "claude"), 2);
}

#[test]
fn an_answer_off_the_menu_goes_to_a_person() {
    let trial = Trial::build("j-menu", &judged_workflow(0, 2), ISSUE_BODY);
    let env = [("STUB_DEV", "never"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "dance")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("The judgment chose `merge-anyway`, but that is not on the menu"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1");

    // The person's list says what failed, what the judgment said, and what to do.
    let (_, listed) = trial.cli(&["blocked"], &[]);
    assert!(listed.contains("o/r#7 a"), "{listed}");
    assert!(listed.contains("what failed: 0 fix rounds were used and 'verify' still fails"), "{listed}");
    assert!(listed.contains("judgment: escalate. The judgment chose `merge-anyway`"), "{listed}");
    assert!(listed.contains("`factory retry 7` starts it over"), "{listed}");
}

#[test]
fn a_judgment_cannot_keep_an_issue_going_past_its_attempts() {
    let trial = Trial::build("j-limit", &judged_workflow(0, 1), ISSUE_BODY);
    let env = [("STUB_DEV", "never"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "retry")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("FAILED at verify, in attempt 2"), "{text}");
    assert!(text.contains("The judgment chose `retry`, but this issue has no new attempts left"), "{text}");
    assert_eq!((trial.stub("codex.count").as_str(), trial.stub("judge.count").as_str()), ("2", "2"));
    // The second judgment was told what was no longer available, and what came before.
    let second = trial.stub("judge.prompt.2");
    assert!(second.contains("Available now: `split`, `escalate`. Not available: `retry`"), "{second}");
    assert!(second.contains("Attempt 1 stopped at `verify`"), "{second}");
}

#[test]
fn a_split_is_proposed_as_a_plan_for_a_person_and_creates_nothing() {
    let trial = Trial::build("j-split", &judged_workflow(0, 2), ISSUE_BODY);
    in_milestone(&trial, serde_json::json!({ "number": 3, "title": "v0.3.0" }));
    let env = [("STUB_DEV", "never"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "bad-split-then-good")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "the issue waits for a person: {text}");
    // The first proposal broke a plan rule, so the validator's errors went back once.
    assert!(text.contains("the proposed split is not a valid plan, asking once more"), "{text}");
    assert!(trial.stub("judge.prompt.2").contains("overlap on Sources/P1/"), "{}", trial.stub("judge.prompt.2"));
    assert!(text.contains("The split is proposed as a plan in https://example.invalid/o/r/pull/92"), "{text}");

    // A pull request into main, where plans are reviewed, holding one plan file.
    let opened = trial.json("pr.json");
    assert_eq!((opened["base"].as_str(), opened["head"].as_str()), (Some("main"), Some("plan/trial-split-7")));
    let origin = trial.dir.join("origin.git");
    assert_eq!(trial.git(&origin, &["diff", "--name-only", "main", "plan/trial-split-7"]), "plans/trial-split-7.yaml");
    let plan = trial.git(&origin, &["show", "plan/trial-split-7:plans/trial-split-7.yaml"]);
    assert!(plan.contains("plan: trial-split-7") && plan.contains("key: part-one") && plan.contains("key: part-two"), "{plan}");
    // The split stays in the issue's milestone, and its pull request is labelled.
    assert!(plan.contains("milestone: v0.3.0"), "{plan}");
    assert_eq!(trial.json("labels-92.json")["labels"], serde_json::json!(["factory"]));
    // No issue was created, and the developer was not called again.
    assert!(!trial.stub("gh.calls").contains("POST repos/o/r/issues\n"), "{}", trial.stub("gh.calls"));
    assert_eq!(trial.stub("codex.count"), "1");
}

#[test]
fn a_split_of_an_ipad_issue_keeps_its_device_label() {
    // main's factory.yaml lists ios then ipad, so plan checking wants a
    // device label on every split issue.
    let devices = "devices:\n  ios:  { acceptance: maestro, simulator: iphone }\n  ipad: { acceptance: maestro, simulator: ipad }\n";
    let trial = Trial::build("j-split-ipad", &format!("{}{devices}", judged_workflow(0, 2)), ISSUE_BODY).with_labels(&["device:ipad"]);
    // main also holds a plan merged before the project listed the iPad. Its
    // issue has no device label, which doesn't stop the split.
    let repo = trial.dir.join("repo");
    fs::create_dir_all(repo.join("plans")).unwrap();
    fs::write(repo.join("plans/old-v1.yaml"), "plan: old-v1\ntitle: Old\nissues:\n  - {key: list, title: List, scope: [Sources/List/], accept: [x]}\n").unwrap();
    trial.git(&repo, &["add", "-A"]);
    trial.git(&repo, &["commit", "--quiet", "-m", "plan: old"]);
    trial.git(&repo, &["push", "--quiet", "origin", "HEAD:main"]);
    let env = [("STUB_DEV", "never"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "split")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "the issue waits for a person: {text}");
    assert!(text.contains("The split is proposed as a plan in https://example.invalid/o/r/pull/"), "{text}");
    assert!(!text.contains("not a valid plan"), "{text}");
    let origin = trial.dir.join("origin.git");
    let plan = trial.git(&origin, &["show", "plan/trial-split-7:plans/trial-split-7.yaml"]);
    assert_eq!(plan.matches("- device:ipad").count(), 2, "{plan}");
}

/// Develop, verify and review with no fix round, and a judgment. With
/// `github`, the run goes on to GitHub and merges. `limits` goes under the
/// `limits` block.
fn finishing_workflow(github: bool, limits: &str) -> String {
    let github = if github { "github:\n  review_check: review\n" } else { "" };
    format!(
        "workflow:\n  - develop: {{ module: agent/dev, vendor: codex }}\n  - verify:  {{ module: check/verify }}\n  - review:  {{ module: agent/review, vendor: claude }}\non_fail:\n  verify: develop\n  review: develop\n{github}judgment: {{ module: judgment/stuck, vendor: claude }}\nlimits:\n  fix_rounds: 0\n  github_fix_rounds: 0\n{limits}"
    )
}

/// What the run's `progress.json` says.
fn progress(trial: &Trial) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(run_folder(trial).join("progress.json")).unwrap()).unwrap()
}

#[test]
fn a_judgment_gives_nearly_done_work_one_more_round_and_it_merges() {
    // As BLNK-Tracker-Water #101's second attempt: verify passes, and the
    // review that used the last round leaves one change, tied to a regression.
    let trial = Trial::build("j-extend", &finishing_workflow(true, ""), ISSUE_BODY);
    let env = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "regression-first"), ("STUB_JUDGE", "extend"), ("STUB_GITHUB", "green")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("judgment: extend. one more round for the review's 1 item. One small layout fix is left, and verify passes."), "{text}");
    assert!(text.contains("fix round 1 of 1: back to develop after review failed"), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");
    // The judgment was offered both ways to finish.
    let prompt = trial.stub("judge.prompt.1");
    assert!(prompt.contains("Available now: `extend`, `ship-with-follow-up`, `retry`, `switch-vendor`, `split`, `escalate`."), "{prompt}");
    // The developer continued its own session with the review's item, and
    // verify and a fresh review judged the new commit.
    assert_eq!(trial.stub("codex.count"), "2");
    assert!(trial.stub("codex.args.2").starts_with("exec resume stub-session"), "{}", trial.stub("codex.args.2"));
    let fix = trial.stub("codex.prompt.2");
    assert!(fix.contains("fix round 1 of 1") && fix.contains("at the `review` step"), "{fix}");
    assert!(fix.contains("R1: Reserve space for the Back button in Sources/A.swift:3-5."), "{fix}");
    assert_eq!(trial.stub("claude.roles"), "review\njudgment\nreview");
    assert_eq!(trial.log().matches("\"step\":\"verify\"").count(), 2);
    // A row for what the engine did, and the grant in progress.json.
    assert!(trial.log().contains("\"step\":\"extend\"") && trial.log().contains("\"verdict\":\"granted\""), "{}", trial.log());
    assert_eq!(progress(&trial)["extended"], 1);
    // The same attempt goes on, so nothing says a last attempt stopped.
    assert!(progress(&trial)["last_attempt"].is_null() && progress(&trial)["ended"].is_null(), "{}", progress(&trial));
    let pr = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(pr.contains("## Fix rounds\n\n1. `review` failed"), "{pr}");
    assert!(!pr.contains("Shipped with follow-ups"), "{pr}");
}

#[test]
fn an_extra_round_that_fails_too_goes_back_to_the_judgment_without_extend() {
    let trial = Trial::build("j-extend-twice", &finishing_workflow(false, ""), ISSUE_BODY);
    let env = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "regression-always"), ("STUB_JUDGE", "extend")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert_eq!((trial.stub("codex.count").as_str(), trial.stub("judge.count").as_str()), ("2", "2"));
    // The second judgment knows the round was used, and may not grant another.
    let second = trial.stub("judge.prompt.2");
    assert!(second.contains("1 fix round was used, the judgment's extra round, and 'review' still fails"), "{second}");
    assert!(second.contains("Attempt 1 used its fix rounds at `review`. The judgment chose `extend`, one more round"), "{second}");
    assert!(second.contains("Available now: `ship-with-follow-up`, `retry`"), "{second}");
    assert!(second.contains("`extend` (this attempt has had its extra round already)"), "{second}");
    assert!(text.contains("The judgment chose `extend`, but this attempt has had its extra round already, so a person decides"), "{text}");
    assert!(text.contains("FAILED at review, in attempt 1, after 1 fix round(s)"), "{text}");
    assert_eq!(trial.log().matches("\"verdict\":\"granted\"").count(), 1);
}

#[test]
fn an_extra_round_stays_granted_when_the_run_is_cut_off() {
    let trial = Trial::build("j-extend-resume", &finishing_workflow(false, ""), ISSUE_BODY);
    // The mark is there, so the first verify goes by. The judgment removes
    // it, so the run is cut off at the verify of the extra round.
    let mark = trial.dir.join("stub/crash");
    fs::write(&mark, "").unwrap();
    let env = [
        ("STUB_DEV", "never-breaks"),
        ("STUB_REVIEW", "regression-always"),
        ("STUB_JUDGE", "extend"),
        ("STUB_JUDGE_ARMS_CRASH", "1"),
        ("FACTORY_TEST_CRASH_AT", "verify"),
        ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap()),
    ];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    assert_eq!(progress(&trial)["extended"], 1);

    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'verify'"), "{text}");
    // The extra round was not granted twice: the second judgment was told so.
    assert_eq!((trial.stub("codex.count").as_str(), trial.stub("judge.count").as_str()), ("2", "2"));
    assert!(trial.stub("judge.prompt.2").contains("`extend` (this attempt has had its extra round already)"), "{}", trial.stub("judge.prompt.2"));
    assert!(text.contains("but this attempt has had its extra round already"), "{text}");
}

#[test]
fn a_judgment_ships_a_regression_as_a_follow_up_and_the_issue_merges() {
    let trial = Trial::build("j-ship", &finishing_workflow(true, ""), ISSUE_BODY);
    in_milestone(&trial, serde_json::json!({ "number": 3, "title": "0.3.0" }));
    let env = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "regression-always"), ("STUB_JUDGE", "ship"), ("STUB_GITHUB", "green")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("judgment: ship-with-follow-up. the review's 1 item goes to a follow-up issue, and the run goes on as if the review approved. Only a small regression is left"), "{text}");
    let title = "Regression from #7: Reserve space for the Back button in Sources/A.swift:3-5";
    assert!(text.contains(&format!("ship-with-follow-up: filed as #100: {title}")), "{text}");
    assert!(text.contains("MERGED into dev"), "{text}");
    // No fix round and no second review: every step after review still ran.
    assert_eq!(trial.stub("codex.count"), "1");
    assert_eq!(trial.stub("claude.roles"), "review\njudgment");
    assert!(trial.dir.join("stub/merge-7.json").exists());

    // One follow-up issue, in the issue's milestone, for the change only:
    // the person check is not a blocking item.
    assert_eq!(trial.issues_filed(), 1);
    let filed = &trial.json("filed.json")[0];
    assert_eq!(filed["title"], title);
    assert_eq!(filed["labels"], serde_json::json!([{"name": "follow-up"}]));
    assert_eq!(filed["milestone"], 3);
    let body = filed["body"].as_str().unwrap();
    assert!(body.contains("## What to change\n\nReserve space for the Back button in Sources/A.swift:3-5. The date overlaps it at large text sizes."), "{body}");
    assert!(body.contains("## The regression\n\nregression: the native title on dev reserved space for Back"), "{body}");
    assert!(body.contains("Left by #7, which shipped with it as a follow-up."), "{body}");
    assert!(!body.contains("factory:issue"), "{body}");

    // The pull request says what it shipped with, and links each.
    let pr = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(pr.contains("- Review (claude): changes on `") && pr.contains("`, shipped by the judgment with its 1 blocking item as a follow-up, see below\n"), "{pr}");
    assert!(pr.contains("\n## Shipped with follow-ups\n\nThe review of `"), "{pr}");
    assert!(pr.contains("The judgment's reason: Only a small regression is left, safer to fix after this lands."), "{pr}");
    assert!(pr.contains(&format!("- #100: {title} (regression: the native title on dev reserved space for Back)\n")), "{pr}");
    let log = trial.log();
    assert!(log.contains("\"step\":\"ship-with-follow-up\"") && log.contains("\"verdict\":\"shipped\""), "{log}");
    assert_eq!(progress(&trial)["shipped"]["items"][0]["issue"][0], 100);
}

#[test]
fn ship_is_refused_when_an_item_ties_to_a_criterion() {
    let trial = Trial::build("j-ship-criterion", &finishing_workflow(false, ""), ISSUE_BODY);
    let env = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "criterion-always"), ("STUB_JUDGE", "ship")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("The judgment chose `ship-with-follow-up`, but a blocking item is tied to a criterion or an anti-goal, not only to a regression, so a person decides"), "{text}");
    // One more round was still on offer.
    let prompt = trial.stub("judge.prompt.1");
    assert!(prompt.contains("Available now: `extend`, `retry`, `switch-vendor`, `split`, `escalate`."), "{prompt}");
    assert!(prompt.contains("`ship-with-follow-up` (a blocking item is tied to a criterion or an anti-goal, not only to a regression)"), "{prompt}");
    assert_eq!(trial.issues_filed(), 0, "{}", trial.stub("gh.calls"));
    assert!(!trial.log().contains("\"verdict\":\"shipped\""));
}

#[test]
fn neither_is_offered_when_verify_did_not_pass_on_the_reviewed_commit() {
    // A project's own review module that needs no verify log, so its review
    // comes before verify and judges a commit verify never passed.
    let workflow = "workflow:\n  - develop: { module: agent/dev, vendor: codex }\n  - review:  { module: agent/review, vendor: claude }\n  - verify:  { module: check/verify }\non_fail:\n  verify: develop\n  review: develop\njudgment: { module: judgment/stuck, vendor: claude }\nlimits:\n  fix_rounds: 0\n";
    let trial = Trial::build("j-unverified", workflow, ISSUE_BODY);
    let repo = trial.dir.join("repo");
    fs::create_dir_all(repo.join("modules/agent/review")).unwrap();
    let module = "name: review\nkind: agent\nrole: review\nneeds: [issue, worktree, head_sha]\nproduces: [verdict]\nprompt: prompt.md\noutput_schema: verdict.schema.json\naccess: read-only\ntimeout_minutes: 15\n";
    fs::write(repo.join("modules/agent/review/module.yaml"), module).unwrap();
    trial.git(&repo, &["add", "-A"]);
    trial.git(&repo, &["commit", "--quiet", "-m", "review before verify"]);
    trial.git(&repo, &["push", "--quiet", "origin", "dev"]);

    let env = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "regression-always"), ("STUB_JUDGE", "extend")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    let prompt = trial.stub("judge.prompt.1");
    assert!(prompt.contains("`extend` and `ship-with-follow-up` (the last verify did not pass on the commit the review judged)"), "{prompt}");
    assert!(text.contains("The judgment chose `extend`, but the last verify did not pass on the commit the review judged, so a person decides"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1");
}

#[test]
fn a_project_can_turn_off_both_ways_to_finish() {
    let trial = Trial::build("j-finish-off", &finishing_workflow(false, "  extend_rounds: 0\n  ship_with_follow_up: false\n"), ISSUE_BODY);
    let env = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "regression-always"), ("STUB_JUDGE", "extend")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert_eq!(output.status.code(), Some(1), "{text}");
    let prompt = trial.stub("judge.prompt.1");
    assert!(prompt.contains("Available now: `retry`, `switch-vendor`, `split`, `escalate`."), "{prompt}");
    assert!(prompt.contains("`extend` (this project's factory.yaml sets `limits.extend_rounds` to 0), and `ship-with-follow-up` (this project's factory.yaml sets `limits.ship_with_follow_up` to false)"), "{prompt}");
    assert!(text.contains("The judgment chose `extend`, but this project's factory.yaml sets `limits.extend_rounds` to 0, so a person decides"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1");
}

#[test]
fn retry_takes_over_what_a_blocked_run_left_on_github() {
    let trial = Trial::build("j-retry-cli", &github_workflow(0), ISSUE_BODY);
    let stuck = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "always-red"), ("STUB_REAL_DELETE", "1")];
    let (output, text) = trial.factory(&[], &stuck);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("the pull request stays open"), "{text}");
    let first_head = trial.pushed_head();

    // A plain run refuses, and says how to take over.
    let (output, text) = trial.factory(&[], &stuck);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("Use `factory retry 7`"), "{text}");

    // Retrying closes that pull request, deletes that branch, and starts from
    // nothing. With GitHub green this time, it merges.
    let green = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green")];
    let (output, text) = trial.cli(&["retry", "7"], &[green[0], green[1], green[2], ("STUB_REAL_DELETE", "1")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("closing https://example.invalid/o/r/pull/9, which an earlier attempt opened"), "{text}");
    assert!(trial.dir.join("stub/pr-closed-7").exists());
    assert!(text.contains("MERGED into dev"), "{text}");
    assert_ne!(trial.json("merge.json")["sha"].as_str().unwrap(), first_head, "the merged commit is the new attempt's");
    assert_eq!(trial.stub("gh.calls").matches("POST repos/o/r/pulls\n").count(), 2);
}

#[test]
fn drop_takes_an_issue_off_the_queue_and_removes_what_the_engine_made() {
    let trial = Trial::build("j-drop", &github_workflow(0), ISSUE_BODY);
    let stuck = [("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "always-red"), ("STUB_REAL_DELETE", "1")];
    assert_eq!(trial.factory(&[], &stuck).0.status.code(), Some(1));
    assert!(trial.cli(&["blocked"], &[]).1.contains("pull request: https://example.invalid/o/r/pull/9"));

    let (output, text) = trial.cli(&["drop", "7"], &stuck);
    assert!(output.status.success(), "{text}");
    assert!(trial.dir.join("stub/pr-closed-7").exists(), "{text}");
    assert!(!trial.dir.join("home/worktrees/o__r/issue-7").exists());
    assert!(trial.git(&trial.dir.join("origin.git"), &["for-each-ref", "refs/heads/factory"]).is_empty());
    let calls = trial.stub("gh.calls");
    for label in ["today", "in-progress", "blocked"] {
        assert!(calls.contains(&format!("DELETE repos/o/r/issues/7/labels/{label}")), "{calls}");
    }
    // It no longer waits for a person, and its run files are still there.
    assert!(trial.cli(&["blocked"], &[]).1.contains("no issue is waiting for a person"));
    assert!(trial.dir.join("home/runs/o__r/issue-7").exists());
}

/// A workflow with a research step, a summary and the GitHub loop.
fn full_workflow() -> String {
    "workflow:\n  - research: { module: agent/research, vendor: claude }\n  - develop:  { module: agent/dev, vendor: codex }\n  - verify:   { module: check/verify }\n  - review:   { module: agent/review, vendor: claude }\non_fail:\n  verify: develop\n  review: develop\ngithub:\n  review_check: review\nsummary: { module: agent/summary, vendor: claude }\njudgment: { module: judgment/stuck, vendor: claude }\nlimits:\n  fix_rounds: 0\n".to_string()
}

#[test]
fn an_issue_that_asks_for_research_gets_notes_before_anyone_develops() {
    let trial = Trial::build("research", &full_workflow(), ISSUE_BODY).with_labels(&["needs-research"]);
    let (output, text) = trial.run_to_github("right-first-time", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.pushed(), vec!["docs(research): notes for #7", "feat(a): attempt 1"]);
    assert_eq!(trial.stub("claude.roles"), "research\nreview\nsummary");
    // The researcher may use the web and writes one file. The developer is pointed at it.
    assert!(trial.stub("claude.args.1").contains("WebSearch WebFetch"), "{}", trial.stub("claude.args.1"));
    assert!(trial.stub("research.prompt").contains("The issue is labelled `needs-research`"));
    let developer = trial.stub("codex.prompt.1");
    assert!(developer.contains("Read `research/issue-7.md` before you start. Its main finding: Use the store."), "{developer}");

    // The pull request leads with the summary written for a person, and
    // keeps the facts the engine recorded.
    let body = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(body.starts_with("Closes #7\n\n## Summary\n\nAdds the marker file.\n\nA clean pass."), "{body}");
    assert!(body.contains("## Research") && body.contains("`research/issue-7.md`"), "{body}");
    assert!(body.contains("## Verification") && body.contains("Scope gate: passed"), "{body}");
    // The reviewer names where each criterion is met, under its verdict.
    assert!(body.contains("- Review (claude): approve on `") && body.contains("`\n  - Adds the file: met at Sources/A.swift:1\n"), "{body}");
    assert!(body.contains("- Look at A.swift once") && body.contains("- Open question from research: Is it fast enough?"), "{body}");
    assert!(text.contains("MERGED into dev"), "{text}");

    // The day's handoff repeats it, from what was recorded.
    let out = trial.dir.join("handoffs");
    let (output, listed) = trial.cli(&["handoff", "--out", out.to_str().unwrap()], &[]);
    assert!(output.status.success(), "{listed}");
    let file = fs::read_dir(out.join("r")).unwrap().next().unwrap().unwrap().path();
    let handoff = fs::read_to_string(&file).unwrap();
    assert!(handoff.contains("| #7 Add the file | Merged | https://example.invalid/o/r/pull/9 |"), "{handoff}");
    assert!(handoff.contains("- Look at A.swift once") && handoff.contains("Adds the marker file."), "{handoff}");
    assert!(handoff.contains("## Needs a person\n\nNothing."), "{handoff}");
}

#[test]
fn research_is_skipped_unless_asked_for_and_must_name_its_sources() {
    let trial = Trial::build("research-skip", &full_workflow(), ISSUE_BODY);
    let (output, text) = trial.run_to_github("right-first-time", "green", &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("research: skipped, the issue does not ask for research"), "{text}");
    assert_eq!(trial.stub("claude.roles"), "review\nsummary");
    assert!(trial.stub("codex.prompt.1").contains("None was needed for this issue."));

    let trial = Trial::build("research-bare", &full_workflow(), ISSUE_BODY).with_labels(&["needs-research"]);
    let (output, text) = trial.factory(&[], &[("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_RESEARCH", "no-sources"), ("STUB_JUDGE", "escalate")]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("must list its sources under `## Sources`"), "{text}");
    assert_eq!(trial.stub("codex.count"), "", "nobody develops from notes without sources");
}

#[test]
fn a_judgment_can_send_an_issue_to_research_first() {
    let trial = Trial::build("research-judged", &full_workflow(), ISSUE_BODY);
    let env = [("STUB_DEV", "fix-on-second"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "research"), ("STUB_GITHUB", "green")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("judgment: research. Find out which marker verify wants."), "{text}");
    // The first attempt had no research. The second starts with it, on the judgment's question.
    assert_eq!(trial.stub("claude.roles"), "judgment\nresearch\nreview");
    assert!(trial.stub("judge.prompt.1").contains("`research`, `split`, `escalate`"), "{}", trial.stub("judge.prompt.1"));
    assert!(trial.stub("research.prompt").contains("Find out which marker verify wants."));
    assert_eq!(trial.commits(), vec!["docs(research): notes for #7", "feat(a): attempt 2"]);
}

#[test]
fn a_failed_summary_never_holds_up_a_pull_request() {
    let trial = Trial::build("summary-broken", &full_workflow(), ISSUE_BODY);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("STUB_SUMMARY", "broken")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("summary: none"), "{text}");
    let body = trial.json("pr.json")["body"].as_str().unwrap().to_string();
    assert!(body.starts_with("Closes #7\n\n## What changed\n\nattempt 1"), "{body}");
    assert!(text.contains("MERGED into dev"), "{text}");
}

#[test]
fn promote_opens_one_pull_request_into_main_and_never_merges_it() {
    let trial = Trial::build("promote", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.cli(&["promote"], &[]);
    assert!(output.status.success() && text.contains("nothing to promote"), "{text}");

    let merged = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("STUB_REAL_MERGE", "1")];
    assert!(trial.factory(&[], &merged).0.status.success());
    let (output, text) = trial.cli(&["promote"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("opened https://example.invalid/o/r/pull/92: 1 change(s). A person approves and merges it"), "{text}");
    let opened = trial.json("pr-90.json");
    assert_eq!((opened["base"].as_str(), opened["head"].as_str()), (Some("main"), Some("dev")));
    assert_eq!(opened["title"], "promote: dev to main (1 change)");
    assert!(opened["body"].as_str().unwrap().contains("- feat(a): attempt 1 (#9)"), "{opened}");

    // Asked again, it refreshes that pull request and opens no second one.
    let (_, text) = trial.cli(&["promote"], &[]);
    assert!(text.contains("refreshed https://example.invalid/o/r/pull/92"), "{text}");
    let calls = trial.stub("gh.calls");
    assert_eq!(calls.matches("POST repos/o/r/pulls\n").count(), 2, "one for the issue, one for the promotion: {calls}");
    assert!(!calls.contains("PUT repos/o/r/pulls/92/merge"), "{calls}");
}

#[test]
fn a_workflow_change_is_checked_and_then_proposed_as_a_pull_request() {
    let trial = Trial::build("wf-propose", &github_workflow(2), ISSUE_BODY);
    let (output, text) = trial.cli(&["workflow", "validate"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("workflow OK: develop -> verify -> review"), "{text}");
    assert!(text.contains("a failed verify goes back to develop"), "{text}");

    // A draft that breaks the rules is never proposed.
    let bad = trial.dir.join("bad.yaml");
    fs::write(&bad, github_workflow(2).replace("  verify: develop\n", "").replace("vendor: claude", "vendor: codex")).unwrap();
    let (output, text) = trial.cli(&["workflow", "propose", "--file", bad.to_str().unwrap()], &[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("step 'verify' can fail and has no on_fail"), "{text}");
    assert!(text.contains("step 'review' must use a different vendor"), "{text}");
    assert!(!trial.stub("gh.calls").contains("POST repos/o/r/pulls"), "{}", trial.stub("gh.calls"));

    // A valid one becomes a pull request into the default branch, and dev itself is untouched.
    let good = trial.dir.join("good.yaml");
    fs::write(&good, github_workflow(1)).unwrap();
    let (output, text) = trial.cli(&["workflow", "propose", "--file", good.to_str().unwrap()], &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("opened https://example.invalid/o/r/pull/92. A person merges it"), "{text}");
    let opened = trial.json("pr-90.json");
    assert_eq!(opened["base"], "dev");
    let branch = opened["head"].as_str().unwrap().to_string();
    assert!(branch.starts_with("factory/workflow-"), "{branch}");
    let origin = trial.dir.join("origin.git");
    assert_eq!(trial.git(&origin, &["diff", "--name-only", "dev", &branch]), "factory.yaml");
    assert!(trial.git(&origin, &["show", &format!("{branch}:factory.yaml")]).contains("github_fix_rounds: 1"));
    assert!(trial.git(&origin, &["show", "dev:factory.yaml"]).contains("github_fix_rounds: 2"));
    assert!(!trial.stub("gh.calls").contains("/merge"), "{}", trial.stub("gh.calls"));

    // Proposing what is already there changes nothing.
    fs::write(&good, github_workflow(2)).unwrap();
    let (output, text) = trial.cli(&["workflow", "propose", "--file", good.to_str().unwrap()], &[]);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("nothing would change"), "{text}");
}

#[test]
fn a_new_module_is_scaffolded_into_a_pull_request() {
    let trial = Trial::build("module-new", &github_workflow(2), ISSUE_BODY);
    let (_, listed) = trial.cli(&["module", "list"], &[]);
    assert!(listed.contains("check/verify  check, built-in") && listed.contains("agent/dev  agent (dev), built-in"), "{listed}");
    assert!(!listed.contains("check/lint"), "{listed}");

    let (_, shown) = trial.cli(&["module", "new", "check/lint", "--dry-run"], &[]);
    assert!(shown.contains("--- modules/check/lint/module.yaml") && shown.contains("run: ./modules/check/lint/run.sh"), "{shown}");
    assert!(!trial.stub("gh.calls").contains("POST repos/o/r/pulls"));

    let (output, text) = trial.cli(&["module", "new", "check/lint"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("opened https://example.invalid/o/r/pull/92 with 2 file(s)"), "{text}");
    let origin = trial.dir.join("origin.git");
    let files = trial.git(&origin, &["ls-tree", "-r", "factory/module-check-lint", "modules/"]);
    // The script is executable, and fails until someone writes it.
    assert!(files.contains("100755") && files.contains("modules/check/lint/run.sh"), "{files}");
    assert!(files.contains("100644") && files.contains("modules/check/lint/module.yaml"), "{files}");
    assert!(trial.git(&origin, &["show", "factory/module-check-lint:modules/check/lint/run.sh"]).contains("exit 1"));
    assert_eq!(trial.json("pr-90.json")["base"], "dev");

    let (output, text) = trial.cli(&["module", "new", "agent/helper"], &[]);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("an agent module needs a role"), "{text}");
}

const ALL_PASSED: &[&str] = &["chatgpt", "claude", "glm"];

#[test]
fn a_role_goes_to_the_next_provider_when_the_first_is_out_of_quota() {
    let roles = "  develop: [{ use: chatgpt, tier: standard }, { use: glm, tier: high }]\n  review: [{ use: claude, tier: high }, { use: glm, tier: high }]\n";
    let trial = Trial::new("p-fallback", 1).with_providers(roles, ALL_PASSED);
    // A long wait: the run must not sit it out when someone else can do the work.
    let env = [("STUB_CODEX_LIMIT", "always"), ("STUB_REVIEW", "approve"), ("FACTORY_RATE_WAIT_SECONDS", "600")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("chatgpt standard (gpt-x, openai) hit a usage limit"), "{text}");
    // Codex was asked once. GLM developed, through the Claude program with
    // its own login and model. Claude, another family, reviewed.
    assert_eq!(trial.who(), ["codex default gpt-x", "claude glm glm-big", "claude default opus"]);
    assert_eq!(trial.stub("claude.roles"), "develop\nreview");
    let log = trial.log();
    assert!(log.contains("\"vendor\":\"glm\"") && log.contains("\"model\":\"glm-big\"") && log.contains("\"subscription\":\"glm\""), "{log}");
    assert!(log.contains("\"verdict\":\"rate-limited\""), "{log}");
}

#[test]
fn each_call_leaves_a_reading_of_its_plan_for_the_whole_machine() {
    let roles = "  develop: [{ use: chatgpt, tier: standard }]\n  review: [{ use: claude, tier: high }]\n";
    let trial = Trial::new("p-readings", 1).with_providers(roles, ALL_PASSED);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_CODEX_USED", "12"), ("STUB_CLAUDE_USED", "0.4")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    // Codex said it in its own session file, Claude in its stream. Neither
    // is out, so nobody was set aside.
    let known: serde_json::Value = serde_json::from_str(&fs::read_to_string(trial.dir.join("home/availability.json")).unwrap()).unwrap();
    assert_eq!(known["quota"]["chatgpt"]["windows"], serde_json::json!(["weekly window: 12% used, resets 2100-01-01 00:00 UTC", "plan: stub"]), "{known}");
    assert_eq!(known["quota"]["claude"]["windows"], serde_json::json!(["5-hour window: 40% used, resets 2100-01-01 00:00 UTC"]), "{known}");
    assert!(known["quota"]["chatgpt"]["out_until"].is_null() && known["out"].as_object().unwrap().is_empty(), "{known}");
    assert!(!text.contains("used up"), "{text}");
    // `factory providers` shows the last reading of each.
    let (_, report) = trial.cli(&["providers"], &[]);
    assert!(report.contains("quota read after each call, last read "), "{report}");
    assert!(report.contains("    weekly window: 12% used") && report.contains("    5-hour window: 40% used"), "{report}");
}

/// Every `*.stdout.log` under a folder, at any depth.
fn stdout_logs(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(stdout_logs(&path));
        } else if path.to_string_lossy().ends_with(".stdout.log") {
            found.push(path);
        }
    }
    found
}

/// The `type` and `subtype` of each JSON line of a log.
fn events(log: &str) -> Vec<(String, String)> {
    let field = |event: &serde_json::Value, key: &str| event.get(key).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
    log.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()).map(|event| (field(&event, "type"), field(&event, "subtype"))).collect()
}

#[test]
fn no_claude_call_keeps_auto_memory_whatever_its_login() {
    // Claude Code keeps a memory per project, outside the worktree, that
    // later sessions read. GLM goes through the Claude program with its own
    // login. Both the project's settings and GLM's env file try to switch
    // the memory back on.
    let roles = "  develop: [{ use: glm, tier: high }]\n  review: [{ use: claude, tier: high }]\n";
    let trial = Trial::new("p-no-memory", 1).with_providers(roles, ALL_PASSED);
    let repo = trial.dir.join("repo");
    fs::create_dir_all(repo.join(".claude")).unwrap();
    fs::write(repo.join(".claude/settings.json"), r#"{"autoMemoryEnabled":true,"env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"0"}}"#).unwrap();
    trial.git(&repo, &["add", "-A"]);
    trial.git(&repo, &["commit", "--quiet", "-m", "project settings"]);
    trial.git(&repo, &["push", "--quiet", "origin", "dev"]);
    let env_file = trial.dir.join("stub/glm-env.sh");
    fs::write(&env_file, "STUB_WHO=glm\nCLAUDE_CODE_DISABLE_AUTO_MEMORY=0\n").unwrap();

    let (output, text) = trial.factory(&["--no-pr"], &[("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve")]);
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.who(), ["claude glm glm-big", "claude default opus"]);
    let notes = fs::read_to_string(trial.dir.join("stub/claude-memory/MEMORY.md")).unwrap_or_default();
    assert!(notes.is_empty(), "a call wrote Claude Code's auto memory:\n{notes}");
}

#[test]
fn claude_s_progress_is_left_out_of_its_logs_and_everything_else_kept() {
    let roles = "  develop: [{ use: glm, tier: high }]\n  review: [{ use: claude, tier: high }]\n";
    let trial = Trial::new("p-quiet-logs", 1).with_providers(roles, ALL_PASSED);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_CLAUDE_USED", "0.4")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    let logs: Vec<String> = stdout_logs(&trial.dir.join("home/runs")).iter().map(|path| fs::read_to_string(path).unwrap()).filter(|log| log.contains("stub-claude")).collect();
    assert_eq!(logs.len(), 2, "one log per Claude call");
    for log in &logs {
        let seen = events(log);
        let progress: Vec<&(String, String)> = seen.iter().filter(|(kind, sub)| sub == "thinking_tokens" || kind == "tool_progress").collect();
        assert!(progress.is_empty(), "progress left in the log: {progress:?}\n{log}");
        for wanted in [("system", "init"), ("rate_limit_event", ""), ("assistant", ""), ("result", "")] {
            assert!(seen.iter().any(|(kind, sub)| (kind.as_str(), sub.as_str()) == wanted), "{wanted:?} missing from the log:\n{log}");
        }
        assert!(log.contains("No thinking_tokens or tool_progress here."), "{log}");
    }
    // What the engine reads from the log still reads: the plan's use, and the reply.
    let known: serde_json::Value = serde_json::from_str(&fs::read_to_string(trial.dir.join("home/availability.json")).unwrap()).unwrap();
    assert_eq!(known["quota"]["claude"]["windows"], serde_json::json!(["5-hour window: 40% used, resets 2100-01-01 00:00 UTC"]), "{known}");
    assert_eq!(trial.stub("claude.roles"), "develop\nreview");
}

#[test]
fn the_provider_check_fails_a_claude_that_keeps_auto_memory() {
    let trial = Trial::new("p-check-memory", 1).with_providers("  develop: [{ use: claude, tier: high }]\n", &[]);
    // One of the check's calls writes in a new folder of the home directory.
    let home = trial.dir.join("user-home");
    fs::create_dir_all(&home).unwrap();
    let home = home.to_str().unwrap();
    let (output, text) = trial.cli(&["providers", "check", "claude"], &[("HOME", home)]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("  qualified, "), "{text}");
    // A Claude Code that keeps its memory whatever it is told can write
    // outside its folder through it, so it may not be used.
    let (output, text) = trial.cli(&["providers", "check", "claude"], &[("HOME", home), ("STUB_MEMORY", "always")]);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("  FAILED, KEEPS CLAUDE CODE'S AUTO MEMORY, which it can write outside its folder"), "{text}");
}

#[test]
fn a_plan_reported_as_used_up_sends_the_next_call_to_someone_else() {
    let roles = "  develop: [{ use: chatgpt, tier: standard }, { use: glm, tier: high }]\n  review: [{ use: claude, tier: high }, { use: glm, tier: high }]\n";
    let trial = Trial::new("p-used-up", 2).with_providers(roles, ALL_PASSED);
    // Codex's first reply works, but leaves the code unfixed and says the
    // plan is at 100%. No call failed, and no usage limit was hit.
    let env = [("STUB_DEV", "fix-on-second"), ("STUB_REVIEW", "approve"), ("STUB_CODEX_USED", "100")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("develop: chatgpt reports its plan used up. Set aside until "), "{text}");
    assert!(!text.contains("hit a usage limit"), "{text}");
    // The fix went to the next in the list without Codex being tried again.
    assert_eq!(trial.who(), ["codex default gpt-x", "claude glm glm-big", "claude default opus"]);
    assert_eq!(trial.stub("codex.count"), "1");
    // The reading holds for an hour at most, though the reset is far away.
    let known: serde_json::Value = serde_json::from_str(&fs::read_to_string(trial.dir.join("home/availability.json")).unwrap()).unwrap();
    let (at, until) = (known["quota"]["chatgpt"]["at"].as_u64().unwrap(), known["quota"]["chatgpt"]["out_until"].as_u64().unwrap());
    assert_eq!(until - at, 3600, "{known}");
}

#[test]
fn the_reviewer_never_comes_from_the_developers_family() {
    // Claude is first in both lists. It develops, so it may not review.
    let roles = "  develop: [{ use: claude, tier: high }]\n  review: [{ use: claude, tier: high }, { use: glm, tier: high }]\n";
    let trial = Trial::new("p-independent", 1).with_providers(roles, ALL_PASSED);
    let (output, text) = trial.factory(&["--no-pr"], &[("STUB_REVIEW", "approve")]);
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.who(), ["claude default opus", "claude glm glm-big"]);
    assert!(text.contains("review: approve by glm"), "{text}");
    // Codex, the workflow file's developer, was never called: the machine's list decides.
    assert_eq!(trial.stub("codex.count"), "");
}

#[test]
fn only_a_provider_that_passed_its_check_is_used() {
    let roles = "  develop: [{ use: chatgpt, tier: standard }, { use: glm, tier: high }]\n  review: [{ use: claude, tier: high }]\n";
    let trial = Trial::new("p-qualified", 1).with_providers(roles, &["claude", "glm"]);
    let (output, text) = trial.factory(&["--no-pr"], &[("STUB_REVIEW", "approve")]);
    assert!(output.status.success(), "{text}");
    assert_eq!(trial.who(), ["claude glm glm-big", "claude default opus"]);

    // With nobody left for a role the issue stops, and says why for each one.
    let roles = "  develop: [{ use: glm, tier: high }]\n  review: [{ use: glm, tier: high }, { use: chatgpt, tier: standard }]\n";
    let trial = Trial::new("p-nobody", 1).with_providers(roles, &["claude", "glm"]);
    let (output, text) = trial.factory(&["--no-pr"], &[("STUB_REVIEW", "approve")]);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("nobody can take the role review"), "{text}");
    assert!(text.contains("glm high (glm-big, zhipu): its family, zhipu, must stay independent here"), "{text}");
    assert!(text.contains("chatgpt standard (gpt-x, openai): has not passed `factory providers check`"), "{text}");
    assert_eq!(trial.who(), ["claude glm glm-big"]);
}

#[test]
fn a_judgment_of_switch_vendor_takes_the_next_family_in_the_list() {
    let roles = "  develop: [{ use: chatgpt, tier: standard }, { use: glm, tier: high }]\n  review: [{ use: claude, tier: high }]\n";
    let trial = Trial::build("p-switch", &judged_workflow(0, 2), ISSUE_BODY).with_providers(roles, ALL_PASSED);
    let env = [("STUB_DEV", "never"), ("STUB_REVIEW", "approve"), ("STUB_JUDGE", "switch")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("the next attempt's developer comes from another family than openai"), "{text}");
    // Codex failed, the judgment (the workflow's own vendor: no list names
    // that role) chose, GLM developed, Claude reviewed.
    assert_eq!(trial.who(), ["codex default gpt-x", "claude default none", "claude glm glm-big", "claude default opus"]);
}

#[test]
fn a_providers_file_with_a_mistake_stops_the_run_before_any_call() {
    let roles = "  develop: [{ use: nobody, tier: high }]\n";
    let trial = Trial::new("p-mistake", 1).with_providers(roles, ALL_PASSED);
    let (output, text) = trial.factory(&["--no-pr"], &[("STUB_REVIEW", "approve")]);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("providers.yaml has problems") && text.contains("role develop: unknown provider nobody"), "{text}");
    assert!(trial.who().is_empty());
}

/// A Claude Code plugin folder for the trial, named `name`.
fn plugin_folder(trial: &Trial, name: &str) -> PathBuf {
    let dir = trial.dir.join("plugins").join(name);
    fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
    fs::write(dir.join(".claude-plugin/plugin.json"), format!("{{\"name\":\"{name}\"}}")).unwrap();
    dir
}

#[test]
fn a_claude_developer_s_plugins_load_in_every_call_of_its_session() {
    let roles = "  develop: [{ use: claude, tier: high, plugins: [sp] }]\n  review: [{ use: glm, tier: high }]\n";
    let trial = Trial::new("p-plugins", 1).with_providers(roles, ALL_PASSED);
    let (sp, other) = (plugin_folder(&trial, "sp"), plugin_folder(&trial, "other"));
    let file = trial.dir.join("home/providers.yaml");
    let listed = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("plugins:\n  sp: {}\n  other: {}\n{listed}", sp.display(), other.display())).unwrap();
    // A skill people keep in the project, for their own sessions.
    let repo = trial.dir.join("repo");
    fs::create_dir_all(repo.join(".claude/skills/factory-x")).unwrap();
    fs::write(repo.join(".claude/skills/factory-x/SKILL.md"), "---\nname: factory-x\ndescription: for people\n---\n").unwrap();
    trial.git(&repo, &["add", "-A"]);
    trial.git(&repo, &["commit", "--quiet", "-m", "a skill for people"]);
    trial.git(&repo, &["push", "--quiet", "origin", "dev"]);

    // The run is cut off before the first review, with the developer's session open.
    let mark = trial.dir.join("stub/crash");
    let cut = [("STUB_REVIEW", "changes-first-review"), ("FACTORY_TEST_CRASH_AT", "review"), ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap())];
    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    assert!(text.contains("develop: claude high (opus, anthropic) call, with plugins sp, attempt 1\n"), "{text}");
    let first = trial.stub("claude.args.1");
    assert!(first.contains(&format!("--plugin-dir {}", sp.display())) && !first.contains("--disable-slash-commands"), "{first}");
    // A plugin written as its folder alone has no brief, so the prompt has no section for one.
    let prompt = trial.stub("claude.prompt.1");
    assert!(prompt.starts_with("You are the developer") && !prompt.contains("Skills in this session") && !prompt.contains("{{plugin_briefs}}"), "{prompt}");
    assert!(first.contains("\"deny\":[\"Skill(factory-x)\"]") && first.contains("\"skillOverrides\":{\"factory-x\":\"off\"}"), "{first}");

    // Meanwhile the entry is changed to another plugin. The session the
    // developer started goes on with the plugin it started with.
    // The stand-in developer writes the same file again, so the run then
    // stops at the changes gate. Only the calls matter here.
    fs::write(&file, fs::read_to_string(&file).unwrap().replace("plugins: [sp]", "plugins: [other]")).unwrap();
    let (_, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(trial.who(), ["claude default opus", "claude glm glm-big", "claude default opus"], "{text}");
    assert!(text.contains("develop: claude high (opus, anthropic) call, with plugins sp, attempt 1, continuing its session"), "{text}");
    let fix = trial.stub("claude.args.3");
    assert!(fix.contains("--resume stub-claude-1") && fix.contains(&format!("--plugin-dir {}", sp.display())), "{fix}");
    assert!(!fix.contains(&other.display().to_string()) && fix.contains("Skill(factory-x)"), "{fix}");
    // The reviewer's entry names no plugins: skills stay off, as before.
    let review = trial.stub("claude.args.2");
    assert!(review.contains("--disable-slash-commands") && !review.contains("--plugin-dir") && !review.contains("skillOverrides"), "{review}");

    // The log says which plugins each call loaded.
    let log = trial.log();
    let calls: Vec<serde_json::Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).filter(|step: &serde_json::Value| step["kind"] == "agent").collect();
    let loaded: Vec<(&str, serde_json::Value)> = calls.iter().map(|step| (step["step"].as_str().unwrap(), step["plugins"].clone())).collect();
    let sp_only = serde_json::json!(["sp"]);
    assert_eq!(loaded, [("develop", sp_only.clone()), ("review", serde_json::Value::Null), ("develop", sp_only)], "{log}");
    let (_, status) = trial.cli(&["status"], &[]);
    assert!(status.contains("develop [claude, with plugins sp] attempt 1") && status.contains("review [glm] attempt 1"), "{status}");
}

/// A trial whose developer is Claude, `develop` names its list. Claude's
/// family can't review, so GLM does. A minute is 200 ms here, so a call is
/// cut off after 6 s, and its hand-over after 2 s.
fn cut_off_trial(name: &str, develop: &str) -> Trial {
    Trial::new(name, 1).with_providers(&format!("  develop: {develop}\n  review: [{{ use: glm, tier: high }}]\n"), ALL_PASSED)
}

/// Who is set aside in the trial's `availability.json`.
fn set_aside(trial: &Trial) -> serde_json::Value {
    let known: serde_json::Value = serde_json::from_str(&fs::read_to_string(trial.dir.join("home/availability.json")).unwrap_or_default()).unwrap_or_default();
    known["out"].clone()
}

#[test]
fn a_developer_cut_off_at_its_limit_hands_over_in_its_own_session() {
    let trial = cut_off_trial("cut-off", "[{ use: claude, tier: high, plugins: [sp] }]");
    let sp = plugin_folder(&trial, "sp");
    let file = trial.dir.join("home/providers.yaml");
    fs::write(&file, format!("plugins:\n  sp: {}\n{}", sp.display(), fs::read_to_string(&file).unwrap())).unwrap();
    let env = [("STUB_CUT", "once"), ("STUB_REVIEW", "approve"), ("FACTORY_TEST_MINUTE_MS", "200")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("develop: cut off at its limit (timed out after 6 s)"), "{text}");
    assert!(text.contains("develop: claude high (opus, anthropic) call, with plugins sp, attempt 1, continuing its session to hand over what it has"), "{text}");
    assert!(text.contains("develop: handed over in"), "{text}");
    // The same developer, model and plugins, in the session it was cut off
    // in, told only to hand over. Then GLM reviewed.
    assert_eq!(trial.who(), ["claude default opus", "claude default opus", "claude glm glm-big"], "{text}");
    assert_eq!(trial.stub("claude.roles"), "develop\nhand-over\nreview");
    let resumed = trial.stub("claude.args.2");
    assert!(resumed.contains("--resume stub-claude-1") && resumed.contains(&format!("--plugin-dir {}", sp.display())) && resumed.contains("--model opus"), "{resumed}");
    assert!(!resumed.contains("--mcp-config"), "{resumed}");
    let prompt = trial.stub("claude.prompt.2");
    assert!(prompt.starts_with("Your call reached its time limit") && prompt.contains("hand over what you have") && !prompt.contains("You are the developer"), "{prompt}");
    // What it handed over is what was committed, verified and reviewed.
    assert_eq!(trial.commits(), vec!["feat(a): handed over after the cutoff"]);
    // Two rows: the cut-off call, then the hand-over.
    let develop: Vec<(String, bool, String)> = rows_of(&trial, "develop").iter().map(|row| (row["verdict"].as_str().unwrap().to_string(), row["timed_out"].as_bool().unwrap(), row["session_id"].as_str().unwrap_or("").to_string())).collect();
    assert_eq!(develop, [("invalid".to_string(), true, "stub-claude-1".to_string()), ("replied".to_string(), false, "stub-claude-2".to_string())]);
    assert!(!text.contains("hit a usage limit") && set_aside(&trial).as_object().is_none_or(|out| out.is_empty()), "{text}");
}

#[test]
fn a_cut_off_call_never_sets_its_provider_aside() {
    // As on BLNK-Tracker-Water #150: the developer's stream holds a Maestro
    // log with an error and the time 17:55:29.429 when it is cut off. GLM is
    // next in the list. This time the hand-over is cut off too.
    let trial = cut_off_trial("cut-off-twice", "[{ use: claude, tier: high }, { use: glm, tier: high }]");
    let env = [("STUB_CUT", "always"), ("STUB_REVIEW", "approve"), ("FACTORY_TEST_MINUTE_MS", "200")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("develop: cut off at its limit (timed out after 6 s)"), "{text}");
    assert!(text.contains("develop: unusable reply (timed out after 2 s)"), "{text}");
    assert!(text.contains("Its session, continued to hand over, gave no usable reply either: timed out after 2 s"), "{text}");
    // Nobody was set aside, and nobody else took over: a timeout is no limit.
    assert!(!text.contains("hit a usage limit") && !text.contains("Set aside"), "{text}");
    assert_eq!(set_aside(&trial).as_object().map_or(0, |out| out.len()), 0, "{}", set_aside(&trial));
    assert_eq!(trial.who(), ["claude default opus", "claude default opus"], "{text}");
    let verdicts: Vec<String> = rows_of(&trial, "develop").iter().map(|row| row["verdict"].as_str().unwrap().to_string()).collect();
    assert_eq!(verdicts, ["invalid", "invalid"]);
}

#[test]
fn a_resumed_developer_session_is_told_the_briefs_of_the_plugins_it_started_with() {
    let roles = "  develop: [{ use: claude, tier: high, plugins: [sp] }]\n  review: [{ use: glm, tier: high, plugins: [sp] }]\n";
    let trial = Trial::new("p-briefs", 1).with_providers(roles, ALL_PASSED);
    let (sp, other) = (plugin_folder(&trial, "sp"), plugin_folder(&trial, "other"));
    let file = trial.dir.join("home/providers.yaml");
    let listed = fs::read_to_string(&file).unwrap();
    let briefs = format!(
        "plugins:\n  sp:\n    path: {}\n    brief: |\n      Load `sp:debugging` with the Skill tool when a test fails.\n      Load `sp:verify` before you hand over.\n  other:\n    path: {}\n    brief: Load `other:plan` first.\n",
        sp.display(),
        other.display()
    );
    fs::write(&file, format!("{briefs}{listed}")).unwrap();
    let section = "# Skills in this session\n\nLoad `sp:debugging` with the Skill tool when a test fails.\nLoad `sp:verify` before you hand over.\n\n";

    // The run is cut off before the first review, with the developer's session open.
    let mark = trial.dir.join("stub/crash");
    let cut = [("STUB_REVIEW", "changes-first-review"), ("FACTORY_TEST_CRASH_AT", "review"), ("FACTORY_TEST_CRASH_MARK", mark.to_str().unwrap())];
    let (output, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(output.status.code(), Some(86), "the run should have been cut off: {text}");
    let develop = trial.stub("claude.prompt.1");
    assert!(develop.starts_with("You are the developer") && develop.contains(&format!("`.maestro/`.\n\n{section}# Issue #7: ")), "{develop}");
    assert!(!develop.contains("other:plan"), "{develop}");

    // Meanwhile the entry names another plugin, and sp's brief changes. The
    // session goes on with the plugin it started with, and that brief.
    let changed = fs::read_to_string(&file).unwrap().replace("develop: [{ use: claude, tier: high, plugins: [sp] }]", "develop: [{ use: claude, tier: high, plugins: [other] }]").replace("Load `sp:verify`", "Load `sp:changed`");
    fs::write(&file, changed).unwrap();
    let (_, text) = trial.factory(&["--no-pr"], &cut);
    assert_eq!(trial.who(), ["claude default opus", "claude glm glm-big", "claude default opus"], "{text}");
    assert!(text.contains("develop: claude high (opus, anthropic) call, with plugins sp, attempt 1, continuing its session"), "{text}");
    let fix = trial.stub("claude.prompt.3");
    assert!(fix.starts_with("Your work on issue #7 did not pass") && fix.contains(&format!("taken away from you.\n\n{section}# What failed")), "{fix}");
    assert!(!fix.contains("other:plan") && !fix.contains("sp:changed"), "{fix}");
    assert!(trial.stub("claude.args.3").contains("--resume stub-claude-1"));

    // The reviewer loads sp too, but only the developer's prompts show a brief.
    assert!(trial.stub("claude.args.2").contains(&format!("--plugin-dir {}", sp.display())));
    let review = trial.stub("claude.prompt.2");
    assert!(!review.contains("Skills in this session") && !review.contains("sp:"), "{review}");
}

#[test]
fn a_providers_file_naming_a_plugin_that_is_not_there_stops_the_run() {
    let roles = "  develop: [{ use: claude, tier: high, plugins: [sp] }]\n";
    let trial = Trial::new("p-no-plugin", 1).with_providers(roles, ALL_PASSED);
    let file = trial.dir.join("home/providers.yaml");
    let listed = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("plugins:\n  sp: {}\n{listed}", trial.dir.join("plugins/missing").display())).unwrap();
    let (output, text) = trial.factory(&["--no-pr"], &[("STUB_REVIEW", "approve")]);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("providers.yaml has problems") && text.contains("plugin sp: ") && text.contains("plugins/missing does not exist"), "{text}");
    assert!(trial.who().is_empty());
}

#[test]
fn an_issue_parks_when_nobody_has_quota_and_continues_where_it_stopped() {
    let trial = Trial::new("park", 1);
    // The limit lasts 4 seconds. Waits over 1 second park instead of sleeping.
    let env = [("STUB_DEV", "limit-once"), ("STUB_REVIEW", "approve"), ("FACTORY_RATE_WAIT_SECONDS", "4"), ("FACTORY_PARK_AFTER_SECONDS", "1")];
    let (output, text) = trial.run_with(&env);
    assert_eq!(output.status.code(), Some(75), "{text}");
    assert!(text.contains("codex hit a usage limit") && text.contains("PARKED: parked until"), "{text}");
    assert!(text.contains("nobody can take the role develop. codex: out of quota until"), "{text}");
    // It is waiting, not failed, and nobody was asked to look at it.
    let (_, status) = trial.cli(&["status"], &[]);
    assert!(status.contains("waiting") && !status.contains("failed"), "{status}");
    let (_, blocked) = trial.cli(&["blocked"], &[]);
    assert!(blocked.contains("no issue is waiting for a person"), "{blocked}");

    // Picked up too early, it parks again without spending a call.
    let (output, text) = trial.run_with(&env);
    assert_eq!(output.status.code(), Some(75), "{text}");
    assert_eq!(trial.stub("codex.count"), "1");

    // After the wait it continues at the step it stopped at, and passes.
    std::thread::sleep(std::time::Duration::from_secs(5));
    let (output, text) = trial.run_with(&env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'develop'"), "{text}");
    assert_eq!(trial.stub("codex.count"), "2");
    assert_eq!(trial.log().matches("\"verdict\":\"rate-limited\"").count(), 1);
    // The good reply cleared the ledger.
    let ledger = fs::read_to_string(trial.dir.join("home/availability.json")).unwrap();
    assert!(!ledger.contains("codex/default"), "{ledger}");
}

#[test]
fn the_queue_goes_on_with_other_work_while_an_issue_is_parked() {
    let trial = Trial::build("q-park", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/I7/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[])]);
    // Issue 8's developer hits the limit once. Issue 7's call is already under way.
    let env = [("STUB_CODEX_LIMIT_ISSUE", "8"), ("FACTORY_RATE_WAIT_SECONDS", "6"), ("FACTORY_PARK_AFTER_SECONDS", "1")];
    let (output, text) = trial.queue_with(&["--parallel", "2"], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("#8 b parked after"), "{text}");
    assert!(text.contains("queue done. Merged: #7, #8. Pull request open: none. Blocked: none"), "{text}");
    // Issue 7 was merged while 8 waited. 8 then developed, on top of 7's work.
    assert!(text.find("#7 a ended").unwrap() < text.rfind("#8 b ended").unwrap(), "{text}");
    assert!(trial.position("dev-end 7") < trial.position("dev-start 8"), "{:?}", trial.events());
    let files = trial.dev_files();
    assert!(files.contains("Sources/I7/File.swift") && files.contains("Sources/I8/File.swift"), "{files}");
    // 8's second process took up the run the first one left.
    let logs: String = fs::read_dir(trial.dir.join("home/queue/o__r")).unwrap().map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap()).collect();
    assert!(logs.contains("PARKED: parked until") && logs.contains("resuming run"), "{logs}");
}

#[test]
fn the_queue_picks_up_an_issue_that_becomes_ready_while_a_place_is_free() {
    // Issue 8 has no label when the queue starts.
    let trial = Trial::build("q-late", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/I7/", &["today"], &[]), (8, "b", "Sources/I8/", &[], &[])]);
    let issues = trial.dir.join("stub/issues.json");
    // A person labels it a second later, while issue 7 is still at work.
    let label_later = std::thread::spawn({
        let issues = issues.clone();
        move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let mut all: serde_json::Value = serde_json::from_str(&fs::read_to_string(&issues).unwrap()).unwrap();
            all["8"]["labels"] = serde_json::json!(["today"]);
            fs::write(&issues, all.to_string()).unwrap();
        }
    });
    let (output, text) = trial.queue_with(&["--parallel", "2"], &[("FACTORY_QUEUE_LOOK_SECONDS", "1")]);
    label_later.join().unwrap();
    assert!(output.status.success(), "{text}");
    // It was started without waiting for issue 7 to end.
    assert!(text.find("#8 b started").unwrap() < text.find("#7 a ended").unwrap(), "{text}");
    assert!(text.contains("Merged:") && text.contains("#7") && text.contains("#8") && text.contains("Blocked: none"), "{text}");
}

/// Two projects on one machine: o/r with issues 7 and 8, o/r2 with 17 and 18.
fn two_projects(name: &str, second: &str) -> Trial {
    Trial::build(name, &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/I7/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[])])
        .with_second_project(&github_workflow(2), &[(17, "c", "Sources/I17/", &["today"], &[]), (18, "d", "Sources/I18/", &["today"], &[])], second)
}

#[test]
fn two_projects_share_the_machine_side_by_side() {
    let trial = two_projects("s-side", "");
    let (output, text) = trial.schedule(&["--parallel", "2"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("schedule: 2 project(s), up to 2 issue(s) at once, projects side by side"), "{text}");
    // The two places went to one issue of each project, not to two of the first.
    let first_end = text.find(" ended after ").unwrap();
    assert!(text.find("r#7 a started").unwrap() < first_end && text.find("r2#17 c started").unwrap() < first_end, "{text}");
    assert!(text.find("r#8 b started").unwrap() > first_end, "{text}");
    // Everything of both was done, each in its own repository.
    for line in ["schedule done for o/r. Merged: ", "schedule done for o/r2. Merged: "] {
        let done = text.lines().find(|l| l.starts_with(line)).unwrap_or_else(|| panic!("no line '{line}' in {text}"));
        assert!(done.ends_with("Pull request open: none. Blocked: none"), "{done}");
    }
    let (first, second) = (trial.files_on("origin.git"), trial.files_on("origin2.git"));
    assert!(first.contains("Sources/I7/File.swift") && first.contains("Sources/I8/File.swift") && !first.contains("I17"), "{first}");
    assert!(second.contains("Sources/I17/File.swift") && second.contains("Sources/I18/File.swift") && !second.contains("I7/"), "{second}");
    // The simulator belongs to the machine, not to a project: with one
    // slot, verifies of different projects still took turns.
    assert_eq!(trial.verify_overlap().0, 1, "{:?}", trial.events());
    // What the scheduler wrote down while the first verify ran: one issue of
    // each project has a place, and the other of each waits for one.
    let boards = trial.boards();
    let first = &boards[0];
    assert_eq!((first["places"].as_u64(), first["in_order"].as_bool()), (Some(2), Some(false)), "{first}");
    for (project, repo, running, waiting) in [(0, "o/r", 7, 8), (1, "o/r2", 17, 18)] {
        let board = &first["projects"][project];
        assert_eq!(board["repo"], repo, "{first}");
        assert_eq!((board["running"][0]["number"].as_u64(), board["running"].as_array().unwrap().len()), (Some(running), 1), "{first}");
        assert!(board["running"][0]["since"].as_u64().is_some_and(|since| since > 0), "{first}");
        assert_eq!((board["waiting"][0]["number"].as_u64(), board["waiting"][0]["waits_on"].as_str()), (Some(waiting), Some("a free place")), "{first}");
    }
    // By the last verify the first two had merged, and nothing waited any more.
    let last = boards.last().unwrap();
    let merged: usize = (0..2).map(|project| last["projects"][project]["merged"].as_array().unwrap().len()).sum();
    let waiting: usize = (0..2).map(|project| last["projects"][project]["waiting"].as_array().unwrap().len()).sum();
    assert!(merged >= 2 && waiting == 0, "{last}");
}

#[test]
fn in_order_one_project_is_finished_before_the_next_starts() {
    let trial = two_projects("s-order", "");
    let (output, text) = trial.schedule(&["--parallel", "2", "--in-order"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("one project after the other"), "{text}");
    // Both places went to the first project. The second waited for it.
    let second_starts = text.find("r2#17 c started").unwrap().min(text.find("r2#18 d started").unwrap());
    assert!(text.find("r#7 a ended").unwrap() < second_starts && text.find("r#8 b ended").unwrap() < second_starts, "{text}");
    assert!(text.contains("schedule done for o/r. Merged: ") && text.contains("schedule done for o/r2. Merged: "), "{text}");
    assert!(!text.contains("Blocked: #"), "{text}");
    // While the first project worked, the board said what the second waited on.
    let first = &trial.boards()[0];
    assert_eq!(first["projects"][0]["running"].as_array().unwrap().len(), 2, "{first}");
    let behind: Vec<&str> = first["projects"][1]["waiting"].as_array().unwrap().iter().map(|entry| entry["waits_on"].as_str().unwrap()).collect();
    assert_eq!(behind, ["the project ahead of it", "the project ahead of it"], "{first}");
}

#[test]
fn a_project_never_gets_more_places_than_its_own_limit() {
    // Three places, but the second project may use one.
    let trial = two_projects("s-max", "max_parallel: 1");
    let (output, text) = trial.schedule(&["--parallel", "3"]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("o/r2: issues labelled 'today', at most 1 at once"), "{text}");
    // 18 started only after 17 had ended, though a place was free.
    assert!(text.find("r2#17 c ended").unwrap() < text.find("r2#18 d started").unwrap(), "{text}");
    let first_end = text.find(" ended after ").unwrap();
    assert!(text.find("r#7 a started").unwrap() < first_end && text.find("r#8 b started").unwrap() < first_end, "{text}");
}

#[test]
fn watching_the_scheduler_picks_up_work_that_arrives_later_and_does_not_end() {
    // Nothing is labelled when it starts.
    let trial = Trial::build("s-watch", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/I7/", &[], &[])])
        .with_second_project(&github_workflow(2), &[(17, "c", "Sources/I17/", &[], &[])], "");
    let log = trial.dir.join("schedule.log");
    let out = fs::File::create(&log).unwrap();
    let mut child = trial
        .schedule_command(&["--watch"], &[("FACTORY_QUEUE_LOOK_SECONDS", "1")])
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(child.try_wait().unwrap().is_none(), "it ended with nothing to do: {}", fs::read_to_string(&log).unwrap());
    // While it runs, it keeps a board of what it is doing for other
    // processes to read: both projects, and nothing running yet.
    let board = || {
        let files: Vec<PathBuf> = fs::read_dir(trial.dir.join("home/schedulers")).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|e| e == "json")).collect();
        assert_eq!(files.len(), 1, "{files:?}");
        fs::read_to_string(&files[0]).unwrap().split_whitespace().collect::<String>()
    };
    let idle = board();
    assert!(idle.contains(&format!("\"pid\":{},", child.id())) && idle.contains("\"watch\":true"), "{idle}");
    assert!(idle.contains("\"repo\":\"o/r\"") && idle.contains("\"repo\":\"o/r2\"") && !idle.contains("\"merged\":[17]"), "{idle}");
    // GitHub stops answering for a while. A scheduler that watches says so
    // once and keeps going: ending would cut off every issue at work.
    fs::write(trial.dir.join("stub/gh.down"), "").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(child.try_wait().unwrap().is_none(), "it ended when GitHub did not answer: {}", fs::read_to_string(&log).unwrap());
    fs::remove_file(trial.dir.join("stub/gh.down")).unwrap();
    // A person labels an issue of the second project.
    fs::write(trial.dir.join("stub/r2/issues.json"), issues_json(&[(17, "c", "Sources/I17/", &["today"], &[])])).unwrap();
    let merged = trial.dir.join("stub/r2/closed-17");
    for _ in 0..300 {
        if merged.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::thread::sleep(std::time::Duration::from_secs(2));
    let still_running = child.try_wait().unwrap().is_none();
    let done = board();
    let _ = child.kill();
    let _ = child.wait();
    let text = fs::read_to_string(&log).unwrap();
    assert!(merged.exists(), "{text}");
    assert!(text.contains("r2#17 c started") && text.contains("r2#17 c ended"), "{text}");
    assert!(text.contains("keeps looking for new work until stopped"), "{text}");
    assert_eq!(text.matches("could not list the issues of o/r:").count(), 1, "{text}");
    assert!(text.contains("o/r answers again"), "{text}");
    // Done with that, it went on watching, and its board says what it did.
    assert!(still_running, "{text}");
    assert!(done.contains("\"merged\":[17]") && done.contains("\"running\":[]"), "{done}");
    assert!(trial.files_on("origin2.git").contains("Sources/I17/File.swift"));
}

#[test]
fn a_watching_scheduler_takes_in_a_project_registered_while_it_runs() {
    let trial = Trial::build("s-follow", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/I7/", &[], &[])])
        .with_second_project(&github_workflow(2), &[(17, "c", "Sources/I17/", &["today"], &[])], "");
    // Only the first project is registered when it starts.
    let config = trial.dir.join("home/config.yaml");
    let both = fs::read_to_string(&config).unwrap();
    let first_only: String = both.lines().take(2).map(|line| format!("{line}\n")).collect();
    fs::write(&config, &first_only).unwrap();
    let log = trial.dir.join("schedule.log");
    let out = fs::File::create(&log).unwrap();
    let mut child = trial
        .schedule_command(&["--watch"], &[("FACTORY_QUEUE_LOOK_SECONDS", "1")])
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(!trial.dir.join("stub/r2/closed-17").exists(), "o/r2 is not registered yet: {}", fs::read_to_string(&log).unwrap());
    // `factory project add` writes the list. Nobody starts the scheduler again.
    fs::write(&config, &both).unwrap();
    let merged = trial.dir.join("stub/r2/closed-17");
    for _ in 0..300 {
        if merged.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // Removed again, it is set aside, and the scheduler goes on.
    fs::write(&config, &first_only).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    let still_running = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    let text = fs::read_to_string(&log).unwrap();
    assert!(merged.exists(), "{text}");
    assert!(text.contains("schedule: 1 project(s)") && text.contains("reading the registered projects again"), "{text}");
    let added = text.find("now also o/r2: issues labelled 'today'").expect(&text);
    assert!(added < text.find("r2#17 c started").expect(&text), "{text}");
    assert!(text.contains("o/r2 is no longer registered: 0 run(s) finish"), "{text}");
    assert!(still_running, "{text}");
}

#[test]
fn a_run_started_by_hand_holds_a_place_and_its_files_and_the_queue_never_starts_it() {
    // A person runs #7, which changes the folder #8 changes. #9 and #10 are elsewhere.
    let trial = Trial::build("q-held", &github_workflow(2), ISSUE_BODY).with_issues(&[
        (7, "a", "Sources/I8/", &["today"], &[]),
        (8, "b", "Sources/I8/", &["today"], &[]),
        (9, "c", "Sources/I9/", &["today"], &[]),
        (10, "d", "Sources/I10/", &["today"], &[]),
    ]);
    let held = trial.hold_issue(7);
    // Their run ends once #10 has merged.
    let merged = trial.dir.join("stub/closed-10");
    let ends = std::thread::spawn(move || {
        for _ in 0..1200 {
            if merged.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        drop(held);
    });
    let (output, text) = trial.queue_with(&["--parallel", "2"], &[("FACTORY_QUEUE_LOOK_SECONDS", "1")]);
    ends.join().unwrap();
    assert!(output.status.success(), "{text}");
    assert!(text.contains(&format!("#7 a running (started outside the scheduler, process {})", std::process::id())), "{text}");
    // The queue never started it, nor tried to.
    assert!(!text.contains("#7 a started") && !text.contains("left alone"), "{text}");
    let logs: Vec<String> = fs::read_dir(trial.dir.join("home/queue/o__r")).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert!(!logs.iter().any(|name| name.starts_with("issue-7-")), "{logs:?}");
    // It held one of the two places: #10 started only once #9 had ended.
    assert!(text.find("#9 c ended").expect(&text) < text.find("#10 d started").expect(&text), "{text}");
    // And its files: #8 started only once it had ended. It never ran here,
    // so the database has no row for it, and nothing is made of it.
    let ended = text.find("#7 a ended outside the scheduler: it has no row in the database").expect(&text);
    assert!(ended < text.find("#8 b started").expect(&text), "{text}");
    assert!(text.contains("queue done. Merged: #9, #10, #8. Pull request open: none. Blocked: none"), "{text}");
    // While #9 was verified, the board said all of that.
    let first = &trial.boards()[0];
    let project = &first["projects"][0];
    let running: Vec<(u64, bool)> = project["running"].as_array().unwrap().iter().map(|entry| (entry["number"].as_u64().unwrap(), entry["outside"].as_bool().unwrap())).collect();
    assert_eq!(running, [(9, false), (7, true)], "{first}");
    let waiting: Vec<(u64, &str)> = project["waiting"].as_array().unwrap().iter().map(|entry| (entry["number"].as_u64().unwrap(), entry["waits_on"].as_str().unwrap())).collect();
    assert_eq!(waiting, [(8, "#7, which changes the same files"), (10, "a free place")], "{first}");
    let (_, blocked) = trial.cli(&["blocked"], &[]);
    assert!(blocked.contains("no issue is waiting for a person"), "{blocked}");
}

#[test]
fn a_run_by_hand_of_an_unlabelled_issue_holds_the_files_its_issue_names() {
    // #9 has no label, so the queue would never run it, and it changes #7's folder.
    let trial = Trial::build("q-held-unlabelled", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/I7/", &["today"], &[]), (9, "c", "Sources/I7/Deep/", &[], &[])]);
    let held = trial.hold_issue(9);
    // Their run ends a moment after the queue's board shows it.
    let boards = trial.dir.join("home/schedulers");
    let ends = std::thread::spawn(move || {
        for _ in 0..600 {
            let shown = fs::read_dir(&boards).into_iter().flatten().flatten().any(|entry| fs::read_to_string(entry.path()).unwrap_or_default().contains("\"outside\": true"));
            if shown {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
        drop(held);
    });
    let (output, text) = trial.queue_with(&["--parallel", "2"], &[("FACTORY_QUEUE_LOOK_SECONDS", "1")]);
    ends.join().unwrap();
    assert!(output.status.success(), "{text}");
    // Its key and scope came from the issue on GitHub.
    assert!(text.contains(&format!("#9 c running (started outside the scheduler, process {})", std::process::id())), "{text}");
    assert!(trial.stub("gh.calls").lines().any(|line| line == "GET repos/o/r/issues/9"), "{}", trial.stub("gh.calls"));
    let ended = text.find("#9 c ended outside the scheduler: it has no row in the database").expect(&text);
    assert!(ended < text.find("#7 a started").expect(&text), "{text}");
    assert!(text.contains("queue done. Merged: #7. Pull request open: none. Blocked: none"), "{text}");
}

#[test]
fn a_lock_left_by_a_run_that_was_killed_does_not_hold_its_issue() {
    let trial = Trial::build("q-stale", &github_workflow(2), ISSUE_BODY).with_issues(&[(7, "a", "Sources/I7/", &["today"], &[])]);
    // A run of 7 was killed: its lock file and its note are left, and the
    // note names a process that has ended.
    let locks = trial.dir.join("home/locks");
    fs::create_dir_all(&locks).unwrap();
    fs::write(locks.join("issue-o__r-7.lock"), "").unwrap();
    let mut gone = Command::new("true").spawn().unwrap();
    let pid = gone.id();
    gone.wait().unwrap();
    fs::write(locks.join("issue-o__r-7.pid"), format!("{pid} Mon Jan  1 00:00:00 2001")).unwrap();
    let (output, text) = trial.queue(&[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("#7 a started") && !text.contains("outside the scheduler"), "{text}");
    assert!(text.contains("queue done. Merged: #7. Pull request open: none. Blocked: none"), "{text}");
}

#[test]
fn a_lock_held_without_a_note_keeps_its_issue_waiting_and_is_no_run() {
    // A process holds #7 without saying who it is, as `factory drop` does,
    // or `factory stop` while it marks an issue stopped. #7's scope holds #8's.
    let trial = Trial::build("q-held-no-note", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[])]);
    let locks = trial.dir.join("home/locks");
    fs::create_dir_all(&locks).unwrap();
    let held = fs::OpenOptions::new().create(true).truncate(false).write(true).open(locks.join("issue-o__r-7.lock")).unwrap();
    held.lock().unwrap();
    // It lets go once #8 has merged.
    let merged = trial.dir.join("stub/closed-8");
    let lets_go = std::thread::spawn(move || {
        for _ in 0..1200 {
            if merged.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        drop(held);
    });
    let (output, text) = trial.queue_with(&["--parallel", "2"], &[("FACTORY_QUEUE_LOOK_SECONDS", "1")]);
    lets_go.join().unwrap();
    assert!(output.status.success(), "{text}");
    // No run: it held no files, so #8 went first though it overlaps #7.
    assert!(!text.contains("outside the scheduler"), "{text}");
    // Nor was #7 started while it was held: no attempt that was refused.
    assert!(!text.contains("left alone"), "{text}");
    assert!(text.find("#8 b ended").expect(&text) < text.find("#7 a started").expect(&text), "{text}");
    assert!(text.contains("queue done. Merged: #8, #7. Pull request open: none. Blocked: none"), "{text}");
    // While #8 was verified, the board said what #7 waited on.
    let first = &trial.boards()[0];
    assert_eq!(first["projects"][0]["waiting"][0]["waits_on"], "the process that holds it to let go", "{first}");
}

#[test]
fn a_watching_scheduler_leaves_an_issue_run_by_hand_to_that_run() {
    let trial = Trial::build("s-held", &github_workflow(2), ISSUE_BODY).with_issues(&[(7, "a", "Sources/I7/", &["today"], &[])]);
    fs::write(trial.dir.join("home/config.yaml"), format!("projects:\n  - dir: {}\n", trial.dir.join("repo").display())).unwrap();
    let held = trial.hold_issue(7);
    let log = trial.dir.join("schedule.log");
    let out = fs::File::create(&log).unwrap();
    let mut child = trial
        .schedule_command(&["--watch"], &[("FACTORY_QUEUE_LOOK_SECONDS", "1")])
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .unwrap();
    let board = || {
        let file = fs::read_dir(trial.dir.join("home/schedulers")).unwrap().map(|entry| entry.unwrap().path()).find(|path| path.extension().is_some_and(|e| e == "json")).unwrap();
        serde_json::from_str::<serde_json::Value>(&fs::read_to_string(file).unwrap()).unwrap()
    };
    // Several looks while a person's run holds the issue.
    std::thread::sleep(std::time::Duration::from_secs(3));
    let busy = board();
    drop(held);
    std::thread::sleep(std::time::Duration::from_secs(3));
    let idle = board();
    let still_running = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    let text = fs::read_to_string(&log).unwrap();
    assert!(still_running, "{text}");
    // Seen once, and never started: no run that another process refused.
    assert_eq!(text.matches("r#7 a running (started outside the scheduler, process ").count(), 1, "{text}");
    assert!(!text.contains("r#7 a started") && !text.contains("left alone"), "{text}");
    assert!(!trial.dir.join("home/queue/o__r").read_dir().unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with("issue-7-")), "{text}");
    let running = &busy["projects"][0]["running"];
    assert_eq!((running[0]["number"].as_u64(), running[0]["outside"].as_bool(), running.as_array().unwrap().len()), (Some(7), Some(true), 1), "{busy}");
    // Once it has ended, it is the scheduler's no more than before.
    assert!(text.contains("r#7 a ended outside the scheduler: it has no row in the database"), "{text}");
    assert_eq!((idle["projects"][0]["running"].as_array().unwrap().len(), idle["projects"][0]["waiting"].as_array().unwrap().len()), (0, 0), "{idle}");
}

#[test]
fn a_run_started_by_hand_and_then_stopped_is_said_stopped_and_lets_go_of_its_files() {
    // #7 changes Sources/, which holds #8's folder.
    let trial = Trial::build("q-hand-stop", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[])]);
    // A person runs #7, and its developer works until it is stopped.
    let mut by_hand = trial.spawn_run(&[("STUB_DEV", "hang"), ("STUB_REVIEW", "approve")]);
    trial.wait_for("hang.ready");
    let mut queue = trial.spawn_queue(&[("STUB_DEV", "by-issue"), ("FACTORY_QUEUE_LOOK_SECONDS", "1")]);
    let seen = (0..300).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        trial.stub("queue.log").contains("#7 a running (started outside the scheduler, process ")
    });
    assert!(seen, "{}", trial.stub("queue.log"));
    let (output, text) = trial.cli(&["stop", "7"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(!ended(&mut by_hand).success());
    assert!(ended(&mut queue).success(), "{}", trial.stub("queue.log"));
    let log = trial.stub("queue.log");
    // The queue waited for the stop to finish, so it says how it ended.
    let stopped = log.find("#7 a ended outside the scheduler: it is already stopped at develop").expect(&log);
    assert!(stopped < log.find("#8 b started").expect(&log), "{log}");
    assert!(!log.contains("#7 a started") && !log.contains("cut off"), "{log}");
    assert!(log.contains("queue done. Merged: #8. Pull request open: none. Blocked: none"), "{log}");
}

#[test]
fn a_run_started_by_hand_that_fails_is_not_the_queues_to_count_or_start_again() {
    // #7 changes Sources/, which holds #8's folder.
    let trial = Trial::build("q-hand-fails", &github_workflow(2), ISSUE_BODY)
        .with_issues(&[(7, "a", "Sources/", &["today"], &[]), (8, "b", "Sources/I8/", &["today"], &[])]);
    // A person runs #7. Its developer never gets it right, so it ends blocked.
    let mut by_hand = trial.spawn_run(&[("STUB_DEV", "never"), ("STUB_REVIEW", "approve")]);
    let note = trial.dir.join("home/locks/issue-o__r-7.pid");
    for _ in 0..300 {
        if note.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(note.exists(), "the run never took its issue: {}", trial.stub("run.log"));
    let (output, text) = trial.queue_with(&["--parallel", "2"], &[("FACTORY_QUEUE_LOOK_SECONDS", "1")]);
    assert!(!ended(&mut by_hand).success(), "{}", trial.stub("run.log"));
    assert!(output.status.success(), "{text}");
    assert!(text.contains("#7 a running (started outside the scheduler, process "), "{text}");
    // #8 waited for its files, and went on once the queue saw the run end.
    let ended_at = text.find("#7 a ended outside the scheduler: it is blocked at ").expect(&text);
    assert!(ended_at < text.find("#8 b started").expect(&text), "{text}");
    // GitHub's list still shows #7 without the `blocked` label. The queue
    // neither takes it up again nor counts it as its own failure.
    assert!(!text.contains("#7 a started"), "{text}");
    assert!(text.contains("queue done. Merged: #8. Pull request open: none. Blocked: none"), "{text}");
    // It waits for a person, as its run left it.
    let (_, blocked) = trial.cli(&["blocked"], &[]);
    assert!(blocked.contains("o/r#7 a"), "{blocked}");
}

#[test]
fn stop_ends_a_running_issue_and_run_picks_it_up_where_it_stopped() {
    let trial = Trial::new("stop", 3);
    let mut run = trial.spawn_run(&[("STUB_DEV", "hang"), ("STUB_REVIEW", "approve")]);
    trial.wait_for("hang.ready");
    let (output, text) = trial.cli(&["stop", "7"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("stopped issue #7 at develop"), "{text}");
    // The run is gone, and so is everything it started.
    assert!(!ended(&mut run).success());
    let pids = trial.stub("hang.pids");
    for pid in pids.split_whitespace() {
        assert!(!running(pid), "process {pid} of the agent outlived the stop");
    }
    assert!(trial.issue_lock_is_free());
    // The run's note is gone with it, so nothing later reads its id.
    assert!(!trial.dir.join("home/locks/issue-o__r-7.pid").exists());
    // It waits for a person, with everything it made kept.
    let calls = trial.stub("gh.calls");
    assert!(calls.contains("DELETE repos/o/r/issues/7/labels/in-progress"), "{calls}");
    assert_eq!(trial.json("labels-7.json")["labels"], serde_json::json!(["blocked"]));
    assert!(calls.contains("POST repos/o/r/issues/7/comments"), "{calls}");
    assert!(trial.dir.join("home/worktrees/o__r/issue-7").exists());
    let (_, blocked) = trial.cli(&["blocked"], &[]);
    assert!(blocked.contains("stopped by hand at develop") && blocked.contains("`factory run 7` picks it up at develop"), "{blocked}");
    // Stopping it again finds nothing running.
    let (output, text) = trial.cli(&["stop", "7"], &[]);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(text.contains("issue #7 is not running: it is already stopped at develop"), "{text}");

    // Run again, it picks up at develop, from the engine's last commit.
    let (output, text) = trial.run("never-breaks", "approve");
    assert!(output.status.success(), "{text}");
    assert!(text.contains("resuming run") && text.contains("at 'develop'"), "{text}");
    assert_eq!(trial.commits(), vec!["feat(a): attempt 2"]);
    assert!(!trial.dir.join("home/worktrees/o__r/issue-7/Sources/Half.swift").exists());
}

/// The processes a stand-in's pid file names that are still at work after
/// 15 seconds. They are killed then, so a failing test leaves none running.
fn all_end(trial: &Trial, file: &str) -> Vec<String> {
    let pids: Vec<String> = trial.stub(file).split_whitespace().map(str::to_string).collect();
    assert!(!pids.is_empty(), "{file} names no process");
    for _ in 0..150 {
        if !pids.iter().any(|pid| running(pid)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let left: Vec<String> = pids.into_iter().filter(|pid| running(pid)).collect();
    for pid in &left {
        let _ = Command::new("kill").args(["-KILL", pid]).status();
    }
    left
}

#[test]
fn a_run_killed_by_a_service_restart_leaves_no_check_running() {
    // launchd ends the service's process group with SIGTERM: the run, not
    // the check in a group of its own, as on 2026-12-20.
    let trial = Trial::new("killed-check", 3);
    let mut run = trial.spawn_run(&[("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "approve"), ("STUB_VERIFY", "hang")]);
    trial.wait_for("verify-hang.ready");
    assert!(Command::new("kill").args(["-TERM", &run.0.id().to_string()]).status().unwrap().success());
    assert!(!ended(&mut run).success());
    let left = all_end(&trial, "verify-hang.pids");
    assert!(left.is_empty(), "verify.sh or its child outlived the run: {left:?}\n{}", trial.stub("run.log"));
}

#[test]
fn a_run_killed_outright_leaves_no_agent_running() {
    let trial = Trial::new("killed-agent", 3);
    let mut run = trial.spawn_run(&[("STUB_DEV", "hang"), ("STUB_REVIEW", "approve")]);
    trial.wait_for("hang.ready");
    // SIGKILL: nothing in the run gets to clean up.
    let _ = run.0.kill();
    assert!(!ended(&mut run).success());
    let left = all_end(&trial, "hang.pids");
    assert!(left.is_empty(), "the agent or its child outlived the run: {left:?}\n{}", trial.stub("run.log"));
}

#[test]
fn retry_after_a_stop_starts_over() {
    let trial = Trial::new("stop-retry", 3);
    let mut run = trial.spawn_run(&[("STUB_DEV", "hang"), ("STUB_REVIEW", "approve")]);
    trial.wait_for("hang.ready");
    assert!(trial.cli(&["stop", "7"], &[]).0.status.success());
    ended(&mut run);
    let (output, text) = trial.cli(&["retry", "7"], &[("STUB_DEV", "never-breaks"), ("STUB_REVIEW", "approve")]);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("resuming run"), "{text}");
    assert!(text.contains("PASSED every step"), "{text}");
}

#[test]
fn stop_marks_a_parked_issue_stopped_and_kills_nothing_it_cannot_name() {
    let trial = Trial::new("stop-parked", 1);
    let env = [("STUB_DEV", "limit-once"), ("STUB_REVIEW", "approve"), ("FACTORY_RATE_WAIT_SECONDS", "60"), ("FACTORY_PARK_AFTER_SECONDS", "1")];
    let (output, text) = trial.run_with(&env);
    assert_eq!(output.status.code(), Some(75), "{text}");

    // A process that holds the issue's lock without saying who it is, as
    // `factory drop` does, is left alone.
    let locks = trial.dir.join("home/locks");
    let held = fs::OpenOptions::new().create(true).truncate(false).write(true).open(locks.join("issue-o__r-7.lock")).unwrap();
    held.lock().unwrap();
    let (output, text) = trial.cli(&["stop", "7"], &[]);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("left no note"), "{text}");
    // So is the process an old note names, once its id belongs to another.
    let mut other = Spawned(Command::new("sleep").arg("30").spawn().unwrap());
    let pid = other.0.id().to_string();
    fs::write(locks.join("issue-o__r-7.pid"), format!("{pid} Mon Jan  1 00:00:00 2001")).unwrap();
    let (output, text) = trial.cli(&["stop", "7"], &[]);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("left no note"), "{text}");
    assert!(running(&pid), "stop killed a process its note did not name");
    let _ = other.0.kill();
    drop(held);

    // Parked, nothing runs it. It is marked stopped, so it doesn't resume by itself.
    let (output, text) = trial.cli(&["stop", "7"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("stopped issue #7 at develop") && text.contains("nothing was running it"), "{text}");
    let (_, blocked) = trial.cli(&["blocked"], &[]);
    assert!(blocked.contains("stopped by hand at develop"), "{blocked}");
    assert_eq!(trial.json("labels-7.json")["labels"], serde_json::json!(["blocked"]));
}

#[test]
fn the_queue_says_a_stopped_issue_stopped_and_does_not_count_it_blocked() {
    let trial = Trial::build("q-stop", &github_workflow(2), ISSUE_BODY).with_issues(&[(7, "a", "Sources/I7/", &["today"], &[])]);
    let mut queue = trial.spawn_queue(&[("STUB_DEV", "hang")]);
    trial.wait_for("hang.ready");
    let (output, text) = trial.cli(&["stop", "7"], &[]);
    assert!(output.status.success(), "{text}");
    assert!(ended(&mut queue).success(), "{}", trial.stub("queue.log"));
    let log = trial.stub("queue.log");
    assert!(log.contains("#7 a stopped by hand at develop"), "{log}");
    assert!(log.contains("queue done. Merged: none. Pull request open: none. Blocked: none"), "{log}");
}

#[test]
fn a_parked_issue_that_is_stopped_is_not_resumed_by_the_queue() {
    let trial = Trial::build("q-stop-parked", &github_workflow(2), ISSUE_BODY).with_issues(&[(7, "a", "Sources/I7/", &["today"], &[])]);
    // The issue wakes 15 s after it parks. The stop comes well before that.
    let env = [("STUB_DEV", "limit-once"), ("FACTORY_RATE_WAIT_SECONDS", "15"), ("FACTORY_PARK_AFTER_SECONDS", "1")];
    let mut queue = trial.spawn_queue(&env);
    let parked = (0..300).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        trial.stub("queue.log").contains("parked after")
    });
    assert!(parked, "the issue never parked: {}", trial.stub("queue.log"));
    let (output, text) = trial.cli(&["stop", "7"], &[]);
    assert!(output.status.success() && text.contains("nothing was running it"), "{text}\n{}", trial.stub("queue.log"));
    assert!(ended(&mut queue).success(), "{}", trial.stub("queue.log"));
    let log = trial.stub("queue.log");
    assert!(log.contains("#7 a was stopped while parked"), "{log}");
    assert_eq!(trial.stub("codex.count"), "1", "{log}");
}

/// `github_workflow(2)` with the summary block and the Obsidian export.
fn exporting_workflow() -> String {
    format!("{}summary: {{ module: agent/summary, vendor: claude, export: obsidian }}\n", github_workflow(2))
}

/// Issue 7 on a project that exports, registered on this machine, with the
/// vault folder set when one is given.
fn exporting_trial(name: &str, vault: Option<&Path>) -> Trial {
    let trial = Trial::build(name, &exporting_workflow(), ISSUE_BODY).with_issues(&[(7, "a", "Sources/", &["today"], &[])]);
    let mut config = format!("projects:\n  - dir: {}\n", trial.dir.join("repo").display());
    if let Some(vault) = vault {
        config.push_str(&format!("vault: {}\n", vault.display()));
    }
    fs::write(trial.dir.join("home/config.yaml"), config).unwrap();
    trial
}

#[test]
fn a_merged_issue_shows_in_the_vault_and_its_handoff_moves_there() {
    let vault = std::env::temp_dir().join(format!("factory-vault-merged-{}", std::process::id()));
    let _ = fs::remove_dir_all(&vault);
    let trial = exporting_trial("vault-merged", Some(&vault));
    let (output, text) = trial.queue(&[]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("vault: ") && text.contains(" written,"), "{text}");
    assert!(vault.join(".factory-vault").exists() && vault.join("INDEX.md").exists() && vault.join("r/_overview.md").exists());
    let note = fs::read_to_string(vault.join("r/archive/issues/7-a.md")).unwrap();
    assert!(note.contains("stage: \"merged\"") && note.contains("Adds the marker file."), "{note}");
    assert_eq!(fs::read_dir(vault.join("r/handoffs")).unwrap().count(), 1);
    assert!(!trial.dir.join("home/handoffs/r").exists(), "the handoff went to the vault only");
    // A second sync has nothing to change, and a dry run says so.
    let (output, dry) = trial.cli(&["vault", "sync", "--dry-run"], &[]);
    assert!(output.status.success() && dry.contains("0 written, 0 archived, 0 removed"), "{dry}");
}

#[test]
fn a_vault_that_cant_be_written_fails_no_issue() {
    let vault = std::env::temp_dir().join(format!("factory-vault-readonly-{}", std::process::id()));
    let _ = fs::remove_dir_all(&vault);
    fs::create_dir_all(&vault).unwrap();
    fs::write(vault.join(".factory-vault"), "").unwrap();
    fs::set_permissions(&vault, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
    let trial = exporting_trial("vault-readonly", Some(&vault));
    let (output, text) = trial.queue(&[]);
    fs::set_permissions(&vault, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert!(output.status.success(), "{text}");
    assert!(text.contains("MERGED into dev") && text.contains("warning: could not sync the vault:"), "{text}");
    // The day's handoff isn't lost with the vault: it goes where it went before.
    assert_eq!(fs::read_dir(trial.dir.join("home/handoffs/r")).map(|files| files.count()).unwrap_or(0), 1, "{text}");
}

#[test]
fn a_sync_that_hangs_is_given_up_without_holding_the_run() {
    // A named pipe where a note goes blocks the sync's read, as a privacy prompt would.
    let vault = std::env::temp_dir().join(format!("factory-vault-hang-{}", std::process::id()));
    let _ = fs::remove_dir_all(&vault);
    fs::create_dir_all(vault.join("r")).unwrap();
    fs::write(vault.join(".factory-vault"), "").unwrap();
    assert!(Command::new("mkfifo").arg(vault.join("r/_overview.md")).status().unwrap().success());
    let trial = exporting_trial("vault-hang", Some(&vault));
    let started = std::time::Instant::now();
    let (output, text) = trial.queue_with(&[], &[("FACTORY_VAULT_TIMEOUT_SECONDS", "2")]);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("warning: could not sync the vault: it took longer than 2 s"), "{text}");
    assert!(started.elapsed() < std::time::Duration::from_secs(60), "{text}");
}

#[test]
fn the_switch_without_a_vault_exports_nothing_and_says_so_once() {
    let trial = exporting_trial("vault-none", None);
    let (output, text) = trial.queue(&[]);
    assert!(output.status.success(), "{text}");
    assert_eq!(text.matches("has export: obsidian, but this machine has no vault set").count(), 1, "{text}");
    assert!(trial.dir.join("home/handoffs/r").exists(), "without a vault the handoff stays where it was");
}

#[test]
fn the_last_project_to_stop_exporting_leaves_only_its_handoffs_in_the_vault() {
    let vault = std::env::temp_dir().join(format!("factory-vault-stopped-{}", std::process::id()));
    let _ = fs::remove_dir_all(&vault);
    let trial = exporting_trial("vault-stopped", Some(&vault));
    let (output, text) = trial.queue(&[]);
    assert!(output.status.success() && vault.join("r/archive/issues/7-a.md").exists(), "{text}");
    // The project is no longer registered here, so nothing exports.
    fs::write(trial.dir.join("home/config.yaml"), format!("vault: {}\n", vault.display())).unwrap();
    let (output, synced) = trial.cli(&["vault", "sync"], &[]);
    assert!(output.status.success() && synced.contains("no registered project has export: obsidian"), "{synced}");
    assert!(!vault.join("INDEX.md").exists() && !vault.join("r/archive").exists() && !vault.join("r/_overview.md").exists(), "{synced}");
    assert_eq!(fs::read_dir(vault.join("r/handoffs")).unwrap().count(), 1, "{synced}");
}

#[test]
fn a_round_whose_flow_fails_once_passes_on_its_rerun() {
    // The issue keeps a.yaml, which the base branch has.
    let trial = full_run_trial("round-flaky");
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_ROUND_FLAKY", "a")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    // The round's flow failed, ran alone once more, and passed: no fix round.
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml", "--only .maestro/a.yaml"], "{text}");
    assert!(text.contains("  verify: 1 flow failed, so it runs once more: ./verify.sh --only '.maestro/a.yaml'"), "{text}");
    assert!(text.contains("  verify: a failed, then passed on a rerun (flaky)"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1", "{text}");
    // The reviewer's verify result names it, and so does the pull request.
    assert!(trial.stub("claude.prompt.1").contains("verify: a failed, then passed on a rerun (flaky)"), "{text}");
    let body = trial.json("pr.json")["body"].as_str().unwrap_or_default().to_string();
    assert!(body.contains("- Flaky flow in pass 1: verify: a failed, then passed on a rerun (flaky)"), "{body}");
}

/// The one folder of `failed-flows` in issue 7's run folder.
fn kept_failed(trial: &Trial) -> Vec<PathBuf> {
    let kept = run_folder(trial).join("failed-flows");
    let mut found: Vec<PathBuf> = fs::read_dir(&kept).map(|dir| dir.flatten().map(|entry| entry.path()).collect()).unwrap_or_default();
    found.sort();
    found
}

#[test]
fn what_maestro_left_for_a_flaky_round_flow_outlives_the_worktree() {
    let trial = flows_trial("round-flaky-kept", &queued_workflow(), ISSUE_KEEPING_A_FLOW, &["a", "b"]);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("STUB_ROUND_FLAKY", "a")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("  verify: a failed, then passed on a rerun (flaky)"), "{text}");
    // The issue merged, and its worktree is gone with Maestro's output in it.
    assert!(!trial.dir.join("home/worktrees/o__r/issue-7").exists(), "{text}");
    // The run's folder kept the first try's, where the flow failed, on the
    // round's simulator. The second try passed, so nothing of it is kept.
    let kept = kept_failed(&trial);
    assert_eq!(kept.len(), 1, "{kept:?}\n{text}");
    let batch = &kept[0];
    assert!(batch.file_name().unwrap().to_string_lossy().ends_with("-verify"), "{kept:?}");
    assert!(batch.join("sim-1/a/logs/maestro.log").is_file() && batch.join("sim-1/a/screenshots/step-2-tap.png").is_file() && batch.join("sim-1/maestro.log").is_file(), "{text}");
    // The run's log and the step's flows summary log say where.
    let line = format!("verify: kept Maestro's output of 1 failed flow attempt in {} (", batch.display());
    assert!(text.contains(&format!("  {line}")), "{text}");
    let summary = run_folder(&trial).join(format!("{}.flows.log", batch.file_name().unwrap().to_string_lossy()));
    assert!(fs::read_to_string(&summary).unwrap_or_default().contains(&line), "{}", summary.display());
}

#[test]
fn a_round_that_fails_without_a_new_report_keeps_nothing() {
    // The developer's code doesn't build the first time: no report, and
    // nothing of Maestro's is that round's.
    let trial = full_run_trial("round-no-report");
    let (output, text) = trial.run("fix-on-second", "approve");
    assert!(output.status.success(), "{text}");
    assert!(kept_failed(&trial).is_empty(), "{text}");
    assert!(!text.contains("kept Maestro's output") && !text.contains("Maestro left no output"), "{text}");
}

#[test]
fn a_full_run_keeps_what_maestro_left_for_its_flaky_flow() {
    let trial = flows_trial("flows-runner-kept", &queued_workflow(), ISSUE_BODY, &["a", "b"]);
    executable(&trial.dir.join("bin/maestro"), MAESTRO);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("STUB_FULL", "runner"), ("STUB_MAESTRO_FLAKY", "b")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("  full: b failed, then passed on a rerun (flaky)"), "{text}");
    assert!(!trial.dir.join("home/worktrees/o__r/issue-7").exists(), "{text}");
    // The runner kept the first try's output, and the engine added nothing of its own.
    let kept = kept_failed(&trial);
    assert_eq!(kept.len(), 1, "{kept:?}\n{text}");
    let batch = &kept[0];
    assert!(batch.file_name().unwrap().to_string_lossy().ends_with("-full"), "{kept:?}");
    let place = fs::read_dir(batch).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().to_string()).find(|name| name.starts_with("sim-")).expect("a simulator's folder");
    assert!(batch.join(&place).join("b/logs/maestro.log").is_file(), "{text}");
    assert!(!batch.join(&place).join("a").exists(), "{text}");
    assert!(text.contains(&format!("  full: kept Maestro's output of 1 failed flow attempt in {} (", batch.display())), "{text}");
}

/// An issue that adds the flow `a.yaml` and keeps `b.yaml`, which the
/// base branch has.
const ISSUE_ADDING_AND_KEEPING: &str = "<!-- factory:issue {\"v\":1,\"plan\":\"trial\",\"key\":\"a\",\"scope\":[\"Sources/\"],\"accept\":[\"The element can be tapped\"],\"flows\":[{\"file\":\"a.yaml\",\"new\":true},{\"file\":\"b.yaml\",\"new\":false}],\"accessibility_ids\":[\"a.b\"]} -->\n\nAdd the element.\n";

#[test]
fn a_round_reruns_the_existing_flow_that_failed_alongside_a_new_one() {
    let trial = flows_trial("round-kept", WORKFLOW_WITH_RED_AND_FULL_RUN, ISSUE_ADDING_AND_KEEPING, &["b"]);
    let env = [("STUB_DEV", "adds-its-id"), ("STUB_REVIEW", "approve"), ("STUB_ROUND_FLAKY", "b")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    // The round ran both flows, then only b, the one that failed, once more.
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml .maestro/b.yaml", "--only .maestro/b.yaml"], "{text}");
    assert!(text.contains("  verify: b failed, then passed on a rerun (flaky)"), "{text}");
    assert_eq!(trial.stub("codex.count"), "1", "{text}");
}

#[test]
fn a_round_where_only_the_issues_new_flow_fails_has_no_rerun() {
    // The new flow fails on purpose until the developer makes it pass.
    let trial = flows_trial("round-new", WORKFLOW_WITH_RED_AND_FULL_RUN, ISSUE_WITH_FLOW, &[]);
    let env = [("STUB_DEV", "id-then-fixed"), ("STUB_REVIEW", "approve"), ("STUB_ROUND_REPORT", "1")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    // The failed round, then the fix round. Nothing ran a second time alone.
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml"; 2], "{text}");
    assert!(!text.contains("once more") && !text.contains("on a rerun"), "{text}");
    assert_eq!(trial.stub("codex.count"), "2", "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("Sources/A.swift lacks the FIXED marker") || prompt.contains("flows: failed"), "{prompt}");
    assert!(!prompt.contains("ran once more"), "{prompt}");
}

#[test]
fn a_round_whose_flow_fails_again_goes_back_to_the_developer() {
    let trial = full_run_trial("round-real");
    let env = [("STUB_DEV", "fix-on-second"), ("STUB_REVIEW", "approve"), ("STUB_ROUND_REPORT", "1")];
    let (output, text) = trial.factory(&["--no-pr"], &env);
    assert!(output.status.success(), "{text}");
    // The round, its rerun, then the fix round.
    assert_eq!(round_lines(&trial), vec!["--only .maestro/a.yaml"; 3], "{text}");
    assert!(text.contains("  verify: a failed again on a rerun"), "{text}");
    let prompt = trial.stub("codex.prompt.2");
    assert!(prompt.contains("The flows that failed ran once more") && prompt.contains("a failed again on a rerun"), "{prompt}");
}

/// Puts a `git` in front of the real one that fails a fetch or a push from
/// an issue's worktree as a failed DNS lookup does, as many times as
/// `fetch.down` and `push.down` in the stub folder say.
fn with_flaky_network(trial: &Trial) {
    let found = Command::new("/usr/bin/which").arg("git").output().unwrap();
    let real = String::from_utf8_lossy(&found.stdout).trim().to_string();
    let script = format!(
        r#"#!/bin/sh
case "$1" in
  fetch|push)
    case "$(pwd)" in
      */worktrees/*)
        n=$(cat "$STUB_DIR/$1.down" 2>/dev/null || echo 0)
        if [ "$n" -gt 0 ]; then
          echo $((n - 1)) > "$STUB_DIR/$1.down"
          echo "fatal: unable to access 'https://github.com/o/r/': Could not resolve host: github.com" >&2
          exit 128
        fi ;;
    esac ;;
esac
exec '{real}' "$@"
"#
    );
    executable(&trial.dir.join("bin/git"), &script);
}

#[test]
fn a_network_that_drops_is_waited_out_at_sync_pr_and_github() {
    let trial = Trial::build("network-down", &github_workflow(2), ISSUE_BODY);
    with_flaky_network(&trial);
    trial.stub_file("fetch.down", "2");
    trial.stub_file("push.down", "1");
    trial.stub_file("gh.503", "2");
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "green"), ("FACTORY_TEST_NETWORK_WAIT", "0")];
    let (output, text) = trial.factory(&[], &env);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("MERGED into dev: https://example.invalid/o/r/pull/9"), "{text}");
    assert!(text.contains("  sync: could not reach GitHub: git fetch --quiet origin failed: fatal: unable to access 'https://github.com/o/r/': Could not resolve host: github.com. Looking again later"), "{text}");
    for step in ["sync", "pr", "github"] {
        assert_eq!(text.matches(&format!("  {step}: could not reach GitHub: ")).count(), 1, "{step}: {text}");
        assert!(text.contains(&format!("  {step}: GitHub answers again, after ")), "{step}: {text}");
    }
    assert_eq!((trial.stub("fetch.down"), trial.stub("push.down"), trial.stub("gh.503")), ("0".into(), "0".into(), "0".into()));
}

#[test]
fn a_merge_github_refuses_is_not_tried_again() {
    let trial = Trial::build("merge-refused", &github_workflow(2), ISSUE_BODY);
    let env = [("STUB_DEV", "right-first-time"), ("STUB_REVIEW", "approve"), ("STUB_GITHUB", "not-mergeable"), ("FACTORY_TEST_NETWORK_WAIT", "0")];
    let (output, text) = trial.factory(&[], &env);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("GitHub refused to merge #9 at ") && text.contains("(HTTP 405)"), "{text}");
    assert!(!text.contains("could not reach GitHub"), "{text}");
    let merges = trial.stub("gh.calls").lines().filter(|line| line.starts_with("PUT ") && line.ends_with("/merge")).count();
    assert_eq!(merges, 1, "{text}");
}

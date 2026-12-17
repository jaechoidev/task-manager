---
name: factory-release
description: Release what a promotion put on main. Builds it on the Mac that uploads, sends the build to TestFlight, and once the person has checked it on a device, tags it, publishes the GitHub release and marks its features shipped on the roadmap. Use when the person says "release 0.2.0", "upload to TestFlight", "make a TestFlight build", "tag the release" or "publish the release", after a promote pull request merged, in a repository run by factory.
---

# Release main

`main` gets work only through the promote pull request, which the `factory-promote` skill opens. A release builds the commit that merge made and uploads it to TestFlight. Once the person has checked that build on a device, it tags the commit and publishes the release. Every step that leaves this Mac waits for the person's word. Submitting to the App Store stays the person's, in App Store Connect.

Run it on the Mac that uploads. The App Store Connect key is set up there once, as the factory README's "Releasing to TestFlight" says. The key file is the person's: never open, print, copy or move it. Only its path goes to `xcodebuild`.

Shell variables don't carry from one command to the next. Write each value you find into the later commands.

1. **The key.** `~/.factory/app-store-connect.yaml` holds three lines:

   ```yaml
   key_path: /Users/<you>/.appstoreconnect/private_keys/AuthKey_<key id>.p8
   key_id: <key id>
   issuer_id: <issuer id>
   ```

   Read the IDs, and check that the key is at its path without reading it:

   ```bash
   grep -E '^(key_path|key_id|issuer_id):' ~/.factory/app-store-connect.yaml
   test -f "<key_path>" && echo found
   ```

   With no file, a missing line, or no key at the path, stop. Tell the person which, and point them to the README section. Making the key or the file is theirs.
2. **The commit.** The promote pull request's merge commit, not `main`'s head: plan and roadmap pull requests merge into `main` too.

   ```bash
   git fetch origin --tags
   gh pr list --base main --head dev --state merged --limit 1 --json number,url,mergeCommit --jq '.[0] | "\(.number) \(.url) \(.mergeCommit.oid)"'
   ```

   Tell the person the pull request, and go on once they say it is the one.
3. **The version.** At that commit, the project and scheme are the ones `verify.sh` names:

   ```bash
   git show <sha>:verify.sh | grep -E '^(SCHEME|PROJECT)='
   git show <sha>:<PROJECT>/project.pbxproj | grep -E 'MARKETING_VERSION|DEVELOPMENT_TEAM|PRODUCT_BUNDLE_IDENTIFIER' | sort | uniq -c
   git ls-remote --tags origin v<version>
   ```

   Stop and tell the person when:
   - The `MARKETING_VERSION` lines don't all agree.
   - `v<version>` already exists. That version is released. The next one is set before the next promotion, as the `factory-promote` skill's version step says.
   - There is no `DEVELOPMENT_TEAM`, or a bundle ID starts with `com.example.`. App Store Connect won't take the build. Setting them changes the app, so it goes through an issue on `dev` and the next promotion. Offer to file that issue once the person picks the IDs, and **ask** first.
4. **The build.** The build number is the time in UTC, to the minute: `date -u +%Y%m%d%H%M`, such as `202612151430`. It only goes up, even when daylight saving ends, and never needs App Store Connect. It is given to `xcodebuild`, not committed, so every target gets it, a watch app and widgets too.

   Build in a worktree of its own beside the checkout, so neither the checkout nor the engine's builds are touched:

   ```bash
   wt="../$(basename "$PWD")-release-<build>"
   git worktree add --detach "$wt" <sha>
   mkdir -p "$wt/build"
   cat > "$wt/build/ExportOptions.plist" <<'EOF'
   <?xml version="1.0" encoding="UTF-8"?>
   <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
   <plist version="1.0">
   <dict>
     <key>method</key><string>app-store-connect</string>
     <key>destination</key><string>upload</string>
     <key>signingStyle</key><string>automatic</string>
     <key>teamID</key><string><team></string>
     <key>manageAppVersionAndBuildNumber</key><false/>
     <key>uploadSymbols</key><true/>
   </dict>
   </plist>
   EOF
   cd "$wt"
   xcodebuild archive -project <PROJECT> -scheme <SCHEME> -configuration Release \
     -destination generic/platform=iOS -archivePath build/App.xcarchive -derivedDataPath build/DerivedData \
     CURRENT_PROJECT_VERSION=<build> \
     -allowProvisioningUpdates -authenticationKeyPath "<key_path>" -authenticationKeyID <key_id> -authenticationKeyIssuerID <issuer_id> \
     > build/archive.log 2>&1
   ```

   It takes many minutes. Run it in the background, or with a timeout of at least 30 minutes. On the first run on a Mac, Xcode makes its signing certificates and profiles through the key.
5. **The upload.** **Ask** first: this sends the build to App Store Connect, and a build number is used up once it is there.

   ```bash
   cd <worktree>
   xcodebuild -exportArchive -archivePath build/App.xcarchive -exportOptionsPlist build/ExportOptions.plist -exportPath build/export \
     -allowProvisioningUpdates -authenticationKeyPath "<key_path>" -authenticationKeyID <key_id> -authenticationKeyIssuerID <issuer_id> \
     > build/export.log 2>&1
   ```

   When the archive or the upload fails, keep the worktree, and show the person the first `error:` line of its log with the log's path. Some are theirs to fix:
   - **A cloud signing permission error:** the key's role can't make the signing certificates. Xcode needs Admin for that, unless the Mac has an Apple Distribution certificate of its own.
   - **No app record for the bundle ID:** the app is made once in App Store Connect, under Apps, then New App. Its API can't make apps.

   Once it uploads, record it, since the device check may come in a later conversation. Then, from the checkout, remove the worktree:

   ```bash
   echo "<owner>/<name> <version> <build> <sha>" >> ~/.factory/testflight-uploads.txt
   git worktree remove --force <worktree>
   ```
6. **The device check.** App Store Connect processes the build before TestFlight offers it, usually within half an hour. Tell the person the version and build number. A build that shows "Missing Compliance" waits for the person to answer the export question in App Store Connect. Setting `ITSAppUsesNonExemptEncryption` in the app's `Info.plist` ends that question for later builds, through an issue on `dev`.

   The person installs it from TestFlight and checks it, with `docs/<version>-check.md` when the project has one. Ask whether it passed. Fixes it finds go to `dev` as a `<version>-fixes` plan and ship through another promotion. Then this skill runs again for the same version and makes a new build: the version isn't tagged until a build passes.
7. **The tag.** On the commit the passing build was made from. The last line for this project and version in `~/.factory/testflight-uploads.txt` names it, unless the person names another build. **Ask** first:

   ```bash
   git fetch origin
   git tag -a v<version> <sha> -m "v<version>, build <build>"
   git push origin v<version>
   ```

   A tag is never moved or deleted: a fix after it is the next patch version.
8. **The GitHub release.** Draft the notes from the list of changes in each promote pull request since the last tag, and the release's document (`docs/<version>.md`) when the project has one. End them with the build number. Show the person the notes, and **ask** before publishing:

   ```bash
   gh release create v<version> --verify-tag --title "v<version>" --notes-file <notes file>
   ```

   Tell the person the release link.
9. **The roadmap.** When `main` has `plans/ROADMAP.md`, **ask**, then mark `<version>` shipped as the `factory-roadmap` skill's "Mark a version shipped" says.

Submitting the build for App Store review is the person's, in App Store Connect.

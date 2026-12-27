# Makes a release in one go, stopping at the first problem:
#   1. on main and in step with origin; the only uncommitted changes allowed are the two
#      changelogs, which -Publish requires to have a "## [<version>] - <date>" section;
#   2. no control characters in tracked text files (broken backslashes);
#   3. tools: scripts/check-tools.ps1 (stops if a packaged tool has a newer version, unless
#      -SkipToolCheck);
#   4. tools bundle: the tools here (that the tests use) are the very files of the pinned
#      bundle (tools-bundle.json; scripts/tools-bundle.ps1 makes a new one), which is downloaded;
#   5. version set in Cargo.toml; clippy (lint policy), the tests and the dependency audit
#      (cargo audit: known vulnerabilities; install with `cargo install cargo-audit --locked`);
#   6. scripts/package.ps1 with the pinned bundle: a local zip, for inspection;
#   7. commit "chore(release): <version>" (no AI attribution) on a release/<version> branch,
#      pull request, wait for CI, merge it (main takes changes only through a pull request with
#      the `check` job green);
#   8. annotated tag v<version> on the merge commit, pushed: release.yml builds the zip from the
#      tag with the same bundle, attests it and creates a draft release; this script waits for
#      it, checks the draft's SHA-256 file, its attestation and that its files match the local
#      zip's (all but mediaopti.exe), sets the notes, keeps the .pdb in dist\symbols and
#      publishes the release as latest.
# Without -Publish it stops after step 6 and puts Cargo.toml/Cargo.lock back (a dry run).
#
# A -Publish run that stops after the release commit (GitHub unreachable, CI failing for a passing
# reason) goes on with the same command plus -Resume. dist\release-<version>.json, written around the
# commit, holds the commit that passed steps 1-6 and the local zip's SHA-256: -Resume skips those
# steps and takes 7 and 8 up again, looking at what GitHub already has before each action. It
# only ever goes on with that very commit.
# A pushed tag cannot be moved or deleted (ruleset): if what was tagged is itself wrong, fix it and
# release the next patch version.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version 3.0.13 -Notes <notes.md> [-Publish [-Resume]]
# The notes are markdown ("## What's new" ... "## Install"); see earlier releases.

param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Notes,
    [switch]$Publish,
    [switch]$Resume,
    [switch]$SkipToolCheck
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
function Step([string]$Text) { Write-Host "== $Text" -ForegroundColor Cyan }
function Run([scriptblock]$Block, [string]$What) {
    & $Block
    if ($LASTEXITCODE -ne 0) { throw "$What failed (exit $LASTEXITCODE)" }
}
# SHA-256 of every file in a zip, keyed by its path with forward slashes.
function Get-ZipManifest([string]$Zip) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    Expand-Archive -Path $Zip -DestinationPath $dir
    try {
        $files = @{}
        Get-ChildItem $dir -Recurse -File | ForEach-Object {
            $files[$_.FullName.Substring($dir.Length + 1).Replace('\', '/')] = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        }
        $files
    } finally { Remove-Item $dir -Recurse -Force }
}
$repo = 'Guilherme-Weber/mediaopti'

# The commit a branch or tag of origin points to (a tag's commit, not the tag object), or nothing.
function Get-RemoteCommit([string]$Ref) {
    $lines = @(Run { git ls-remote origin $Ref "$Ref^{}" } "reading $Ref on origin")
    if ($lines) { ($lines[-1] -split '\s+')[0] }
}
# The pull request of the release commit, or nothing.
function Get-ReleasePullRequest {
    $json = Run { gh pr list --repo $repo --state all --head $releaseBranch --json number,state,headRefOid,mergeCommit } 'gh pr list'
    $all = $json | ConvertFrom-Json
    $all | Where-Object { $_.headRefOid -eq $releaseCommit } | Select-Object -First 1
}
# Whether the pull request's checks are listed yet. While they aren't, gh says so on stderr, which
# Windows PowerShell 5.1 turns into an error when it is redirected under 'Stop'.
function Test-ChecksListed([int]$Number) {
    $ErrorActionPreference = 'Continue'
    [bool](gh pr checks $Number --repo $repo 2>$null)
}

# What was checked, for -Resume.
function Save-State([hashtable]$State) {
    [IO.File]::WriteAllText($stateFile, ($State | ConvertTo-Json), (New-Object Text.UTF8Encoding $false))
}
# The release commit of a run that stopped between making it and noting it: the tip of the release
# branch, if it is the checked files on top of the checked main.
function Find-ReleaseCommit($State) {
    $line = Run { git log -1 '--format=%H %T %P' $releaseBranch -- } "reading $releaseBranch"
    $commit, $tree, $parents = $line -split ' '
    if ($commit -eq $State.base) {
        throw "the release commit was never made. To start over: git restore --staged --worktree Cargo.toml Cargo.lock; git switch main; git branch -D $releaseBranch; delete $stateFile; run without -Resume"
    }
    if ($tree -ne $State.tree -or "$parents" -ne $State.base) { throw "$releaseBranch is not at the commit that was checked" }
    $commit
}

# Steps 7 (after the commit) and 8. Every action first looks at whether it was already done, so
# that -Resume can call this after a stop at any point. Uses $releaseCommit and $zip.
function Complete-Release {
    try {
        Step 'Release pull request'
        $pr = Get-ReleasePullRequest
        if (-not $pr) {
            $pushed = Get-RemoteCommit "refs/heads/$releaseBranch"
            if (-not $pushed) {
                Run { git push -q origin "${releaseCommit}:refs/heads/$releaseBranch" } 'git push'
            } elseif ($pushed -ne $releaseCommit) {
                throw "$releaseBranch on origin is at $pushed, not at the release commit $releaseCommit"
            }
            Run { gh pr create --repo $repo --base main --head $releaseBranch --title "chore(release): $Version" --body "Version bump and changelog for $Version, merged by scripts/release.ps1 once CI passes." } 'gh pr create'
            # A new pull request can take a moment to be listed.
            for ($i = 0; $i -lt 12 -and -not ($pr = Get-ReleasePullRequest); $i++) { Start-Sleep -Seconds 5 }
            if (-not $pr) { throw "no pull request found for $releaseCommit" }
        }
        if ($pr.state -eq 'CLOSED') { throw "pull request $($pr.number) was closed without merging" }
        if ($pr.state -eq 'OPEN') {
            # The checks show up a few seconds after the pull request opens.
            for ($i = 0; $i -lt 24 -and -not (Test-ChecksListed $pr.number); $i++) { Start-Sleep -Seconds 5 }
            Run { gh pr checks $pr.number --repo $repo --watch --fail-fast } 'CI on the release pull request'
            Run { gh pr merge $pr.number --repo $repo --merge --match-head-commit $releaseCommit } 'gh pr merge'
            for ($i = 0; $i -lt 12 -and $pr.state -ne 'MERGED'; $i++) {
                if ($i) { Start-Sleep -Seconds 5 }
                $pr = Get-ReleasePullRequest
            }
            if ($pr.state -ne 'MERGED') { throw 'the release pull request is not merged' }
        }
        $mergeCommit = $pr.mergeCommit.oid
        Run { git switch -q main } 'git switch main'
        Run { git pull -q --ff-only origin main } 'git pull'
        # The zip was built from the release commit: the merge must not have brought anything else.
        Run { git diff --quiet $releaseCommit $mergeCommit } 'the merge differs from the release commit (another change was merged meanwhile): check'
        if (git branch --list $releaseBranch) { Run { git branch -q -d $releaseBranch } 'git branch -d' }
        if (Get-RemoteCommit "refs/heads/$releaseBranch") { Run { git push -q origin --delete $releaseBranch } 'delete the release branch' }

        Step "Tag v$Version and release.yml"
        $tagged = Get-RemoteCommit "refs/tags/v$Version"
        if (-not $tagged) {
            if (-not (git tag --list "v$Version")) { Run { git tag -a "v$Version" $mergeCommit -m "mediaopti $Version" } 'git tag' }
            $tagged = Run { git rev-list -n 1 "v$Version" } 'reading the tag'
            if ($tagged -eq $mergeCommit) { Run { git push -q origin "v$Version" } 'git push of the tag' }
        }
        if ($tagged -ne $mergeCommit) { throw "v$Version is on $tagged, not on the release merge $mergeCommit" }
        $runId = $null
        for ($i = 0; $i -lt 24 -and -not $runId; $i++) {
            if ($i) { Start-Sleep -Seconds 5 }
            $runId = gh run list --repo $repo --workflow release.yml --branch "v$Version" --limit 1 --json databaseId -q '.[0].databaseId'
        }
        if (-not $runId) { throw "release.yml did not start for v$Version" }
        Run { gh run watch $runId --repo $repo --exit-status } "release.yml (run $runId; if the cause was passing: gh run rerun $runId --failed, then -Resume)"

        Step 'Check the draft'
        $published = Join-Path $root "dist\published\$Version"
        Remove-Item $published -Recurse -Force -ErrorAction SilentlyContinue
        Run { gh release download "v$Version" --repo $repo --pattern "mediaopti-$Version-win64.zip*" --dir $published } 'downloading the draft'
        $draftZip = Join-Path $published "mediaopti-$Version-win64.zip"
        $sha = (Get-FileHash $draftZip -Algorithm SHA256).Hash.ToLowerInvariant()
        $recorded = ((Get-Content "$draftZip.sha256" -Raw).Trim() -split '\s+')[0]
        if ($sha -ne $recorded) { throw "the draft zip has SHA-256 $sha, its .sha256 says $recorded" }
        Run { gh attestation verify $draftZip --repo $repo --signer-workflow "$repo/.github/workflows/release.yml" } 'attestation'
        $mine, $theirs = (Get-ZipManifest $zip), (Get-ZipManifest $draftZip)
        $names = @($mine.Keys) + @($theirs.Keys) | Where-Object { $_ -ne 'mediaopti.exe' } | Sort-Object -Unique
        $differ = @($names | Where-Object { $mine[$_] -ne $theirs[$_] })
        if ($differ -or -not $theirs['mediaopti.exe']) { throw "the draft differs from the local zip in: $($differ -join ', ')" }
        # The .pdb is never published: with it, the raw addresses of a user's crash-*.txt report
        # give file and line.
        $symbols = Join-Path $root 'dist\symbols'
        Run { gh run download $runId --repo $repo --name mediaopti-symbols --dir $published } 'downloading the symbols'
        New-Item -ItemType Directory -Force $symbols | Out-Null
        Copy-Item (Join-Path $published 'mediaopti.pdb') (Join-Path $symbols "mediaopti-$Version.pdb")

        Step 'Publish'
        # The notes go in before publishing, so a published release already has them.
        $release = (Run { gh release view "v$Version" --repo $repo --json isDraft } 'reading the draft') | ConvertFrom-Json
        if ($release.isDraft) {
            Run { gh release edit "v$Version" --repo $repo --notes-file $Notes } 'setting the notes'
            Run { gh release edit "v$Version" --repo $repo --draft=false --latest } 'publishing'
        }
        # Read in PowerShell, not with a jq filter: Windows PowerShell 5.1 strips the double quotes
        # inside a native argument, and the filter's string literal broke (3.7.0).
        $assets = ((Run { gh release view "v$Version" --repo $repo --json assets } 'reading the release') | ConvertFrom-Json).assets
        $digest = "$(($assets | Where-Object { $_.name -eq "mediaopti-$Version-win64.zip" }).digest)".Trim()
        if ($digest -ne "sha256:$sha") { throw "published digest $digest differs from the checked draft (sha256:$sha)" }
        Remove-Item $stateFile
        Write-Host "Released $Version (sha256:$sha)" -ForegroundColor Green
    } catch {
        Write-Host "Stopped after the release commit. Once the cause is gone, the same command plus -Resume goes on from here." -ForegroundColor Yellow
        throw
    }
}

if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "version must look like 3.0.13" }
if (-not (Test-Path $Notes)) { throw "notes file not found: $Notes" }
$notesText = Get-Content $Notes -Raw
if ($notesText -notmatch "mediaopti-$([regex]::Escape($Version))-win64\.zip") { throw "the notes don't name mediaopti-$Version-win64.zip" }

$releaseBranch = "release/$Version"
$stateFile = Join-Path $root "dist\release-$Version.json"
$zip = Join-Path $root "dist\mediaopti-$Version-win64.zip"

if ($Resume) {
    if (-not $Publish) { throw '-Resume goes on with a -Publish run: pass both' }
    Step "Resume $Version"
    if (-not (Test-Path $stateFile)) { throw "nothing to resume: $stateFile not found (run without -Resume)" }
    $state = Get-Content $stateFile -Raw | ConvertFrom-Json
    if ($state.version -ne $Version) { throw "$stateFile is for $($state.version)" }
    $releaseCommit = if ($state.commit) { $state.commit } else { Find-ReleaseCommit $state }
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $state.zipSha256) { throw "$zip is not the zip that was checked" }
    $dirty = @(Run { git status --porcelain } 'git status')
    if ($dirty) { throw "uncommitted changes: $($dirty -join ', ')" }
    $branch = (git rev-parse --abbrev-ref HEAD).Trim()
    if ($branch -notin 'main', $releaseBranch) { throw "on $branch, not main or $releaseBranch" }
    Run { git fetch --quiet origin } 'git fetch'
    Write-Host "Release commit $releaseCommit, checked in the earlier run."
    Complete-Release
    return
}

# Every test must really run here: one that lacks a tool fails, unless a skip was asked for.
$skips = @(Get-ChildItem Env:MEDIAOPTI_SKIP_* | ForEach-Object { $_.Name })
if ($skips) { throw "a release runs every test: remove $($skips -join ', ')" }

Step 'Working tree'
if (Test-Path $stateFile) {
    throw "an earlier run for $Version stopped after its checks: add -Resume to go on with it. To start over instead, close its pull request, delete $releaseBranch here and on origin, and delete $stateFile"
}
$branch = (git rev-parse --abbrev-ref HEAD).Trim()
if ($branch -ne 'main') { throw "on $branch, not main" }
$changelogs = 'CHANGELOG.md', 'CHANGELOG.pt-BR.md'
$other = @(git status --porcelain | ForEach-Object { $_.Substring(3) } | Where-Object { $_ -notin $changelogs })
if ($other) { throw "uncommitted changes outside the changelogs: $($other -join ', ')" }
if ($Publish) {
    foreach ($log in $changelogs) {
        if ((Get-Content $log -Raw) -notmatch "(?m)^## \[$([regex]::Escape($Version))\] - \d{4}-\d{2}-\d{2}") {
            throw "$log has no '## [$Version] - <date>' section"
        }
    }
}
Run { git fetch --quiet origin } 'git fetch'
if ((git rev-list --count HEAD..origin/main).Trim() -ne '0') { throw 'origin/main has commits this copy lacks: pull first' }
if (git tag --list "v$Version") { throw "v$Version already exists" }
if (Get-RemoteCommit "refs/tags/v$Version") { throw "v$Version already exists on origin" }
if (Get-RemoteCommit "refs/heads/$releaseBranch") { throw "$releaseBranch already exists on origin" }
$current = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if ([version]$Version -le [version]$current) { throw "$Version is not newer than $current" }

Step 'Control characters'
$bad = git ls-files '*.rs' '*.slint' '*.md' '*.ps1' '*.py' '*.sh' '*.toml' '*.json' '*.yml' '*.po' '*.txt' | ForEach-Object {
    if ([IO.File]::ReadAllText((Join-Path $root $_)) -match '[\x00-\x08\x0b\x0c\x0e-\x1f]') { $_ }
}
if ($bad) { throw "control characters in: $($bad -join ', ')" }

if (-not $SkipToolCheck) {
    Step 'Tools'
    $report = & (Join-Path $PSScriptRoot 'check-tools.ps1') 6>&1 | Out-String
    Write-Host $report.Trim()
    if ($report -notmatch 'Every packaged tool is at its latest version') {
        throw 'a packaged tool has a newer version (update and test it) or could not be checked (see above); -SkipToolCheck goes on anyway'
    }
}

Step 'Tools bundle'
$pin = Get-Content (Join-Path $root 'tools-bundle.json') -Raw | ConvertFrom-Json
Run { & (Join-Path $PSScriptRoot 'package.ps1') -MakeToolsBundle } 'packing the local tools'
$local = Get-Content (Join-Path $root 'dist\tools-bundle.json') -Raw | ConvertFrom-Json
$names = @($pin.files.PSObject.Properties.Name) + @($local.files.PSObject.Properties.Name) | Sort-Object -Unique
$differ = @($names | Where-Object { $pin.files.$_ -ne $local.files.$_ })
if ($differ) {
    throw "the tools here differ from the pinned bundle $($pin.tag) in: $($differ -join ', '). Test and publish a new bundle (scripts/tools-bundle.ps1 -Publish, then commit tools-bundle.json), or put the pinned tools back"
}
$bundle = Join-Path $root "dist\bundle\$($pin.asset)"
if (-not (Test-Path $bundle) -or (Get-FileHash $bundle -Algorithm SHA256).Hash.ToLowerInvariant() -ne $pin.sha256) {
    Run { gh release download $pin.tag --repo $repo --pattern $pin.asset --dir (Join-Path $root 'dist\bundle') --clobber } 'downloading the tools bundle'
}
Write-Host "The tools here are the files of $($pin.tag)."

Step "Version $current -> $Version"
$toml = Get-Content Cargo.toml -Raw
$toml = ([regex]'(?m)^version = ".+"').Replace($toml, "version = `"$Version`"", 1)
[IO.File]::WriteAllText((Join-Path $root 'Cargo.toml'), $toml, (New-Object Text.UTF8Encoding $false))
try {
    Step 'Clippy'
    Run { cargo clippy --all-targets -- -D warnings } 'clippy'
    Step 'Tests'
    Run { cargo test } 'tests'
    Step 'Dependency audit'
    if (-not (Get-Command cargo-audit -ErrorAction SilentlyContinue)) { throw 'cargo-audit not found: cargo install cargo-audit --locked' }
    Run { cargo audit } 'cargo audit'
    Step 'Package (local copy, for inspection)'
    # The published zip is built by release.yml from the tag, with the same bundle.
    Run { & (Join-Path $PSScriptRoot 'package.ps1') -ToolsBundle $bundle } 'package'
    if (-not (Test-Path $zip)) { throw "$zip was not made" }
    Write-Host "$zip  sha256:$((Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant())"

    if (-not $Publish) {
        Write-Host 'Dry run: nothing committed or published (Cargo.toml and Cargo.lock put back).' -ForegroundColor Yellow
        return
    }

    Step 'Release commit'
    Run { git switch -q -c $releaseBranch } 'git switch'
    Run { git add Cargo.toml Cargo.lock @changelogs } 'git add'
    # From here on -Resume can take over: what was checked is this commit and this zip. Noted before
    # the commit too, by its files and parent, so that a stop right after it can also be resumed.
    $state = @{
        version = $Version
        zipSha256 = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
        base = Run { git rev-parse HEAD } 'git rev-parse'
        tree = Run { git write-tree } 'git write-tree'
    }
    Save-State $state
    try { Run { git commit -q -m "chore(release): $Version" } 'git commit' } catch { Remove-Item $stateFile; throw }
    $releaseCommit = Run { git rev-parse HEAD } 'git rev-parse'
    $state.commit = $releaseCommit
    Save-State $state
    Complete-Release
}
finally {
    if (-not $Publish -or (git status --porcelain Cargo.toml)) {
        git checkout -q HEAD -- Cargo.toml Cargo.lock
    }
}

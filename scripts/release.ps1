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
# A pushed tag cannot be moved or deleted (ruleset): if a step after it fails, fix the cause and
# release the next patch version.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts/release.ps1 -Version 3.0.13 -Notes <notes.md> [-Publish]
# The notes are markdown ("## What's new" ... "## Install"); see earlier releases.

param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Notes,
    [switch]$Publish,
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

if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "version must look like 3.0.13" }
if (-not (Test-Path $Notes)) { throw "notes file not found: $Notes" }
$notesText = Get-Content $Notes -Raw
if ($notesText -notmatch "mediaopti-$([regex]::Escape($Version))-win64\.zip") { throw "the notes don't name mediaopti-$Version-win64.zip" }

Step 'Working tree'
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
if (git ls-remote --tags origin "v$Version") { throw "v$Version already exists on origin" }
$releaseBranch = "release/$Version"
if (git ls-remote --heads origin $releaseBranch) { throw "$releaseBranch already exists on origin" }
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
    # Every test must really run here: one that would skip (a missing tool) fails instead.
    $env:MEDIAOPTI_REQUIRE_TOOLS = '1'
    try { Run { cargo test } 'tests' } finally { Remove-Item Env:MEDIAOPTI_REQUIRE_TOOLS }
    Step 'Dependency audit'
    if (-not (Get-Command cargo-audit -ErrorAction SilentlyContinue)) { throw 'cargo-audit not found: cargo install cargo-audit --locked' }
    Run { cargo audit } 'cargo audit'
    Step 'Package (local copy, for inspection)'
    # The published zip is built by release.yml from the tag, with the same bundle.
    Run { & (Join-Path $PSScriptRoot 'package.ps1') -ToolsBundle $bundle } 'package'
    $zip = Join-Path $root "dist\mediaopti-$Version-win64.zip"
    if (-not (Test-Path $zip)) { throw "$zip was not made" }
    Write-Host "$zip  sha256:$((Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant())"

    if (-not $Publish) {
        Write-Host 'Dry run: nothing committed or published (Cargo.toml and Cargo.lock put back).' -ForegroundColor Yellow
        return
    }

    Step 'Release pull request'
    Run { git switch -q -c $releaseBranch } 'git switch'
    Run { git add Cargo.toml Cargo.lock @changelogs } 'git add'
    Run { git commit -q -m "chore(release): $Version" } 'git commit'
    $releaseCommit = (git rev-parse HEAD).Trim()
    Run { git push -q -u origin $releaseBranch } 'git push'
    Run { gh pr create --base main --head $releaseBranch --title "chore(release): $Version" --body "Version bump and changelog for $Version, merged by scripts/release.ps1 once CI passes." } 'gh pr create'
    # The checks show up a few seconds after the pull request opens.
    for ($i = 0; $i -lt 24 -and -not (gh pr checks $releaseBranch 2>$null); $i++) { Start-Sleep -Seconds 5 }
    Run { gh pr checks $releaseBranch --watch --fail-fast } 'CI on the release pull request'
    Run { gh pr merge $releaseBranch --merge } 'gh pr merge'
    Run { git switch -q main } 'git switch main'
    Run { git pull -q --ff-only origin main } 'git pull'
    # The zip was built from the release commit: the merge must not have brought anything else.
    Run { git diff --quiet $releaseCommit HEAD } 'main differs from the release commit (another change was merged meanwhile): check'
    $mergeCommit = (git rev-parse HEAD).Trim()
    Run { git branch -q -d $releaseBranch } 'git branch -d'
    Run { git push -q origin --delete $releaseBranch } 'delete the release branch'

    Step "Tag v$Version and release.yml"
    Run { git tag -a "v$Version" $mergeCommit -m "mediaopti $Version" } 'git tag'
    Run { git push -q origin "v$Version" } 'git push of the tag'
    $runId = $null
    for ($i = 0; $i -lt 24 -and -not $runId; $i++) {
        Start-Sleep -Seconds 5
        $runId = gh run list --repo $repo --workflow release.yml --branch "v$Version" --limit 1 --json databaseId -q '.[0].databaseId'
    }
    if (-not $runId) { throw "release.yml did not start for v$Version" }
    Run { gh run watch $runId --repo $repo --exit-status } "release.yml (run $runId)"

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
    Run { gh release edit "v$Version" --repo $repo --notes-file $Notes } 'setting the notes'
    Run { gh release edit "v$Version" --repo $repo --draft=false --latest } 'publishing'
    # Read in PowerShell, not with a jq filter: Windows PowerShell 5.1 strips the double quotes
    # inside a native argument, and the filter's string literal broke (3.7.0).
    $assets = (gh release view "v$Version" --repo $repo --json assets | ConvertFrom-Json).assets
    $digest = "$(($assets | Where-Object { $_.name -eq "mediaopti-$Version-win64.zip" }).digest)".Trim()
    if ($digest -ne "sha256:$sha") { throw "published digest $digest differs from the checked draft (sha256:$sha)" }
    Write-Host "Released $Version (sha256:$sha)" -ForegroundColor Green
}
finally {
    if (-not $Publish -or (git status --porcelain Cargo.toml)) {
        git checkout -- Cargo.toml Cargo.lock 2>$null
    }
}

#Requires -Version 7.0
# Packs the tools this machine tests with (Scoop and bin\: ffmpeg, the image, audio and PDF
# tools; never pingo or beeim) into the pinned tools bundle that release.yml packages with the
# app it builds from the tag (docs/adr/0010-release-built-from-tag.md).
#
# Without -Publish: builds dist/mediaopti-tools-<date>.zip and dist/tools-bundle.json, to look
# at. With -Publish: also uploads the zip as the only asset of a `tools-<date>` prerelease (never
# "latest", so the app's updater never sees it), checks the SHA-256 GitHub reports against the
# local zip, and writes tools-bundle.json at the repository root. Commit that file through a
# pull request; the next release packages this bundle.
#
# Make a new bundle after a tool changes (scripts/check-tools.ps1), once the full tests and a
# real-file check passed with it.
#
# Usage: pwsh -File scripts/tools-bundle.ps1 [-Publish]

param([switch]$Publish)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

& (Join-Path $PSScriptRoot 'package.ps1') -MakeToolsBundle
$candidate = Join-Path $root 'dist\tools-bundle.json'
$pin = Get-Content $candidate -Raw | ConvertFrom-Json
$zip = Join-Path $root "dist\$($pin.asset)"

$current = Join-Path $root 'tools-bundle.json'
if (Test-Path $current) {
    $old = Get-Content $current -Raw | ConvertFrom-Json
    $changed = @($pin.files.PSObject.Properties | Where-Object { $old.files.($_.Name) -ne $_.Value } | ForEach-Object Name)
    $removed = @($old.files.PSObject.Properties.Name | Where-Object { -not $pin.files.$_ })
    if (-not $changed -and -not $removed) { Write-Host "Same files as the pinned bundle $($old.tag): nothing to publish." -ForegroundColor Yellow; return }
    Write-Host "Changed or new: $($changed -join ', ')"
    if ($removed) { Write-Host "Removed: $($removed -join ', ')" }
}

if (-not $Publish) {
    Write-Host 'Dry run: nothing uploaded and tools-bundle.json unchanged.' -ForegroundColor Yellow
    return
}

if (gh release view $pin.tag --json tagName 2>$null) { throw "release $($pin.tag) already exists" }
$notes = @"
Tools bundle for building mediaopti releases (not an app release: download mediaopti from the latest release).

The ffmpeg, image, audio and PDF tools that release.yml packages with mediaopti.exe, unmodified, with their licences; versions and sources in THIRD-PARTY.txt. pingo and beeim are not included (they may not be redistributed).

SHA-256 of $($pin.asset): ``$($pin.sha256)``
"@
gh release create $pin.tag $zip --prerelease --latest=false --target main --title "Tools bundle $($pin.tag.Substring(6))" --notes $notes
if ($LASTEXITCODE -ne 0) { throw 'gh release create failed' }
$digest = (gh release view $pin.tag --json assets -q ".assets[] | select(.name == `"$($pin.asset)`") | .digest").Trim()
if ($digest -ne "sha256:$($pin.sha256)") { throw "published digest $digest differs from the local zip (sha256:$($pin.sha256))" }
Copy-Item $candidate $current -Force
Write-Host "Published $($pin.tag) and wrote tools-bundle.json: commit it through a pull request." -ForegroundColor Green

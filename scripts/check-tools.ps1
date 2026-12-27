# Lists the tools that have a newer version than the one the next release would package.
# Run before scripts/package.ps1; after updating a tool, run the tests and a real-file check
# (CLAUDE.md) before releasing, because the app's settings were measured with these versions;
# then publish a new tools bundle (scripts/tools-bundle.ps1 -Publish) for release.yml.
#
# A check that could not be made (no network, a rate limit, a tool missing) is listed and
# counts as "not checked": the closing line release.ps1 waits for is printed only when every
# tool was really compared.
#
# GitHub is asked through gh, signed in: without a sign-in it allows 60 requests an hour per
# address, shared with everything else on the network.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts/check-tools.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$outdated = 0
$unchecked = @()
function Get-GitHub([string]$Path) {
    $json = gh api $Path
    if ($LASTEXITCODE -ne 0) { throw "gh api $Path failed: $json" }
    $json | ConvertFrom-Json
}

# Scoop: oxipng, ect, mozjpeg, gifsicle, libjxl (ssimulacra2), flac, 7zip, qpdf, mupdf.
$apps = 'oxipng', 'ect', 'mozjpeg', 'gifsicle', 'libjxl', 'flac', '7zip', 'qpdf', 'mupdf'
# Refreshes the buckets; without it `scoop status` compares with old versions.
# (git writes to stderr: with 'Stop' its first line there would end the script.)
$refresh = & { $ErrorActionPreference = 'Continue'; scoop update *>&1 | Out-String }
$failure = [regex]::Match($refresh, '(?m)^(git\.exe : )?(ERROR|fatal:).*$')
if ($LASTEXITCODE -ne 0 -or $failure.Success) { $unchecked += "Scoop buckets ($($failure.Value.Trim()))" }
$installed = @(scoop list 6>$null | ForEach-Object { $_.Name })
foreach ($a in $apps) { if ($installed -notcontains $a) { $unchecked += "$a (not installed with Scoop)" } }
$status = scoop status 6>$null | Where-Object { $apps -contains $_.Name }
foreach ($s in $status) {
    Write-Host ("Scoop: {0} {1} -> {2} (scoop update {0})" -f $s.Name, $s.'Installed Version', $s.'Latest Version') -ForegroundColor Yellow
    $outdated++
}

# Pinned downloads in fetch-tools.ps1.
$fetch = Get-Content (Join-Path $PSScriptRoot 'fetch-tools.ps1') -Raw
$optivorbis = [regex]::Match($fetch, 'OptiVorbis/releases/download/v([\d.]+)/').Groups[1].Value
try {
    $latest = (Get-GitHub 'repos/OptiVorbis/OptiVorbis/releases/latest').tag_name.TrimStart('v')
    if ($latest -ne $optivorbis) {
        Write-Host "OptiVorbis: $optivorbis -> $latest (fetch-tools.ps1; package.ps1 reads it from there)" -ForegroundColor Yellow
        $outdated++
    }
} catch { $unchecked += "OptiVorbis ($($_.Exception.Message))" }
# cjpegli is built from google/jpegli (scripts/build-jpegli.ps1): new commits on its main branch?
$versionsFile = Join-Path (Join-Path $root 'bin') 'versions.json'
$built = if (Test-Path $versionsFile) { (Get-Content $versionsFile -Raw | ConvertFrom-Json).cjpegli } else { $null }
try {
    $head = Get-GitHub 'repos/google/jpegli/commits/main'
    $sha = $head.sha.Substring(0, 8)
    if (-not $built -or $built -notmatch $sha) {
        Write-Host "jpegli: built $built, main is $sha ($($head.commit.committer.date.ToString().Substring(0, 10))) - check its commits, then scripts/build-jpegli.ps1" -ForegroundColor Yellow
        $outdated++
    }
    $releases = Get-GitHub 'repos/google/jpegli/releases'
    if (@($releases).Count -gt 0) { Write-Host "jpegli now publishes releases ($(@($releases)[0].tag_name)): a build could be pinned to one" -ForegroundColor Yellow }
} catch { $unchecked += "jpegli ($($_.Exception.Message))" }

# FFmpeg (gyan.dev essentials build, fetch-ffmpeg.ps1).
$ffmpeg = Join-Path $root 'bin\ffmpeg.exe'
if (Test-Path $ffmpeg) {
    $have = [regex]::Match((& $ffmpeg -version 2>&1 | Select-Object -First 1), 'version ([\d.]+)').Groups[1].Value
    $gyan = "$(curl.exe -sSf https://www.gyan.dev/ffmpeg/builds/release-version)".Trim()
    if ($LASTEXITCODE -ne 0 -or $gyan -notmatch '^[\d.]+$') {
        $unchecked += 'FFmpeg (gyan.dev did not give a version)'
    } elseif ($gyan -ne $have) {
        Write-Host "FFmpeg: $have -> $gyan (delete bin\ffmpeg.exe and run fetch-ffmpeg.ps1)" -ForegroundColor Yellow
        $outdated++
    }
} else { $unchecked += 'FFmpeg (bin\ffmpeg.exe is missing)' }

# pingo and beeim are not packaged: the app itself looks for new versions (About > Tools).
foreach ($u in $unchecked) { Write-Host "Not checked: $u" -ForegroundColor Red }
if ($outdated -eq 0 -and $unchecked.Count -eq 0) { Write-Host 'Every packaged tool is at its latest version.' -ForegroundColor Green }

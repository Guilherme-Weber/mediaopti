# Builds the release app and packages it as a portable zip with ffmpeg and the redistributable
# tools (each in tools\<name>\ with its DLLs and licence):
#   dist/mediaopti-<version>-win64.zip
#
# Where the tools come from:
#   -ToolsBundle <zip>  the pinned tools bundle (tools-bundle.json: its release, name and
#                       SHA-256, checked here). This is how release.yml builds a release, and
#                       how release.ps1 builds its local copy for inspection.
#   (default)           Scoop (run scripts/fetch-tools.ps1 first) and bin\ (ffmpeg, cjpegli,
#                       OptiVorbis): for development.
#   -NoTools            only mediaopti.exe, ffmpeg and the licences.
# -MakeToolsBundle builds no app: it packs the default tools (everything in the release zip but
# mediaopti.exe and LICENSE) into dist/mediaopti-tools-<date>.zip and writes
# dist/tools-bundle.json with the SHA-256 of the zip and of every file in it
# (scripts/tools-bundle.ps1 publishes it).
#
# pingo and beeim may not be redistributed and are never packaged: on another PC,
# run fetch-tools.ps1 -NoScoop -Dest <folder>\tools to download them.
#
# Usage: pwsh -File scripts/package.ps1 [-ToolsBundle <zip> | -NoTools | -MakeToolsBundle]

param([switch]$NoTools, [string]$ToolsBundle, [switch]$MakeToolsBundle)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
if ([int]$NoTools.IsPresent + [int][bool]$ToolsBundle + [int]$MakeToolsBundle.IsPresent -gt 1) {
    throw '-NoTools, -ToolsBundle and -MakeToolsBundle exclude each other'
}

# SHA-256 of every file under $Dir, keyed by its path with forward slashes, sorted.
function Get-FileManifest([string]$Dir) {
    $files = [ordered]@{}
    Get-ChildItem $Dir -Recurse -File | ForEach-Object {
        $_.FullName.Substring($Dir.Length + 1).Replace('\', '/')
    } | Sort-Object -CaseSensitive | ForEach-Object {
        $files[$_] = (Get-FileHash (Join-Path $Dir $_) -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $files
}

# ffmpeg, its licence, the tools in tools\<name>\, THIRD-PARTY.txt and tools\versions.json,
# from Scoop and bin\.
function Copy-LocalTools([string]$Stage) {
    $bin = Join-Path $root 'bin'
    $ffmpeg = Join-Path $bin 'ffmpeg.exe'
    if (-not (Test-Path $ffmpeg)) { & (Join-Path $PSScriptRoot 'fetch-ffmpeg.ps1') }
    Copy-Item $ffmpeg $Stage
    # FFmpeg is GPL: its licence goes with it, always.
    $ffmpegLicense = Join-Path $bin 'ffmpeg-LICENSE.txt'
    if (-not (Test-Path $ffmpegLicense)) { throw "missing $ffmpegLicense (run scripts/fetch-ffmpeg.ps1)" }
    Copy-Item $ffmpegLicense $Stage
    if ($NoTools) { return }

    $scoop = Join-Path $env:USERPROFILE 'scoop\apps'
    # cjpegli's version as scripts/build-jpegli.ps1 recorded it; without a build it is libjxl
    # 0.11.2's (fetch-tools.ps1).
    # OptiVorbis' version is the one fetch-tools.ps1 downloads (one place to change it).
    $optivorbisVersion = [regex]::Match((Get-Content (Join-Path $PSScriptRoot 'fetch-tools.ps1') -Raw), 'OptiVorbis/releases/download/v([\d.]+)/').Groups[1].Value
    if (-not $optivorbisVersion) { throw 'the OptiVorbis version was not found in fetch-tools.ps1' }
    $jpegliVersion = 'libjxl 0.11.2'
    $binVersions = Join-Path $bin 'versions.json'
    if (Test-Path $binVersions) {
        $recorded = (Get-Content $binVersions -Raw | ConvertFrom-Json).cjpegli
        if ($recorded) { $jpegliVersion = $recorded }
    }
    # folder, licence, source, then (source file, packaged name) pairs; paths relative to the
    # Scoop app's "current" folder, or "bin:" for the project's bin folder.
    $tools = @(
        @{ dir = 'oxipng'; app = 'oxipng'; licence = 'MIT'; src = 'https://github.com/shssoichiro/oxipng'; files = @('oxipng.exe', 'LICENSE.txt') },
        @{ dir = 'ect'; app = 'ect'; licence = 'Apache-2.0'; src = 'https://github.com/fhanau/Efficient-Compression-Tool'; files = @('ect.exe') },
        @{ dir = 'mozjpeg'; app = 'mozjpeg'; licence = 'IJG / BSD-3-Clause / zlib'; src = 'https://github.com/mozilla/mozjpeg'
           files = @('cjpeg-static.exe=cjpeg.exe', 'djpeg-static.exe=djpeg.exe', 'jpegtran-static.exe=jpegtran.exe') },
        @{ dir = 'gifsicle'; app = 'gifsicle'; licence = 'GPL-2.0'; src = 'https://github.com/kohler/gifsicle'; files = @('gifsicle.exe') },
        @{ dir = 'libjxl'; app = 'libjxl'; licence = 'BSD-3-Clause'; src = 'https://github.com/libjxl/libjxl'
           files = @('bin\ssimulacra2.exe=ssimulacra2.exe', 'licenses\LICENSE.libjxl=LICENSE.txt') },
        # Built from google/jpegli by scripts/build-jpegli.ps1 (version in bin\versions.json).
        @{ dir = 'jpegli'; app = $null; version = $jpegliVersion; licence = 'BSD-3-Clause'; src = 'https://github.com/google/jpegli'
           files = @('bin:cjpegli.exe=cjpegli.exe', 'bin:jpegli-LICENSE.txt=LICENSE.txt') },
        @{ dir = 'flac'; app = 'flac'; licence = 'GPL-2.0 (flac tool), BSD-3-Clause (libFLAC)'; src = 'https://github.com/xiph/flac'; files = @('flac.exe', 'libFLAC.dll') },
        @{ dir = '7zip'; app = '7zip'; licence = 'LGPL-2.1 with the unRAR restriction'; src = 'https://www.7-zip.org'; files = @('7z.exe', '7z.dll', 'License.txt') },
        @{ dir = 'qpdf'; app = 'qpdf'; licence = 'Apache-2.0'; src = 'https://github.com/qpdf/qpdf'; files = @('bin\*.dll', 'bin\qpdf.exe=qpdf.exe') },
        @{ dir = 'mupdf'; app = 'mupdf'; licence = 'AGPL-3.0'; src = 'https://mupdf.com'; files = @('mutool.exe', 'COPYING.txt') },
        @{ dir = 'optivorbis'; app = $null; version = $optivorbisVersion; licence = 'AGPL-3.0'; src = 'https://github.com/OptiVorbis/OptiVorbis'; files = @('bin:optivorbis.exe=optivorbis.exe') }
    )
    $notice = @('Third-party tools in tools\ (unmodified binaries; source code at the addresses below).',
                'pingo and beeim (css-ig.net) are not included: they may not be redistributed.', '')
    # Each packaged program's version, for the About page (some print none themselves).
    $versions = [ordered]@{}
    foreach ($t in $tools) {
        $to = Join-Path $Stage "tools\$($t.dir)"
        New-Item -ItemType Directory -Force $to | Out-Null
        $tv = "$($t.version)"
        if ($t.app) {
            $appDir = Join-Path $scoop "$($t.app)\current"
            if (-not (Test-Path $appDir)) { throw "$($t.app) is not installed (run scripts/fetch-tools.ps1)" }
            $manifest = Join-Path $appDir 'scoop-manifest.json'
            if (Test-Path $manifest) { $tv = (Get-Content $manifest -Raw | ConvertFrom-Json).version }
        }
        foreach ($f in $t.files) {
            $from, $as = $f -split '=', 2
            $base = if ($from.StartsWith('bin:')) { $from = $from.Substring(4); $bin } else { $appDir }
            $items = Get-ChildItem (Join-Path $base $from) -ErrorAction SilentlyContinue
            if (-not $items) { throw "missing $from for $($t.dir)" }
            foreach ($i in $items) {
                $target = if ($as) { Join-Path $to $as } else { Join-Path $to $i.Name }
                Copy-Item $i.FullName $target
                if ($target.EndsWith('.exe')) {
                    $exe = [IO.Path]::GetFileNameWithoutExtension($target)
                    $versions[$exe] = $tv
                }
            }
        }
        $notice += "$($t.dir) $tv - $($t.licence) - $($t.src)"
        # Copyleft tools: where the source of the very version shipped is.
        if ($t.licence -match 'GPL') { $notice += "    source code of $($t.dir) $($tv): $($t.src) (release $tv)" }
    }
    $notice += 'FFmpeg (ffmpeg.exe) - see ffmpeg-LICENSE.txt - https://ffmpeg.org'
    # Written by hand, without a byte-order mark and with CRLF: Windows PowerShell and pwsh
    # then give the same bytes (their ConvertTo-Json and utf8 differ), so release.ps1 can
    # compare these files with the pinned bundle's.
    $utf8 = New-Object Text.UTF8Encoding $false
    [IO.File]::WriteAllText((Join-Path $Stage 'THIRD-PARTY.txt'), (($notice -join "`r`n") + "`r`n"), $utf8)
    $entries = foreach ($k in $versions.Keys) {
        $v = $versions[$k] -replace '\\', '\\' -replace '"', '\"'
        "    `"$k`": `"$v`""
    }
    [IO.File]::WriteAllText((Join-Path $Stage 'tools\versions.json'), "{`r`n$($entries -join ",`r`n")`r`n}`r`n", $utf8)
}

# The pinned tools bundle, checked against tools-bundle.json, unpacked into $Stage.
function Expand-ToolsBundle([string]$Zip, [string]$Stage) {
    $pin = Get-Content (Join-Path $root 'tools-bundle.json') -Raw | ConvertFrom-Json
    if ((Split-Path -Leaf $Zip) -ne $pin.asset) { throw "$Zip is not the pinned bundle $($pin.asset)" }
    $sha = (Get-FileHash $Zip -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($sha -ne $pin.sha256) { throw "$Zip has SHA-256 $sha, tools-bundle.json pins $($pin.sha256)" }
    Expand-Archive -Path $Zip -DestinationPath $Stage
    foreach ($forbidden in 'mediaopti.exe', 'LICENSE') {
        if (Test-Path (Join-Path $Stage $forbidden)) { throw "the tools bundle holds $forbidden" }
    }
}

$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value

if ($MakeToolsBundle) {
    $date = Get-Date -Format 'yyyy-MM-dd'
    $name = "mediaopti-tools-$date"
    $stage = Join-Path $root "dist\$name"
    $zip = Join-Path $root "dist\$name.zip"
    Remove-Item $stage, $zip -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $stage | Out-Null
    Copy-LocalTools $stage
    $files = Get-FileManifest $stage
    Compress-Archive -Path "$stage\*" -DestinationPath $zip
    Remove-Item $stage -Recurse -Force
    $pin = [ordered]@{
        tag    = "tools-$date"
        asset  = "$name.zip"
        sha256 = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
        files  = $files
    }
    $json = ($pin | ConvertTo-Json -Depth 3) -replace "`r?`n", "`n"
    [IO.File]::WriteAllText((Join-Path $root 'dist\tools-bundle.json'), "$json`n", (New-Object Text.UTF8Encoding $false))
    $sizeMb = [math]::Round((Get-Item $zip).Length / 1MB, 1)
    Write-Host "Created $zip ($sizeMb MB, $($files.Count) files) and dist\tools-bundle.json"
    return
}

# Paths of this machine (the user folder, holding Cargo's sources of the dependencies, and
# this checkout) are written into the executable for panic messages: replaced by neutral
# ones. A separate target folder keeps the everyday build's cache.
$profileDir = [Environment]::GetFolderPath('UserProfile')
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $profileDir '.cargo' }
$savedFlags, $savedTarget = $env:RUSTFLAGS, $env:CARGO_TARGET_DIR
$env:RUSTFLAGS = "--remap-path-prefix=$profileDir=~ --remap-path-prefix=$cargoHome=cargo --remap-path-prefix=$root=mediaopti"
$env:CARGO_TARGET_DIR = Join-Path $root 'target\package'
try {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
} finally {
    $env:RUSTFLAGS, $env:CARGO_TARGET_DIR = $savedFlags, $savedTarget
}
$exePath = Join-Path $root 'target\package\release\mediaopti.exe'
# Latin-1 by code page (Windows PowerShell 5.1 has no Encoding.Latin1).
$exeText = [System.Text.Encoding]::GetEncoding(28591).GetString([System.IO.File]::ReadAllBytes($exePath))
foreach ($private in @($profileDir, $root)) {
    $found = [regex]::Matches($exeText, [regex]::Escape($private), 'IgnoreCase').Count
    if ($found -gt 0) { throw "the executable still names $private ($found times)" }
}

$name = "mediaopti-$version-win64"
$stage = Join-Path $root "dist\$name"
$zip = Join-Path $root "dist\$name.zip"

Remove-Item $stage, $zip -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
if ($ToolsBundle) { Expand-ToolsBundle (Resolve-Path $ToolsBundle).Path $stage } else { Copy-LocalTools $stage }
Copy-Item $exePath $stage
Copy-Item (Join-Path $root 'LICENSE') $stage

Compress-Archive -Path "$stage\*" -DestinationPath $zip
Remove-Item $stage -Recurse -Force
$sizeMb = [math]::Round((Get-Item $zip).Length / 1MB, 1)
Write-Host "Created $zip ($sizeMb MB)"

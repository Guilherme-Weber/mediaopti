#Requires -Version 7.0
<#
.SYNOPSIS
Runs the current tree and a published version on copies of the same files and compares what
each one wrote.

.DESCRIPTION
Before a release: catches a change in results the tests did not predict. Both versions run
the engine through the opt-in test `real_folder_run` (no window; the author's AV1 NVENC video
settings and mediaopti's defaults otherwise), each on its own fresh copy of -Sample with its
own empty history, so neither sees the other's work.

1. The baseline tag is checked out in a temporary git worktree under -Work; its `bin\`
   is a junction to this checkout's, so both sides use the same tools and ffmpeg.
2. Each side's test executable is built in release mode (separate target folders).
3. -Sample is copied to -Work\<side>\files (robocopy /MIR) and the test runs on it; the
   originals it replaces go to "files (originals)".
4. Every file of both result folders is hashed. A PDF that differs only in its trailer /ID
   (qpdf renews it on every write) counts as identical.

Exit code 0 when both sides wrote the same files, 1 when anything differs, 2 on a setup
error. The report goes to -Work\regression-report.txt. -Work is emptied first except the
target folders (kept to make the next run faster).

Never point -Sample at real files: it is only read, but use copies anyway, and -Work must be
outside it.

.EXAMPLE
pwsh -File scripts/regression.ps1 -Sample D:\mediaopti-sample -Work D:\mediaopti-regression
pwsh -File scripts/regression.ps1 -Baseline v3.6.2 -Sample D:\sample -Work D:\regression
#>
param(
    [string]$Baseline,
    [Parameter(Mandatory)][string]$Sample,
    [Parameter(Mandatory)][string]$Work,
    # Settings of the run (`MEDIAOPTI_REAL_IMAGES`): 0 off, 1 lossless, 2 lossy 93, 3 lossy 85, 4 lossy 80.
    [ValidateRange(0, 4)][int]$Images = 2
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Fail([string]$Text) { Write-Host $Text -ForegroundColor Red; exit 2 }
function Step([string]$Text) { Write-Host "== $Text" -ForegroundColor Cyan }

if (-not (Test-Path (Join-Path $root 'bin\ffmpeg.exe'))) { Fail 'bin\ffmpeg.exe is missing (scripts/fetch-ffmpeg.ps1)' }
$Sample = (Resolve-Path $Sample).Path.TrimEnd('\')
New-Item -ItemType Directory -Force $Work | Out-Null
$Work = (Resolve-Path $Work).Path.TrimEnd('\')
foreach ($p in $Sample, $Work) {
    if ($p -match '^[A-Za-z]:$') { Fail "$p is the root of a drive" }
}
if ($Work.StartsWith("$Sample\", 'OrdinalIgnoreCase') -or $Sample.StartsWith("$Work\", 'OrdinalIgnoreCase') -or $Work -eq $Sample) {
    Fail '-Work and -Sample must not contain each other'
}
if (-not (Get-ChildItem $Sample -File -Recurse | Select-Object -First 1)) { Fail "$Sample holds no files" }

if (-not $Baseline) { $Baseline = (git describe --tags --abbrev=0).Trim() }
git rev-parse --verify --quiet "refs/tags/$Baseline" | Out-Null
if ($LASTEXITCODE -ne 0) { Fail "tag $Baseline not found (git fetch --tags)" }
$head = (git rev-parse --short HEAD).Trim()
$dirty = [bool](git status --porcelain --untracked-files=no)

# Fresh work folders; the target folders stay (incremental builds).
Get-ChildItem $Work -Force | Where-Object { $_.Name -notin 'target-baseline', 'target-current' } |
    ForEach-Object {
        if ($_.Name -eq 'baseline-src') { git worktree remove --force $_.FullName 2>$null }
        if (Test-Path $_.FullName) { Remove-Item $_.FullName -Recurse -Force }
    }
git worktree prune

$src = Join-Path $Work 'baseline-src'
Step "Baseline $Baseline in a worktree"
git worktree add --detach --quiet $src $Baseline
if ($LASTEXITCODE -ne 0) { Fail 'git worktree add failed' }
New-Item -ItemType Junction -Path (Join-Path $src 'bin') -Target (Join-Path $root 'bin') | Out-Null

# Builds the test executable of `$dir` into `$target` and returns its path.
function Build-TestExe([string]$Dir, [string]$Target) {
    # From inside $Dir: rustup and Cargo read that version's rust-toolchain.toml and .cargo/.
    Push-Location $Dir
    try {
        $json = cargo test --release --locked --no-run --message-format=json --target-dir $Target 2>$null
    } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { Fail "the test build of $Dir failed (run it by hand to see why)" }
    $exe = $json | ForEach-Object { try { $_ | ConvertFrom-Json } catch { $null } } |
        Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'mediaopti' -and $_.profile.test -and $_.executable } |
        Select-Object -Last 1 -ExpandProperty executable
    if (-not $exe) { Fail "no test executable for $Dir" }
    $exe
}

# Runs one side on its own copy of the sample; returns the engine's summary line.
function Invoke-Side([string]$Name, [string]$Exe) {
    $files = Join-Path $Work "$Name\files"
    $data = Join-Path $Work "$Name\data"
    New-Item -ItemType Directory -Force $files, $data | Out-Null
    robocopy $Sample $files /MIR /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { Fail "robocopy into $files failed ($LASTEXITCODE)" }
    $env:MEDIAOPTI_REAL_DIR = $files
    $env:MEDIAOPTI_REAL_DATA = $data
    $env:MEDIAOPTI_REAL_IMAGES = "$Images"
    try {
        $log = Join-Path $Work "$Name\run.log"
        # Release builds use the Windows GUI subsystem (main.rs), so `&` would neither wait for
        # the test executable nor set $LASTEXITCODE: start it and wait explicitly.
        $run = Start-Process -FilePath $Exe -Wait -PassThru -NoNewWindow `
            -RedirectStandardOutput $log -RedirectStandardError "$log.err" `
            -ArgumentList '--ignored', '--exact', '--nocapture', '--test-threads', '1',
                'engine_tests::real::real_folder_run'
        if ($run.ExitCode -ne 0) { Fail "the $Name run failed (exit $($run.ExitCode)): see $log" }
    } finally {
        Remove-Item Env:MEDIAOPTI_REAL_DIR, Env:MEDIAOPTI_REAL_DATA, Env:MEDIAOPTI_REAL_IMAGES -ErrorAction SilentlyContinue
    }
    $summary = Select-String -Path $log -Pattern '^== ' | Select-Object -Last 1
    if (-not $summary) { Fail "the $Name run printed no summary: see $log" }
    $summary.Line
}

# Relative path -> SHA-256 of every file the run left (results and set-aside originals).
function Get-Hashes([string]$Name) {
    $map = @{}
    foreach ($dir in 'files', 'files (originals)') {
        $base = Join-Path $Work "$Name\$dir"
        if (-not (Test-Path $base)) { continue }
        Get-ChildItem $base -File -Recurse -Force | ForEach-Object {
            $rel = "$dir\" + [IO.Path]::GetRelativePath($base, $_.FullName)
            $map[$rel] = (Get-FileHash $_.FullName -Algorithm SHA256).Hash
        }
    }
    $map
}

# Whether two PDFs differ only in their trailer /ID (qpdf writes a new one every time).
function Test-SameButId([string]$A, [string]$B) {
    $latin1 = [Text.Encoding]::Latin1
    $pattern = '/ID\s*\[\s*<[0-9A-Fa-f]*>\s*<[0-9A-Fa-f]*>\s*\]'
    $ta = [regex]::Replace($latin1.GetString([IO.File]::ReadAllBytes($A)), $pattern, '/ID[]')
    $tb = [regex]::Replace($latin1.GetString([IO.File]::ReadAllBytes($B)), $pattern, '/ID[]')
    $ta -ceq $tb
}

Step 'Build the baseline test executable'
$baselineExe = Build-TestExe $src (Join-Path $Work 'target-baseline')
Step 'Build the current test executable'
$currentExe = Build-TestExe $root (Join-Path $Work 'target-current')

Step "Run $Baseline"
$baselineSummary = Invoke-Side 'baseline' $baselineExe
Step "Run the current tree ($head$(if ($dirty) { ' + uncommitted changes' }))"
$currentSummary = Invoke-Side 'current' $currentExe

Step 'Compare'
$a = Get-Hashes 'baseline'
$b = Get-Hashes 'current'
$differences = [Collections.Generic.List[string]]::new()
$idOnly = 0
foreach ($rel in (@($a.Keys) + @($b.Keys) | Sort-Object -Unique)) {
    if (-not $b.ContainsKey($rel)) { $differences.Add("only in $($Baseline): $rel"); continue }
    if (-not $a.ContainsKey($rel)) { $differences.Add("only in current: $rel"); continue }
    if ($a[$rel] -eq $b[$rel]) { continue }
    $pa = Join-Path $Work "baseline\$rel"
    $pb = Join-Path $Work "current\$rel"
    if ($rel -like '*.pdf' -and (Test-SameButId $pa $pb)) { $idOnly++; continue }
    $differences.Add("differs: $rel ($((Get-Item $pa).Length) -> $((Get-Item $pb).Length) bytes)")
}

# The summaries without the elapsed time, which always differs.
$counts = { param($line) $line -replace '^== [\d.]+s \| ', '' }
$report = @(
    "mediaopti regression: $Baseline vs $head$(if ($dirty) { ' + uncommitted changes' })"
    "sample: $Sample, images setting $Images; the baseline left $($a.Count) files (results and set-aside originals)"
    "baseline: $baselineSummary"
    "current:  $currentSummary"
    "PDFs identical but for their /ID: $idOnly"
    ''
)
if ((& $counts $baselineSummary) -ne (& $counts $currentSummary)) {
    $report += 'The run summaries differ (counts or space saved).'
}
if ($differences.Count) {
    $report += "$($differences.Count) file difference(s):"
    $report += $differences
} else {
    $report += 'Every file is identical.'
}
$reportPath = Join-Path $Work 'regression-report.txt'
$report | Set-Content $reportPath -Encoding utf8
$report | ForEach-Object { Write-Host $_ }

git worktree remove --force $src
$same = $differences.Count -eq 0 -and (& $counts $baselineSummary) -eq (& $counts $currentSummary)
if ($same) { Write-Host 'No regression.' -ForegroundColor Green; exit 0 }
Write-Host "Differences found: $reportPath" -ForegroundColor Yellow
exit 1

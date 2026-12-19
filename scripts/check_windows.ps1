<#
.SYNOPSIS
scripts/check.sh's Rust and Python checks on Windows: clippy, cargo test, then per Python a build, the unit tests and
the conformance suite against oxide.

.DESCRIPTION
Runs everything even after a failure and lists what failed at the end. Each unit test file gets a pytest of its own,
because on Windows a test that times out ends its whole pytest process, which would hide every file after it. Full
output goes to target\check-windows\<python>\<step>.log; the console shows one line per step, and the failures' ends.

    pwsh -NoProfile -File scripts\check_windows.ps1 [-Pythons 3.14,3.14t,3.15,3.15t] [-NoRust]
#>
param([string]$Pythons = '3.14,3.14t,3.15,3.15t', [switch]$NoRust)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
Set-Location (Split-Path $PSScriptRoot)
$envs = @{ '3.14' = 'venv'; '3.14t' = '.venv-ft'; '3.15' = '.venv-315'; '3.15t' = '.venv-315t' }
$failed = [System.Collections.Generic.List[string]]::new()

# Runs a command with its output in a log. Pytest's exit code 5, no tests to run (a file whose tests are all slow, or
# skip here), counts as a pass.
function Step([string]$Group, [string]$Name, [scriptblock]$Command) {
    $folder = Join-Path 'target\check-windows' $Group
    New-Item -ItemType Directory -Force $folder | Out-Null
    $log = Join-Path $folder "$Name.log"
    $global:LASTEXITCODE = 0
    & $Command *> $log
    $code = $global:LASTEXITCODE
    $last = Get-Content $log -Tail 1
    if ($code -eq 0 -or $code -eq 5) { Write-Host "ok    $Group $Name  $last"; return }
    $failed.Add("$Group $Name")
    Write-Host "FAIL  $Group $Name (exit $code), from ${log}:" -ForegroundColor Red
    Get-Content $log | Where-Object { $_ -notmatch '^(SKIPPED|XFAIL)' } | Select-Object -Last 40 | Write-Host
}

Write-Host "commit $(git log -1 --format='%h %s' | ForEach-Object { $_.Substring(0, [Math]::Min(90, $_.Length)) })"
if (-not $NoRust) {
    $env:PYO3_PYTHON = uv python find --managed-python --no-project --system 3.14
    Step 'rust' 'clippy' { cargo clippy --all-targets -- -D warnings }
    Step 'rust' 'test' { cargo test --no-fail-fast }
    Remove-Item Env:PYO3_PYTHON
}

New-Item -ItemType Directory -Force 'target\check-windows' | Out-Null
$requirements = 'target\check-windows\requirements.txt'
Step 'setup' 'export' {
    uv export --quiet --locked --no-hashes --no-emit-project --group django --format requirements-txt -o $requirements
}
$smoke = 'import sys, diskcache_oxide as d; assert d.sqlite_version() == d.BUNDLED_SQLITE_VERSION; ' +
    'print(sys.version.split()[0], d.__version__, d.sqlite_version())'
foreach ($python in $Pythons.Split(',')) {
    $folder = $envs[$python]
    if (-not $folder) { throw "unknown Python $python" }
    # The full path: PowerShell can read a relative venv\Scripts\python.exe as a command in a module named venv.
    $exe = Join-Path $PWD "$folder\Scripts\python.exe"
    if (-not (Test-Path $exe)) { Step $python 'venv' { uv venv --managed-python --python $python $folder } }
    Step $python 'dependencies' { uv pip install --python $exe -r $requirements }
    Step $python 'build' { uv pip install --python $exe --no-deps --reinstall-package diskcache-oxide -e . }
    Step $python 'import' { & $exe -W error -c $smoke }
    foreach ($file in Get-ChildItem tests\unit\test_*.py) {
        Step $python $file.BaseName { & $exe -m pytest -q "tests/unit/$($file.Name)" }
    }
    Step $python 'conformance' { & $exe -m pytest -q --backend=oxide tests/conformance }
}

if ($failed.Count) { Write-Host "`nFAILED: $($failed -join ', ')" -ForegroundColor Red; exit 1 }
Write-Host "`nALL PASSED" -ForegroundColor Green

<#
.SYNOPSIS
Profile-guided release wheels for Windows (win_amd64), into dist\. The port of build_pgo.sh (plan 25, step 6).

.DESCRIPTION
For each Python (default: 3.14 3.14t 3.15 3.15t): build instrumented, train on bench.baseline's workloads plus
bench.pgo_train in a throwaway venv, merge the profiles, rebuild with them, and put the wheel in dist\. Each
wheel is then installed into a fresh venv and smoke-tested (scripts\wheel_smoke.py, shared with build_pgo.sh).
Tool output goes to logs under the work dir, printed whole when a step fails. The GIL and free-threaded builds compile different
code, so each gets its own profile. As on Unix this optimizes the Rust code only; the bundled SQLite is C,
built by MSVC as in a normal release. Child processes run at BelowNormal priority (Windows has no nice).

    pwsh -NoProfile -File scripts\build_pgo.ps1 [3.14 3.14t 3.15 3.15t]
#>
# 7.2 or later: under 'Stop', older versions turn a native command's redirected stderr (cargo's progress) into an error.
#Requires -Version 7.2
param([Parameter(ValueFromRemainingArguments)][string[]]$Pythons)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
if (-not $Pythons) { $Pythons = @('3.14', '3.14t', '3.15', '3.15t') }

# The whole tree runs below normal priority, and children inherit it.
(Get-Process -Id $PID).PriorityClass = 'BelowNormal'

function Step([string]$What) { Write-Host "`n==> $What" }
function Check([string]$What) { if ($LASTEXITCODE -ne 0) { throw "$What failed ($LASTEXITCODE)" } }
# Runs a command with its output in a log, and prints the whole log if it fails.
function Logged([string]$Log, [scriptblock]$Command) {
    $global:LASTEXITCODE = 0
    & $Command *> $Log
    if ($LASTEXITCODE -ne 0) {
        Write-Host "`nfailed (exit $LASTEXITCODE), from ${Log}:" -ForegroundColor Red
        Get-Content $Log | Write-Host
        throw "failed: $Log"
    }
    Get-Content $Log -Tail 1
}
function Maturin { uvx --from 'maturin>=1.15,<2' maturin @args }

$work = Join-Path $PWD "target\pgo\Windows-$([Runtime.InteropServices.RuntimeInformation]::OSArchitecture)"
New-Item -ItemType Directory -Force $work, dist | Out-Null
$smoke = Join-Path $PWD 'scripts\wheel_smoke.py'

$toolchain = (rustup show active-toolchain).Split(' ')[0]
Logged "$work\rustup.log" { rustup component add llvm-tools --toolchain $toolchain } | Out-Null
$profdata = Get-ChildItem (Join-Path (rustc --print sysroot) 'lib\rustlib') -Recurse -Filter 'llvm-profdata.exe' |
    Select-Object -First 1 -ExpandProperty FullName
if (-not $profdata) { throw "llvm-profdata not found in $toolchain" }
# The inputs that float (maturin's range, MSVC, which builds SQLite and zstd), so a release's log says what built it.
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$msvc = if (Test-Path $vswhere) { & $vswhere -latest -products * -property catalog_productDisplayVersion } else { 'unknown' }
Step "inputs: $(Maturin --version), $(uv --version), $(rustc --version), Visual Studio $msvc"

$built = @()
foreach ($python in $Pythons) {
    $interpreter = uv python find --managed-python --no-project --system $python; Check "uv python find $python"
    $root = Join-Path $work $python
    if (Test-Path $root) { Remove-Item -Recurse -Force $root }
    New-Item -ItemType Directory -Force "$root\profiles", "$root\wheel", "$root\dist" | Out-Null

    Step "${python}: instrumented build"
    $env:CARGO_TARGET_DIR = "$work\target-generate"
    $env:RUSTFLAGS = "-Cprofile-generate=$root\profiles"
    Logged "$root\instrumented.log" { Maturin build --release --locked --interpreter $interpreter --out "$root\wheel" }

    Step "${python}: training"
    uv venv --quiet --managed-python --python $python "$root\venv"; Check 'uv venv'
    $venvPython = "$root\venv\Scripts\python.exe"
    $wheel = Get-ChildItem "$root\wheel\*.whl" | Select-Object -First 1 -ExpandProperty FullName
    uv pip install --quiet --python $venvPython $wheel 'diskcache==5.6.3' setproctitle pytest; Check 'uv pip install'
    $env:LLVM_PROFILE_FILE = "$root\profiles\train_%m_%p.profraw"
    & $venvPython -m bench.baseline --backend oxide --quick --out "$root\baseline.json" > $null; Check 'bench.baseline'
    & $venvPython -m bench.pgo_train; Check 'bench.pgo_train'
    Remove-Item Env:LLVM_PROFILE_FILE
    # Only the training runs: the instrumented build's build scripts and proc-macros drop default_*.profraw too.
    $profiles = Get-ChildItem "$root\profiles\train_*.profraw"
    if (-not $profiles) { throw "${python}: training wrote no profiles" }
    & $profdata merge -o "$root\merged.profdata" $profiles.FullName; Check 'llvm-profdata merge'
    Write-Host "merged $($profiles.Count) profiles"

    Step "${python}: optimized build"
    $env:CARGO_TARGET_DIR = "$work\target-use"
    $env:RUSTFLAGS = "-Cprofile-use=$root\merged.profdata -Cllvm-args=-pgo-warn-missing-function=false"
    Logged "$root\optimized.log" { Maturin build --release --locked --interpreter $interpreter --out "$root\dist" }
    Remove-Item Env:RUSTFLAGS, Env:CARGO_TARGET_DIR
    $new = Get-ChildItem "$root\dist\*.whl" | Select-Object -First 1

    # Tested where it was built, and copied into dist\ only once it passes.
    Step "${python}: smoke test of $($new.Name) in a fresh venv"
    uv venv --quiet --managed-python --python $python "$root\smoke"; Check 'uv venv (smoke)'
    uv pip install --quiet --python "$root\smoke\Scripts\python.exe" $new.FullName; Check 'uv pip install (smoke)'
    Push-Location $env:TEMP  # so the repo's python\ package can't shadow the installed wheel
    try { & "$root\smoke\Scripts\python.exe" -I -W error $smoke $new.Name; Check "smoke test ($python)" } finally { Pop-Location }
    Copy-Item $new.FullName dist\ -Force
    $built += $new.Name
}

Step 'dist\'
$built | ForEach-Object { Get-Item "dist\$_" } | Format-Table Name, Length, LastWriteTime -AutoSize

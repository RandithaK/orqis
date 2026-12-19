<#
.SYNOPSIS
  Builds the self-contained Orqis engine that the Orqis Studio installer ships.

.DESCRIPTION
  Produces apps/desktop/build/engine/:
    python/         the official python.org build from NuGet (signed, relocatable, includes venv and pip)
                    with the engine's dependencies installed
    packages/       orqis_core source
    apps/api/       the FastAPI app
    configs/        default YAML configs

  electron-builder copies this folder to resources/engine. The engine keeps the repository layout,
  so its read-only paths resolve unchanged; the app points writable data and models
  at %APPDATA%\Orqis Studio.

.PARAMETER PythonVersion
  Python version to bundle (a version published as the "python" package on nuget.org).
  Defaults to the version of the repository's .venv.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\build-engine.ps1
#>
param(
    [string]$PythonVersion = ""
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"  # Invoke-WebRequest is very slow with the progress bar

# Started from PowerShell 7 (as on GitHub's Windows runners), Windows PowerShell 5.1 inherits its
# PSModulePath and autoloads PowerShell 7's copies of built-in modules (Archive, Security, ...),
# which don't load on .NET Framework. Drop PowerShell 7's module folders so 5.1 uses its own.
if ($PSVersionTable.PSEdition -eq "Desktop") {
    $env:PSModulePath = (($env:PSModulePath -split ";") | Where-Object { $_ -and $_ -notmatch '\\PowerShell\\' }) -join ";"
}

$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$out = Join-Path $repo "apps\desktop\build\engine"
$cache = Join-Path $repo "apps\desktop\build\.cache"

function Assert-BuildPath([string]$Path, [string]$Parent) {
    $absolute = [IO.Path]::GetFullPath($Path)
    $prefix = [IO.Path]::GetFullPath($Parent).TrimEnd([char[]]"\/") + [IO.Path]::DirectorySeparatorChar
    if (-not $absolute.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Build path escaped its expected directory: $absolute"
    }
}
Assert-BuildPath $out (Join-Path $repo "apps\desktop\build")
Assert-BuildPath $cache (Join-Path $repo "apps\desktop\build")

if (-not $PythonVersion) {
    $cfg = Join-Path $repo ".venv\pyvenv.cfg"
    if (Test-Path $cfg) {
        $line = Select-String -Path $cfg -Pattern '^version\s*=\s*(\S+)' | Select-Object -First 1
        if ($line) { $PythonVersion = $line.Matches[0].Groups[1].Value }
    }
    if (-not $PythonVersion) { $PythonVersion = "3.14.6" }
}
Write-Host "Bundling Python $PythonVersion"

# ---- 1. Python ---------------------------------------------------------------------------------
New-Item -ItemType Directory -Force $cache | Out-Null
$pkg = Join-Path $cache "python.$PythonVersion.nupkg"
if (-not (Test-Path $pkg)) {
    $url = "https://api.nuget.org/v3-flatcontainer/python/$PythonVersion/python.$PythonVersion.nupkg"
    Write-Host "Downloading $url"
    Invoke-WebRequest -UseBasicParsing $url -OutFile "$pkg.part"
    Move-Item "$pkg.part" $pkg -Force
}

if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null

$unpacked = Join-Path $cache "python-$PythonVersion"
Assert-BuildPath $unpacked $cache
$extractionComplete = Join-Path $unpacked ".complete"
$bundledPython = Join-Path $unpacked "tools\python.exe"
if (!(Test-Path -LiteralPath $extractionComplete -PathType Leaf) -or !(Test-Path -LiteralPath $bundledPython -PathType Leaf)) {
    if (Test-Path -LiteralPath $unpacked) { Remove-Item -LiteralPath $unpacked -Recurse -Force }
    # A NuGet package is a ZIP. Use the overload available in Windows PowerShell 5.1.
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($pkg, $unpacked)
    if (!(Test-Path -LiteralPath $bundledPython -PathType Leaf)) { throw "The Python package does not contain tools\python.exe." }
    New-Item -ItemType File -Path $extractionComplete | Out-Null
}
Copy-Item -Recurse (Join-Path $unpacked "tools") (Join-Path $out "python")
$py = Join-Path $out "python\python.exe"

$sig = Get-AuthenticodeSignature $py
Write-Host "python.exe signature: $($sig.Status) ($($sig.SignerCertificate.Subject))"

# ---- 2. Dependencies ---------------------------------------------------------------------------
& $py -m ensurepip --default-pip | Out-Null
if ($LASTEXITCODE -ne 0) { throw "ensurepip failed" }
$reqs = Join-Path $cache "requirements.txt"
& $py -c "import tomllib, sys; deps = tomllib.load(open(sys.argv[1], 'rb'))['project']['dependencies']; open(sys.argv[2], 'w').write('\n'.join(deps))" (Join-Path $repo "pyproject.toml") $reqs
if ($LASTEXITCODE -ne 0) { throw "could not read dependencies from pyproject.toml" }
# Pin to the versions in the development .venv (what the tests ran against), when there is one.
$pipArgs = @("-m", "pip", "install", "--disable-pip-version-check", "--no-warn-script-location", "--no-cache-dir", "-r", $reqs)
$venvPy = Join-Path $repo ".venv\Scripts\python.exe"
if (Test-Path $venvPy) {
    $constraints = Join-Path $cache "constraints.txt"
    & $venvPy -m pip freeze --disable-pip-version-check | Where-Object { $_ -match '^[A-Za-z0-9_.\-]+==' } | Set-Content -Encoding utf8 $constraints
    $pipArgs += @("-c", $constraints)
    Write-Host "Pinning dependencies to the versions in .venv"
}
& $py @pipArgs
if ($LASTEXITCODE -ne 0) { throw "pip install failed" }

# ---- 3. Engine source --------------------------------------------------------------------------
function Copy-Source([string]$from, [string]$to) {
    $src = Join-Path $repo $from
    $dst = Join-Path $out $to
    New-Item -ItemType Directory -Force $dst | Out-Null
    # robocopy exit codes below 8 mean success
    robocopy $src $dst /E /NFL /NDL /NJH /NJS /NP /XD __pycache__ results /XF *.pyc .gitkeep | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "copying $from failed" }
}
Copy-Source "packages\orqis_core" "packages\orqis_core"
Copy-Source "apps\api" "apps\api"
Copy-Source "configs" "configs"
Copy-Item (Join-Path $repo "LICENSE") $out
Copy-Item (Join-Path $repo "NOTICE") $out

# ---- 4. Check that it starts -------------------------------------------------------------------
$env:PYTHONPATH = "$(Join-Path $out 'packages');$out"
& $py -I -c "import sys; sys.path[:0] = sys.argv[1:]; import apps.api.main; print('engine imports OK')" (Join-Path $out "packages") $out
if ($LASTEXITCODE -ne 0) { throw "the bundled engine failed to import" }
Remove-Item Env:\PYTHONPATH

$size = (Get-ChildItem -Recurse $out | Measure-Object -Property Length -Sum).Sum / 1MB
Write-Host ("Engine ready: {0} ({1:N0} MB)" -f $out, $size)

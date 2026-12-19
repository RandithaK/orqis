param(
    [Parameter(Mandatory)]
    [string]$Package,
    [string]$Target = 'x86_64-pc-windows-msvc',
    [string]$ExpectedVersion,
    [switch]$StaticOnly
)

$ErrorActionPreference = 'Stop'

$pkgPath = (Resolve-Path -LiteralPath $Package).Path
$pkgDir = Split-Path -Parent $pkgPath
$pkgName = Split-Path -Leaf $pkgPath

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = (Resolve-Path (Join-Path $scriptDir '..')).Path
$cargoToml = Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Raw
if ($cargoToml -match '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"') {
    $cargoVersion = $Matches[1]
} else {
    throw 'Could not parse [workspace.package].version from Cargo.toml'
}

if ([string]::IsNullOrWhiteSpace($ExpectedVersion)) {
    $ExpectedVersion = $cargoVersion
} elseif ($ExpectedVersion -cne $cargoVersion) {
    throw "ExpectedVersion '$ExpectedVersion' does not match Cargo.toml version '$cargoVersion'."
}

Write-Host "[verify] Package: $pkgPath"
Write-Host "[verify] Target:  $Target"
Write-Host "[verify] Version: $ExpectedVersion"

$actualSha = (Get-FileHash -LiteralPath $pkgPath -Algorithm SHA256).Hash.ToLowerInvariant()
$shaFile = "$pkgPath.sha256"
if (-not (Test-Path -LiteralPath $shaFile)) {
    throw "Missing checksum file: $shaFile"
}
$recordedSha = ((Get-Content -LiteralPath $shaFile -TotalCount 1).Trim() -split '\s+')[0].ToLowerInvariant()
if ($actualSha -cne $recordedSha) {
    throw ".sha256 mismatch for $pkgName (expected $recordedSha, got $actualSha)"
}
Write-Host "[verify] Verified $shaFile ($actualSha)"

$sumsFile = Join-Path $pkgDir 'SHA256SUMS.txt'
if (Test-Path -LiteralPath $sumsFile) {
    $escaped = [regex]::Escape($pkgName)
    $line = Get-Content -LiteralPath $sumsFile | Where-Object { $_ -match "\s(\./)?$escaped$" } | Select-Object -First 1
    if (-not $line) {
        throw "$pkgName not listed in $sumsFile"
    }
    $sumsSha = ($line.Trim() -split '\s+')[0].ToLowerInvariant()
    if ($actualSha -cne $sumsSha) {
        throw "SHA256SUMS.txt mismatch for $pkgName (expected $sumsSha, got $actualSha)"
    }
    Write-Host "[verify] Verified $sumsFile entry for $pkgName"
}

function Get-PeMachine([string]$ExePath) {
    $fs = [IO.File]::OpenRead($ExePath)
    try {
        $br = New-Object IO.BinaryReader($fs)
        if ($br.ReadUInt16() -ne 0x5A4D) { throw "Invalid DOS header in $ExePath" }
        $fs.Seek(0x3C, [IO.SeekOrigin]::Begin) | Out-Null
        $peOffset = $br.ReadInt32()
        $fs.Seek($peOffset, [IO.SeekOrigin]::Begin) | Out-Null
        if ($br.ReadUInt32() -ne 0x00004550) { throw "Invalid PE signature in $ExePath" }
        return $br.ReadUInt16()
    } finally {
        $fs.Dispose()
    }
}

$expectedMachine = switch -Regex ($Target) {
    '^x86_64-'  { 0x8664 }
    '^aarch64-' { 0xAA64 }
    default     { $null }
}

$workDir = Join-Path ([IO.Path]::GetTempPath()) "orqis-verify-$([guid]::NewGuid().ToString('N'))"
$installDir = Join-Path $workDir 'install'
New-Item -ItemType Directory -Force -Path $installDir | Out-Null

$proc = $null
try {
    switch -Regex ($pkgName.ToLowerInvariant()) {
        '\.zip$' {
            Expand-Archive -LiteralPath $pkgPath -DestinationPath $installDir -Force
        }
        '\.exe$' {
            # NSIS requires /D= to be the final, unquoted argument.
            $inst = Start-Process -FilePath $pkgPath -ArgumentList "/S /D=$installDir" -Wait -PassThru
            if ($inst.ExitCode -ne 0) {
                throw "NSIS installer exited with code $($inst.ExitCode)."
            }
        }
        '\.msi$' {
            $msiProc = Start-Process -FilePath 'msiexec.exe' -ArgumentList @('/a', "`"$pkgPath`"", '/qn', "TARGETDIR=`"$installDir`"") -Wait -PassThru
            if ($msiProc.ExitCode -ne 0) {
                throw "msiexec administrative extract exited with code $($msiProc.ExitCode)."
            }
        }
        default {
            throw "Unsupported Windows package format: $pkgName"
        }
    }

    $studioExe = Get-ChildItem -Path $installDir -Recurse -Filter 'orqis-studio.exe' -File | Select-Object -First 1
    $workerExe = Get-ChildItem -Path $installDir -Recurse -Filter 'orqis-image-worker.exe' -File | Select-Object -First 1
    $ortDll = Get-ChildItem -Path $installDir -Recurse -Filter 'onnxruntime.dll' -File |
        Where-Object { $_.FullName -match 'onnxruntime[\\/]onnxruntime\.dll$' } |
        Select-Object -First 1
    $sherpaDll = Get-ChildItem -Path $installDir -Recurse -Filter '*sherpa-onnx*.dll' -File | Select-Object -First 1
    $modelsCfg = Get-ChildItem -Path $installDir -Recurse -Filter 'models.yaml' -File |
        Where-Object { $_.FullName -match 'configs[\\/]models\.yaml$' } |
        Select-Object -First 1
    $extManifest = Get-ChildItem -Path $installDir -Recurse -Filter 'manifest.json' -File |
        Where-Object { $_.FullName -match 'browser-extension[\\/]manifest\.json$' } |
        Select-Object -First 1
    $licenseFile = Get-ChildItem -Path $installDir -Recurse -Filter 'LICENSE' -File | Select-Object -First 1
    $noticeFile = Get-ChildItem -Path $installDir -Recurse -Filter 'NOTICE' -File | Select-Object -First 1

    $required = [ordered]@{
        'orqis-studio.exe'               = $studioExe
        'orqis-image-worker.exe'         = $workerExe
        'runtime/onnxruntime/onnxruntime.dll' = $ortDll
        'sherpa-onnx DLL'                = $sherpaDll
        'configs/models.yaml'            = $modelsCfg
        'browser-extension/manifest.json' = $extManifest
        'LICENSE'                        = $licenseFile
        'NOTICE'                         = $noticeFile
    }
    foreach ($entry in $required.GetEnumerator()) {
        if (-not $entry.Value) {
            Get-ChildItem -Path $installDir -Recurse | Select-Object -ExpandProperty FullName | Out-Host
            throw "Missing bundled artifact '$($entry.Key)' inside $pkgName"
        }
        Write-Host "[verify] Found $($entry.Key) -> $($entry.Value.FullName)"
    }

    if ($null -ne $expectedMachine) {
        foreach ($bin in @($studioExe.FullName, $workerExe.FullName)) {
            $machine = Get-PeMachine $bin
            if ($machine -ne $expectedMachine) {
                throw ("PE machine mismatch for {0}: expected 0x{1:X4}, got 0x{2:X4}" -f $bin, $expectedMachine, $machine)
            }
            Write-Host ("[verify] Verified PE machine 0x{0:X4} for {1}" -f $machine, (Split-Path -Leaf $bin))
        }
    }

    if ($StaticOnly) {
        Write-Host '[verify] StaticOnly specified; skipping headless boot.'
        return
    }

    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()

    $dataDir = Join-Path $workDir 'data'
    $modelsDir = Join-Path $workDir 'models'
    $cwdDir = Join-Path $workDir 'cwd'
    $prefsPath = Join-Path $workDir 'ui-prefs.json'
    New-Item -ItemType Directory -Force -Path $dataDir, $modelsDir, $cwdDir | Out-Null

    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $studioExe.FullName
    $psi.WorkingDirectory = $cwdDir
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.Environment['ORQIS_DATA_DIR'] = $dataDir
    $psi.Environment['ORQIS_MODELS_DIR'] = $modelsDir
    $psi.Environment['ORQIS_UI_PREFS_PATH'] = $prefsPath
    $psi.Environment['ORQIS_ALLOW_MULTI_INSTANCE'] = '1'
    $psi.Environment['ORQIS_BACKEND_PORT'] = "$port"
    $psi.Environment['WGPU_ADAPTER_NAME'] = 'Microsoft Basic Render Driver'
    $psi.Environment['DXGI_SOFTWARE_FALLBACK'] = '1'
    $psi.Environment.Remove('ORQIS_CONFIG_DIR') | Out-Null
    $psi.Environment.Remove('ORQIS_NO_BACKEND') | Out-Null

    $proc = [System.Diagnostics.Process]::Start($psi)
    Write-Host "[verify] Waiting for http://127.0.0.1:$port/api/health (pid=$($proc.Id))..."

    $health = $null
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline) {
        if ($proc.HasExited) {
            $stdout = $proc.StandardOutput.ReadToEnd()
            $stderr = $proc.StandardError.ReadToEnd()
            throw "orqis-studio.exe exited prematurely (code=$($proc.ExitCode)):`n$stdout`n$stderr"
        }
        try {
            $resp = Invoke-RestMethod -Uri "http://127.0.0.1:$port/api/health" -TimeoutSec 2
            if ($resp -and $resp.status -eq 'ok') {
                $health = $resp
                break
            }
        } catch {
            Start-Sleep -Milliseconds 500
        }
    }

    if (-not $health) {
        throw "Timed out waiting for /api/health on port $port"
    }
    if ($health.version -cne $ExpectedVersion) {
        throw "Health version mismatch: '$($health.version)' != '$ExpectedVersion'"
    }
    Write-Host "[verify] Health OK: status=$($health.status) version=$($health.version)"

    Start-Sleep -Seconds 1
    if ($proc.HasExited) {
        throw "orqis-studio.exe exited shortly after startup (code=$($proc.ExitCode))."
    }

    # Clean termination
    $null = $proc.CloseMainWindow()
    if (-not $proc.WaitForExit(5000)) {
        & taskkill /PID $proc.Id /T /F | Out-Null
        $proc.WaitForExit(5000) | Out-Null
    }
    $proc = $null

    $lingering = Get-CimInstance Win32_Process | Where-Object {
        $_.ExecutablePath -and $_.ExecutablePath.StartsWith($installDir, [StringComparison]::OrdinalIgnoreCase)
    }
    if ($lingering) {
        $names = ($lingering | ForEach-Object { "$($_.ProcessId): $($_.ExecutablePath)" }) -join ', '
        throw "Lingering child processes detected: $names"
    }

    Write-Host "[verify] Tier 3 verification passed for $pkgName"
} finally {
    if ($proc -and -not $proc.HasExited) {
        & taskkill /PID $proc.Id /T /F 2>$null | Out-Null
    }
    Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
}

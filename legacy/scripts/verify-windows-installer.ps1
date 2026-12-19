param(
    [Parameter(Mandatory)]
    [string]$Installer,
    [switch]$RequireSignature,
    [string]$Publisher
)

$ErrorActionPreference = 'Stop'

function Assert-ReleaseSignature([string]$Path) {
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate) {
        throw "Expected a valid, timestamped Authenticode signature on $Path. $($signature.StatusMessage)"
    }
    $signer = $signature.SignerCertificate.GetNameInfo(
        [System.Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false
    )
    if ($signer -cne $Publisher) {
        throw "Expected publisher '$Publisher' on $Path. Found '$signer'."
    }
    Write-Host "Verified $Path ($signer)."
}

if ($env:GITHUB_ACTIONS -ne 'true' -or !$env:RUNNER_TEMP) {
    throw 'Run the installation test on a disposable GitHub Actions runner.'
}
$installerPath = (Resolve-Path -LiteralPath $Installer).Path
if ($RequireSignature) {
    if ([string]::IsNullOrWhiteSpace($Publisher)) { throw 'Set WINDOWS_PUBLISHER before enabling signing.' }
    Assert-ReleaseSignature $installerPath
}

$installDir = Join-Path $env:RUNNER_TEMP "orqis-install-$([guid]::NewGuid().ToString('N'))"
# NSIS requires /D to be the final, unquoted argument.
$install = Start-Process -FilePath $installerPath -ArgumentList "/S /D=$installDir" -Wait -PassThru
if ($install.ExitCode -ne 0) { throw "Installer exited with code $($install.ExitCode)." }

$app = (Resolve-Path -LiteralPath (Join-Path $installDir 'Orqis Studio.exe')).Path
$null = Resolve-Path -LiteralPath (Join-Path $installDir 'resources/engine/python/python.exe')
if ($RequireSignature) { Assert-ReleaseSignature $app }

$hash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
$fileName = Split-Path -Leaf $installerPath
[IO.File]::WriteAllText("$installerPath.sha256", "$hash  $fileName`n")

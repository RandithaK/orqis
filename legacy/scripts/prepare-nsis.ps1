<#
.SYNOPSIS
  Prepares NSIS 3.12 for electron-builder and prints the folder to use as ELECTRON_BUILDER_NSIS_DIR.

.DESCRIPTION
  electron-builder's default NSIS (3.0.4, 2018) builds installers whose System plug-in crashes with an
  access violation (0xC0000005) on Windows 11 24H2 / Windows Server 2025 and later, so nothing is
  installed. electron-builder 26 can use NSIS 3.12 (toolset nsis@1.2.1), but on Windows it runs it
  through a makensis.cmd wrapper that breaks the quoted arguments it passes.

  This script downloads the same nsis@1.2.1 bundle, checks the SHA-256 that electron-builder pins
  for it, and assembles a folder with makensis.exe (Bin\) and elevate.exe, so electron-builder runs
  makensis.exe directly. On GitHub Actions it also sets ELECTRON_BUILDER_NSIS_DIR for later steps.

.EXAMPLE
  $env:ELECTRON_BUILDER_NSIS_DIR = & scripts\prepare-nsis.ps1
#>
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$bundle = "nsis-bundle-3.12.tar.gz"
$url = "https://github.com/electron-userland/electron-builder-binaries/releases/download/nsis@1.2.1/$bundle"
$sha256 = "56997fdefe25e7928a1a68b4583d08b240b66cf660234053b20131a74cc082f4"  # electron-builder's nsisChecksums["1.2.1"]

$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$cache = Join-Path $repo "apps\desktop\build\.cache"
$dir = Join-Path $cache "nsis-3.12"
$ready = Join-Path $dir ".complete"

if (!(Test-Path -LiteralPath $ready -PathType Leaf)) {
    New-Item -ItemType Directory -Force $cache | Out-Null
    $archive = Join-Path $cache $bundle
    if (!(Test-Path -LiteralPath $archive -PathType Leaf) -or
        (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $sha256) {
        [Console]::Error.WriteLine("Downloading $url")  # stderr: stdout is only the folder path
        Invoke-WebRequest -UseBasicParsing $url -OutFile "$archive.part"
        $actual = (Get-FileHash -LiteralPath "$archive.part" -Algorithm SHA256).Hash
        if ($actual -ne $sha256) { Remove-Item -LiteralPath "$archive.part"; throw "$bundle checksum mismatch: $actual" }
        Move-Item -LiteralPath "$archive.part" $archive -Force
    }

    $unpacked = Join-Path $cache "nsis-bundle-3.12"
    foreach ($path in $unpacked, $dir) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
    New-Item -ItemType Directory -Force $unpacked | Out-Null
    # Windows' own bsdtar; a GNU tar earlier on PATH can't read drive-letter paths.
    # The archive holds one nsis-bundle/ folder; only its Windows build and elevate.exe are needed.
    & (Join-Path $env:SystemRoot "System32\tar.exe") -xzf $archive -C $unpacked "nsis-bundle/windows" "nsis-bundle/elevate.exe"
    if ($LASTEXITCODE -ne 0) { throw "could not extract $bundle" }

    Copy-Item -Recurse (Join-Path $unpacked "nsis-bundle\windows") $dir
    Copy-Item (Join-Path $unpacked "nsis-bundle\elevate.exe") $dir
    Remove-Item -LiteralPath $unpacked -Recurse -Force
    if (!(Test-Path -LiteralPath (Join-Path $dir "Bin\makensis.exe") -PathType Leaf)) { throw "the NSIS bundle has no Bin\makensis.exe" }
    New-Item -ItemType File -Path $ready | Out-Null
}

if ($env:GITHUB_ENV) { "ELECTRON_BUILDER_NSIS_DIR=$dir" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV }
$dir

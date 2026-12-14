#Requires -Version 5.1
<#
.SYNOPSIS
  Install or update freemux (single-binary Rust TUI/CLI/MCP orchestrator) on Windows.
.EXAMPLE
  irm https://raw.githubusercontent.com/adam0307a/freemux/main/scripts/install.ps1 | iex
#>
$ErrorActionPreference = "Stop"

$Repo = "adam0307a/freemux"
$InstallDir = if ($env:FREEMUX_INSTALL_DIR) { $env:FREEMUX_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "freemux\bin" }

Write-Host "Fetching latest freemux release from GitHub..." -ForegroundColor Cyan
$release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "freemux-installer" }
$tag = $release.tag_name
if (-not $tag) { throw "Could not determine latest release tag." }

$archTag = if ($env:PROCESSOR_ARCHITECTURE -ieq "ARM64") { "aarch64" } else { "x86_64" }
$assetName = "freemux-$tag-windows-$archTag.zip"
$downloadUrl = "https://github.com/$Repo/releases/download/$tag/$assetName"
$sumsUrl = "https://github.com/$Repo/releases/download/$tag/SHA256SUMS.txt"

$tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("freemux-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

try {
    $zipPath = Join-Path $tmpDir $assetName
    Write-Host "Downloading $assetName ($tag)..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri $downloadUrl -OutFile $zipPath -UseBasicParsing

    # GitHub serves release assets as application/octet-stream, so
    # Invoke-WebRequest's .Content is a Byte[] rather than a string; download
    # to a file and read it back as text instead.
    $sumsPath = Join-Path $tmpDir "SHA256SUMS.txt"
    try {
        Invoke-WebRequest -Uri $sumsUrl -OutFile $sumsPath -UseBasicParsing
        $sumsText = [IO.File]::ReadAllText($sumsPath)
    } catch {
        throw "Failed to download SHA256SUMS.txt from ${sumsUrl}: $_"
    }
    $pattern = "^\s*([0-9a-fA-F]{64})\s+\*?" + [regex]::Escape($assetName) + "\s*$"
    $matched = ($sumsText -split "`r?`n") | Where-Object { $_ -match $pattern } | Select-Object -First 1
    if (-not $matched -or -not ($matched -match $pattern)) {
        throw "No SHA256 entry found for $assetName in SHA256SUMS.txt"
    }
    $expectedHash = $Matches[1].ToLowerInvariant()
    $actualHash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expectedHash -ne $actualHash) {
        throw "SHA256 checksum mismatch for $assetName (expected $expectedHash, got $actualHash)"
    }
    Write-Host "SHA256 verified." -ForegroundColor Green

    $extractDir = Join-Path $tmpDir "out"
    Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force

    $exe = Get-ChildItem -Path $extractDir -Recurse -Filter "freemux.exe" | Select-Object -First 1
    if (-not $exe) { throw "freemux.exe not found inside $assetName" }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $destExe = Join-Path $InstallDir "freemux.exe"
    Copy-Item -Path $exe.FullName -Destination $destExe -Force

    # `fmx` (shortcut for `freemux tui`): older release archives do not include it.
    $fmx = Get-ChildItem -Path $extractDir -Recurse -Filter "fmx.exe" | Select-Object -First 1
    if ($fmx) { Copy-Item -Path $fmx.FullName -Destination (Join-Path $InstallDir "fmx.exe") -Force }

    # Ensure InstallDir is in User PATH
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $segments = @()
    if ($userPath) { $segments = $userPath -split ";" | Where-Object { $_.Trim() -ne "" } }
    $alreadyPresent = $segments | Where-Object { $_.TrimEnd('\') -ieq $InstallDir.TrimEnd('\') }
    if (-not $alreadyPresent) {
        $newPath = if ($userPath) { "$userPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
        $env:Path = "$env:Path;$InstallDir"
        Write-Host "Added $InstallDir to your User PATH." -ForegroundColor Green
    }

    Write-Host ""
    Write-Host "Installed freemux $tag -> $destExe" -ForegroundColor Green
    Write-Host "Run 'fmx' (or 'freemux tui') to launch the terminal UI, or 'freemux doctor' to check your CLIs." -ForegroundColor Cyan
} finally {
    Remove-Item -Path $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
}

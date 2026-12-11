<#
.SYNOPSIS
    Builds and packages PrismClip as a Microsoft Store-ready MSIX package using makeappx.exe.
.PARAMETER Version
    4-part MSIX version (default: 0.5.0.0).
.PARAMETER SkipCargo
    Skip cargo test & cargo build --release if target\release\prismclip.exe is already built.
.PARAMETER Sign
    Sign the resulting MSIX with a local self-signed certificate for sideload testing.
.PARAMETER CertThumbprint
    Optional existing code-signing certificate thumbprint in Cert:\CurrentUser\My.
#>
param(
    [string]$Version = "0.5.0.0",
    [switch]$SkipCargo,
    [switch]$Sign,
    [string]$CertThumbprint = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$msixSrc = Join-Path $repoRoot "packaging\msix"
$outRoot = Join-Path $repoRoot "target\msix"
$staging = Join-Path $outRoot "staging"

Push-Location $repoRoot
try {
    if (-not $SkipCargo) {
        Write-Host "[1/5] Running test suite..."
        cargo test --profile fast
        if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

        Write-Host "[2/5] Building release binary..."
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
    }

    $exePath = Join-Path $repoRoot "target\release\prismclip.exe"
    if (-not (Test-Path $exePath)) {
        throw "Release binary not found at $exePath"
    }

    # Ensure icon assets exist
    $requiredAssets = @(
        "StoreLogo.png",
        "Square44x44Logo.png",
        "Square150x150Logo.png",
        "Wide310x150Logo.png",
        "SplashScreen.png"
    )
    foreach ($a in $requiredAssets) {
        $p = Join-Path $msixSrc "Assets\$a"
        if (-not (Test-Path $p)) {
            Write-Host "Generating missing icon assets..."
            & (Join-Path $repoRoot "packaging\generate-icons.ps1") -RepoRoot $repoRoot
            break
        }
    }

    Write-Host "[3/5] Staging MSIX layout at $staging..."
    if (Test-Path $staging) { Remove-Item -Recurse -Force $staging }
    New-Item -ItemType Directory -Force -Path (Join-Path $staging "Assets") | Out-Null

    Copy-Item $exePath (Join-Path $staging "prismclip.exe")
    Copy-Item (Join-Path $msixSrc "Assets\*") (Join-Path $staging "Assets\")

    # Validate XML and stamp version
    $manifestPath = Join-Path $msixSrc "AppxManifest.xml"
    [xml]$xml = Get-Content -Raw -Encoding UTF8 $manifestPath
    $xml.Package.Identity.Version = $Version
    $stagedManifest = Join-Path $staging "AppxManifest.xml"
    $xml.Save($stagedManifest)
    Write-Host "Validated AppxManifest.xml (Version=$Version, StartupTask=PrismClipStartupTask)"

    Write-Host "[4/5] Locating Windows SDK makeappx.exe..."
    $sdkRoot = "C:\Program Files (x86)\Windows Kits\10\bin"
    $makeappx = Get-ChildItem $sdkRoot -Recurse -Filter "makeappx.exe" -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match "\\x64\\makeappx\.exe$" } |
        Sort-Object FullName -Descending |
        Select-Object -First 1 -ExpandProperty FullName

    $msixOut = Join-Path $outRoot "PrismClip_${Version}_x64.msix"
    if (-not $makeappx) {
        Write-Warning "makeappx.exe not found under '$sdkRoot'. Staging directory is ready at: $staging"
        Write-Warning "Install the Windows 11 SDK (App Certification Kit / MSIX Packaging Tools) and re-run this script."
        exit 0
    }

    Write-Host "[5/5] Packing $msixOut using $makeappx..."
    & $makeappx pack /d $staging /p $msixOut /o
    if ($LASTEXITCODE -ne 0) { throw "makeappx pack failed with exit code $LASTEXITCODE" }

    if ($Sign) {
        $signtool = Get-ChildItem $sdkRoot -Recurse -Filter "signtool.exe" -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match "\\x64\\signtool\.exe$" } |
            Sort-Object FullName -Descending |
            Select-Object -First 1 -ExpandProperty FullName
        if (-not $signtool) {
            throw "signtool.exe not found under '$sdkRoot'"
        }
        if ([string]::IsNullOrWhiteSpace($CertThumbprint)) {
            $cert = Get-ChildItem Cert:\CurrentUser\My |
                Where-Object { $_.Subject -eq "CN=PrismClip" } |
                Select-Object -First 1
            if (-not $cert) {
                $cert = New-SelfSignedCertificate -Type Custom -Subject "CN=PrismClip" `
                    -KeyUsage DigitalSignature -FriendlyName "PrismClip Dev Signing" `
                    -CertStoreLocation "Cert:\CurrentUser\My" `
                    -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
            }
            $CertThumbprint = $cert.Thumbprint
        }
        & $signtool sign /fd SHA256 /sha1 $CertThumbprint $msixOut
        if ($LASTEXITCODE -ne 0) { throw "signtool sign failed" }
        Write-Host "Signed MSIX with thumbprint $CertThumbprint"
    }

    Write-Host "MSIX package ready: $msixOut"
} finally {
    Pop-Location
}

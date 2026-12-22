$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

# Read version from root Cargo.toml ([workspace.package])
$cargoToml = Get-Content -Path (Join-Path $RepoRoot "Cargo.toml") -Raw
if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
} else {
    throw "Could not find workspace version in Cargo.toml"
}

Write-Host "=== RustCord Release Build v$Version ===" -ForegroundColor Cyan

# Check Inno Setup (ISCC.exe)
$iscc = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $iscc) {
    $candidates = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe",
        "${env:LOCALAPPDATA}\Programs\Inno Setup 6\ISCC.exe"
    )
    $iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $iscc) {
    Write-Error "Inno Setup 6 (ISCC.exe) tidak ditemukan. Pasang dengan:`n  winget install JRSoftware.InnoSetup"
    exit 1
}

# Build release binary with static CRT
$env:RUSTFLAGS = "-C target-feature=+crt-static"
Write-Host "Building release binary (rustcord.exe)..." -ForegroundColor Yellow
cargo build --release -p bitchord-app
if ($LASTEXITCODE -ne 0) {
    throw "cargo build --release failed with exit code $LASTEXITCODE"
}

$ExePath = Join-Path $RepoRoot "target\release\rustcord.exe"
if (-not (Test-Path $ExePath)) {
    throw "Expected binary not found at $ExePath"
}

# Prepare Output and dist directories
$OutputDir = Join-Path $RepoRoot "Output"
$DistDir = Join-Path $RepoRoot "dist"
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

# Compile Inno Setup installer
Write-Host "Compiling Inno Setup installer..." -ForegroundColor Yellow
& $iscc "/DAppVersion=$Version" (Join-Path $RepoRoot "installer\rustcord.iss")
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

$SetupName = "RustCord-Setup-$Version.exe"
$SetupOutput = Join-Path $OutputDir $SetupName
$SetupDist = Join-Path $DistDir $SetupName
Copy-Item -Path $SetupOutput -Destination $SetupDist -Force

# Build Portable ZIP
$PortableStaging = Join-Path $DistDir "portable-staging"
if (Test-Path $PortableStaging) {
    Remove-Item -Recurse -Force $PortableStaging
}
New-Item -ItemType Directory -Force -Path $PortableStaging | Out-Null
Copy-Item -Path $ExePath -Destination (Join-Path $PortableStaging "rustcord.exe")
Copy-Item -Path (Join-Path $RepoRoot "LICENSE") -Destination (Join-Path $PortableStaging "LICENSE")
Copy-Item -Path (Join-Path $RepoRoot "README.md") -Destination (Join-Path $PortableStaging "README.md")
@"
RustCord Portable v$Version
===========================

Jalankan `rustcord.exe` langsung dari folder ini.

Catatan Penyimpanan Data:
Saat ini RustCord menyimpan pengaturan, basis data perpustakaan, cache, dan
sesi login terenkripsi DPAPI di folder pengguna Windows:
  %APPDATA%\BitChord

SmartScreen:
File .exe belum bertanda tangan digital. Jika Windows SmartScreen muncul,
klik "More info" lalu "Run anyway".
"@ | Set-Content -Path (Join-Path $PortableStaging "README-PORTABLE.txt") -Encoding UTF8

$ZipName = "RustCord-$Version-portable.zip"
$ZipDist = Join-Path $DistDir $ZipName
if (Test-Path $ZipDist) {
    Remove-Item -Force $ZipDist
}
Compress-Archive -Path (Join-Path $PortableStaging "*") -DestinationPath $ZipDist -CompressionLevel Optimal
Remove-Item -Recurse -Force $PortableStaging

# Generate SHA256 checksums.txt
$ChecksumsPath = Join-Path $DistDir "checksums.txt"
$Hashes = @($SetupDist, $ZipDist) | ForEach-Object {
    $h = (Get-FileHash -Path $_ -Algorithm SHA256).Hash.ToLower()
    $name = Split-Path -Leaf $_
    "$h  $name"
}
$Hashes | Set-Content -Path $ChecksumsPath -Encoding UTF8

Write-Host "`n=== Release Artifacts Ready in dist\ ===" -ForegroundColor Green
Get-ChildItem $DistDir | Select-Object Name, Length | Format-Table -AutoSize
Get-Content $ChecksumsPath

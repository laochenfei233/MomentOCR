param(
  [string]$Version = "0.4.1",
  [string]$OutFile = "",
  [string]$TargetDir = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$appDir = Join-Path $root "src-tauri"
if ($TargetDir) {
  $targetDir = $TargetDir
} elseif ($env:CARGO_TARGET_DIR) {
  $targetDir = $env:CARGO_TARGET_DIR
} else {
  $targetDir = Join-Path $appDir "target"
}
$targetExe = Join-Path $targetDir "release\moment-ocr.exe"

if (-not (Test-Path $targetExe)) {
  $env:CARGO_TARGET_DIR = $targetDir
  & cargo build --release --manifest-path (Join-Path $appDir "Cargo.toml") -p moment-ocr
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}

$makensis = $env:MAKENSIS
if (-not $makensis) {
  $candidates = @(
    (Join-Path $env:LOCALAPPDATA "tauri\NSIS\Bin\makensis.exe"),
    (Join-Path $env:LOCALAPPDATA "tauri\NSIS\makensis.exe"),
    "C:\Program Files (x86)\NSIS\makensis.exe",
    "C:\Program Files\NSIS\makensis.exe"
  )
  $makensis = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $makensis) {
  $cmd = Get-Command makensis.exe -ErrorAction SilentlyContinue
  if ($cmd) { $makensis = $cmd.Source }
}
if (-not $makensis) {
  throw "找不到 makensis.exe；请安装 NSIS 或设置 MAKENSIS 环境变量"
}

if (-not $OutFile) {
  $outDir = Join-Path $root "dist-installers"
  New-Item -ItemType Directory -Force -Path $outDir | Out-Null
  $OutFile = Join-Path $outDir "MomentOCR_${Version}_x64-setup.exe"
} else {
  New-Item -ItemType Directory -Force -Path (Split-Path -Parent $OutFile) | Out-Null
}

$rootFwd = $appDir -replace '\\', '/'
$exeFwd = (Join-Path $targetDir "release") -replace '\\', '/'
$outFwd = $OutFile -replace '\\', '/'

Push-Location $appDir
try {
  & $makensis "/INPUTCHARSET" "UTF8" "/DVERSION=$Version" "/DOUTFILE=$outFwd" "/DROOT=$rootFwd" "/DEXEDIR=$exeFwd" "windows\moment-ocr.nsi"
  if ($LASTEXITCODE -ne 0) { throw "makensis failed" }
} finally {
  Pop-Location
}
Write-Output "installer -> $OutFile"

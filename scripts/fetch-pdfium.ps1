# Fetches the PDFium (win-x64) shared library used for native rendering.
# Idempotent: skips if the DLL already exists.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root 'src-tauri\pdfium'
$dll = Join-Path $dir 'bin\pdfium.dll'
if (Test-Path $dll) { Write-Host "pdfium already present: $dll"; exit 0 }
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$url = 'https://github.com/bblanchon/pdfium-binaries/releases/latest/download/pdfium-win-x64.tgz'
$tgz = Join-Path $env:TEMP 'pdfium-win-x64.tgz'
Write-Host "Downloading $url"
Invoke-WebRequest -Uri $url -OutFile $tgz -UseBasicParsing
Write-Host "Extracting to $dir"
# Prefer Windows system bsdtar so Git's /usr/bin/tar (GNU tar) on PATH cannot
# misinterpret the C:\... archive path as a remote host ("C").
$tarExe = Join-Path $env:SystemRoot 'System32\tar.exe'
if (-not (Test-Path $tarExe)) { $tarExe = (Get-Command tar.exe -ErrorAction Stop).Source }
& $tarExe -xzf $tgz -C $dir
if ($LASTEXITCODE -ne 0) { throw "tar failed to extract pdfium archive (exit $LASTEXITCODE)" }
if (-not (Test-Path $dll)) { throw "pdfium.dll not found after extract" }
Write-Host "OK: $dll"

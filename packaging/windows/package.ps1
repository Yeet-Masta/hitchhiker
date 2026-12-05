# Builds Hitchhiker and packs it for Windows, into dist\:
#   Hitchhiker\                              the portable folder: run hitchhiker.exe
#   Hitchhiker-<version>-windows-x64.zip     the same folder, zipped
#   Hitchhiker-<version>-setup.exe           an installer, if NSIS is found
#
# Neither package needs FFmpeg installed: its DLLs travel next to the exe.
#
#   powershell -ExecutionPolicy Bypass -File packaging\windows\package.ps1
#
# -FFmpeg     the shared FFmpeg build to bundle (default: $env:FFMPEG_DIR, else C:\ffmpeg)
# -SkipBuild  pack target\release\hitchhiker.exe as it is

param(
    [string]$FFmpeg = $(if ($env:FFMPEG_DIR) { $env:FFMPEG_DIR } else { 'C:\ffmpeg' }),
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

if (-not $SkipBuild) {
    $env:FFMPEG_DIR = $FFmpeg
    if (-not $env:LIBCLANG_PATH) { $env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin' }
    cargo build --release --manifest-path (Join-Path $root 'Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
}

$manifest = Get-Content (Join-Path $root 'Cargo.toml') -Raw
if ($manifest -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw 'no version in Cargo.toml' }
$version = $Matches[1]

$dist = Join-Path $root 'dist'
$app = Join-Path $dist 'Hitchhiker'
if (Test-Path $app) { Remove-Item -Recurse -Force $app }
New-Item -ItemType Directory -Force -Path (Join-Path $app 'licenses') | Out-Null

Copy-Item (Join-Path $root 'target\release\hitchhiker.exe') $app
Copy-Item (Join-Path $root 'README.md') $app

# The libraries hitchhiker.exe links, whatever their version numbers.
$bin = Join-Path $FFmpeg 'bin'
foreach ($library in 'avcodec', 'avformat', 'avutil', 'swresample', 'swscale') {
    $dll = Get-ChildItem -Path $bin -Filter "$library-*.dll" | Select-Object -First 1
    if (-not $dll) { throw "no $library DLL in $bin" }
    Copy-Item $dll.FullName $app
}
# FFmpeg's licence goes with its binaries.
foreach ($file in 'LICENSE', 'README.txt') {
    $source = Join-Path $FFmpeg $file
    if (Test-Path $source) {
        $name = 'FFmpeg-' + [IO.Path]::GetFileNameWithoutExtension($file) + '.txt'
        Copy-Item $source (Join-Path $app "licenses\$name")
    }
}

$zip = Join-Path $dist "Hitchhiker-$version-windows-x64.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $app -DestinationPath $zip
Write-Host "portable: $zip"

$makensis = Get-Command makensis -ErrorAction SilentlyContinue
if (-not $makensis) {
    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'NSIS\makensis.exe'),
        (Join-Path $env:ProgramFiles 'NSIS\makensis.exe')
    )
    $found = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    if ($found) { $makensis = Get-Command $found }
}
if ($makensis) {
    $setup = Join-Path $dist "Hitchhiker-$version-setup.exe"
    & $makensis.Source /V2 "/DVERSION=$version" "/DSOURCE=$app" `
        "/DICON=$(Join-Path $root 'assets\hitchhiker.ico')" "/DOUTFILE=$setup" `
        (Join-Path $PSScriptRoot 'hitchhiker.nsi')
    if ($LASTEXITCODE -ne 0) { throw 'makensis failed' }
    Write-Host "installer: $setup"
} else {
    Write-Host 'NSIS (makensis) not found: no installer, only the portable zip.'
}

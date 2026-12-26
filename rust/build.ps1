# Builds the Windows version (release), copies the program next to the
# project and packs the setup 3d-audio-mixer-installer.exe (program, licences
# and the SADIE II profiles inside one file).
# The update check is switched off (since 1.13.1, no update address exists).
# Only if $env:MIXER3D_UPDATE_URL is set, the program is built with it (Cargo
# feature mixer3d/update, see app/src/ui/update-texts.txt) and
# 3d-audio-mixer-update.json (version + SHA-256 of the setup) is written: put
# both files on the web server at that address.
# Needs: Rust (MSVC), Visual Studio with C++ (incl. its CMake/Ninja), LLVM
# (libclang, for the wxWidgets bindings).
#
# Optional code signing (against the SmartScreen warning), only if one of
# these is set:
#   $env:MIXER3D_SIGN_PFX = 'C:\path\certificate.pfx' (+ $env:MIXER3D_SIGN_PASSWORD)
#   $env:MIXER3D_SIGN_THUMBPRINT = '<SHA-1 thumbprint of a certificate in the store>'
#   $env:MIXER3D_SIGN_TIMESTAMP = timestamp server (default http://timestamp.digicert.com)
# The program is signed before packing, the setup as a whole afterwards (the
# signature then also covers the packed files).
$vs = 'C:\Program Files\Microsoft Visual Studio\18\Community\Common7\IDE\CommonExtensions\Microsoft\CMake'
$env:PATH = "$vs\Ninja;$vs\CMake\bin;" + $env:PATH
if (-not $env:LIBCLANG_PATH) { $env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin' }
Set-Location $PSScriptRoot

function Find-SignTool {
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $kits = 'C:\Program Files (x86)\Windows Kits\10\bin'
    if (Test-Path $kits) {
        $found = Get-ChildItem $kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\' } | Sort-Object FullName -Descending | Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    return $null
}

function Invoke-Sign([string]$file) {
    if (-not $env:MIXER3D_SIGN_PFX -and -not $env:MIXER3D_SIGN_THUMBPRINT) { return }
    $tool = Find-SignTool
    if (-not $tool) { throw 'signtool.exe nicht gefunden (Windows SDK installieren).' }
    $stamp = if ($env:MIXER3D_SIGN_TIMESTAMP) { $env:MIXER3D_SIGN_TIMESTAMP } else { 'http://timestamp.digicert.com' }
    $signArgs = @('sign', '/fd', 'sha256', '/tr', $stamp, '/td', 'sha256', '/d', '3D Audio Mixer')
    if ($env:MIXER3D_SIGN_PFX) {
        $signArgs += @('/f', $env:MIXER3D_SIGN_PFX)
        if ($env:MIXER3D_SIGN_PASSWORD) { $signArgs += @('/p', $env:MIXER3D_SIGN_PASSWORD) }
    } else {
        $signArgs += @('/sha1', $env:MIXER3D_SIGN_THUMBPRINT)
    }
    & $tool @signArgs $file
    if ($LASTEXITCODE -ne 0) { throw "Signieren fehlgeschlagen: $file" }
    & $tool verify /pa $file
    if ($LASTEXITCODE -ne 0) { throw "Signatur ungültig: $file" }
    Write-Host "Signiert: $file"
}

$withUpdate = [bool]$env:MIXER3D_UPDATE_URL
if ($withUpdate) { cargo build --release --features mixer3d/update } else { cargo build --release }
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Invoke-Sign 'target\release\3D-Audio-Mixer.exe'
Copy-Item 'target\release\3D-Audio-Mixer.exe' '..\3D-Audio-Mixer.exe' -Force
Write-Host 'Fertig: 3D-Audio-Mixer.exe liegt im Projektordner.'
& 'target\release\mixer3d-pack.exe' --stub 'target\release\3d-audio-mixer-installer.exe' --root '..' `
    --exe 'target\release\3D-Audio-Mixer.exe' --out '..\3d-audio-mixer-installer.exe'
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Invoke-Sign '..\3d-audio-mixer-installer.exe'
Write-Host 'Fertig: 3d-audio-mixer-installer.exe liegt im Projektordner.'

# update description for the update check (only when it is built in)
if (-not $withUpdate) { exit 0 }
$version = (Select-String -Path 'app\Cargo.toml' -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$hash = (Get-FileHash '..\3d-audio-mixer-installer.exe' -Algorithm SHA256).Hash.ToLowerInvariant()
# notes: the heading of the newest changelog section (without number and date)
function Get-Note([string]$file) {
    $h = Select-String -Path $file -Pattern '^\d+\.\s+(.+?)\s*(\([^)]*\))?\s*$' -Encoding UTF8 | Select-Object -Last 1
    if ($h) { return $h.Matches[0].Groups[1].Value } else { return '' }
}
$update = [ordered]@{
    version   = $version
    installer = '3d-audio-mixer-installer.exe'
    sha256    = $hash
    notes     = [ordered]@{ de = (Get-Note '..\docs\changelog.de.txt'); en = (Get-Note '..\docs\changelog.en.txt') }
}
$json = $update | ConvertTo-Json
[IO.File]::WriteAllText((Join-Path (Resolve-Path '..') '3d-audio-mixer-update.json'), $json, (New-Object Text.UTF8Encoding $false))
Write-Host "Fertig: 3d-audio-mixer-update.json (Version $version) liegt im Projektordner."

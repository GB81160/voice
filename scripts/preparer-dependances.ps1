# Prépare les dépendances natives du build de Voice dans .cache/ (hors Git) :
#   1. llama-server (llama.cpp b12951, Vulkan, Windows x64), téléchargé depuis la
#      release officielle de llama.cpp et vérifié par son SHA-256 ;
#   2. le runtime Visual C++ (msvcp140, vcruntime140, vcruntime140_1), copié depuis
#      Visual Studio dans .cache/vcredist (embarqué à côté de voice.exe, voir
#      VOICE_VC_REDIST_DIRS dans .cargo/config.toml) et à côté de llama-server ;
#   3. transcribe.cpp compilé avec Vulkan (scripts\build-transcribe.ps1).
# Sans le runtime Visual C++ embarqué, Voice ne transcrit pas sur un PC où il
# n'est pas installé (transcribe.dll et llama-server en dépendent).
#
# Usage : powershell -ExecutionPolicy Bypass -File scripts\preparer-dependances.ps1
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')

# --- 1. llama-server ---
$llamaVersion = 'b12951'
$llamaZip = "llama-$llamaVersion-bin-win-vulkan-x64.zip"
$llamaSha = 'd0504a2b8968169e34451082160daae603da9bcb660ad61856d25dcdf2982660'
$llamaRoot = Join-Path $root '.cache\llama'
$llamaDir = Join-Path $llamaRoot $llamaVersion
if (-not (Test-Path (Join-Path $llamaDir 'llama-server.exe'))) {
    New-Item -ItemType Directory -Force $llamaRoot | Out-Null
    $zip = Join-Path $llamaRoot $llamaZip
    if (-not (Test-Path $zip)) {
        $url = "https://github.com/ggml-org/llama.cpp/releases/download/$llamaVersion/$llamaZip"
        Write-Host "Téléchargement de $url"
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
    }
    $hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLowerInvariant()
    if ($hash -ne $llamaSha) {
        Remove-Item $zip
        throw "SHA-256 inattendu pour $llamaZip ($hash) : archive supprimée."
    }
    Expand-Archive -Path $zip -DestinationPath $llamaDir -Force
    Write-Host "llama-server $llamaVersion prêt dans $llamaDir"
} else {
    Write-Host "llama-server $llamaVersion déjà présent."
}

# --- 2. Runtime Visual C++ ---
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path $vswhere)) { throw 'vswhere.exe introuvable : installe Visual Studio 2022 (outils C++).' }
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'Visual Studio avec les outils C++ introuvable.' }
$crt = Get-ChildItem -Directory (Join-Path $vs 'VC\Redist\MSVC') |
    Where-Object { $_.Name -match '^\d+\.' } |
    Sort-Object { [version]$_.Name } -Descending |
    ForEach-Object { Get-ChildItem -Directory (Join-Path $_.FullName 'x64') -Filter 'Microsoft.VC*.CRT' -ErrorAction SilentlyContinue } |
    Select-Object -First 1
if (-not $crt) { throw "Runtime Visual C++ x64 introuvable dans $vs\VC\Redist\MSVC." }
$vcredist = Join-Path $root '.cache\vcredist'
New-Item -ItemType Directory -Force $vcredist | Out-Null
foreach ($dll in 'msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll') {
    Copy-Item (Join-Path $crt.FullName $dll) $vcredist -Force
    Copy-Item (Join-Path $crt.FullName $dll) $llamaDir -Force
}
Write-Host "Runtime Visual C++ copié depuis $($crt.FullName)"

# --- 3. transcribe.cpp ---
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'build-transcribe.ps1')
if ($LASTEXITCODE -ne 0) { throw "build-transcribe.ps1 a échoué ($LASTEXITCODE)." }
Write-Host 'Dépendances prêtes.'

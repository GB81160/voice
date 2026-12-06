# Construit l'installateur Windows de Voice et le range dans installateur\ (hors Git).
#
# Enchaîne : préparation des dépendances natives, bun install, build release
# (sans la feature de recette) et installeur NSIS de Tauri. L'installateur
# s'installe pour l'utilisateur courant, sans droits administrateur, et embarque
# llama-server et le runtime Visual C++. Il n'est pas signé : Windows SmartScreen
# affichera un avertissement au premier lancement (« Informations complémentaires »
# puis « Exécuter quand même »).
#
# Usage : powershell -ExecutionPolicy Bypass -File scripts\construire-installateur.ps1
[CmdletBinding()]
param()
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')

function Assert-Ok([string]$Etape) {
    if ($LASTEXITCODE -ne 0) { Write-Host "ÉCHEC : $Etape (code $LASTEXITCODE)" -ForegroundColor Red; exit $LASTEXITCODE }
}

powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'preparer-dependances.ps1')
Assert-Ok 'préparation des dépendances'

Push-Location $root
try {
    bun install --frozen-lockfile
    Assert-Ok 'bun install'
    bun run tauri build
    Assert-Ok 'bun run tauri build'
} finally {
    Pop-Location
}

$conf = Get-Content (Join-Path $root 'src-tauri\tauri.conf.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$nom = "Voice_$($conf.version)_x64-setup.exe"
$source = Join-Path $root "src-tauri\target\release\bundle\nsis\$nom"
if (-not (Test-Path $source)) { Write-Host "Installateur introuvable : $source" -ForegroundColor Red; exit 1 }
$dest = Join-Path $root 'installateur'
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item $source $dest -Force
$hash = (Get-FileHash -Algorithm SHA256 (Join-Path $dest $nom)).Hash.ToLowerInvariant()
Set-Content -Path (Join-Path $dest "$nom.sha256") -Value "$hash  $nom" -Encoding ASCII
$taille = [math]::Round((Get-Item (Join-Path $dest $nom)).Length / 1MB, 1)
Write-Host ''
Write-Host "Installateur prêt : installateur\$nom ($taille Mo)" -ForegroundColor Green
Write-Host "SHA-256 : $hash"

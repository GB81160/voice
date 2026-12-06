# Vérification complète de Voice avant un commit.
#
# Enchaîne : préparation des dépendances natives si besoin, contrôle qu'aucune
# trace du projet amont ne reste dans les sources, cargo fmt --check, cargo
# clippy (-D warnings), cargo test, lint front, tests front, contrôle des
# traductions, puis bun run tauri build (build release + installeur NSIS).
# S'arrête au premier échec avec un code de sortie non nul et le nom de l'étape.
#
# Usage : powershell -ExecutionPolicy Bypass -File scripts\verify.ps1
[CmdletBinding()]
param(
    # Saute bun run tauri build (vérification rapide pendant le développement).
    [switch]$SkipBuild
)
# 'Continue' : sous Windows PowerShell 5.1, la sortie d'erreur des outils natifs
# (cargo écrit sa progression sur stderr) ne doit pas être prise pour un échec.
# Seul le code de sortie fait foi.
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'env.ps1')

$tauriDir = Join-Path $root 'src-tauri'
$started = Get-Date
$step = 0

function Invoke-Step {
    param(
        [Parameter(Mandatory)] [string]$Name,
        [Parameter(Mandatory)] [string]$Directory,
        [Parameter(Mandatory)] [scriptblock]$Command
    )
    $script:step++
    Write-Host ''
    Write-Host "==> [$script:step] $Name" -ForegroundColor Cyan
    Push-Location $Directory
    try {
        $global:LASTEXITCODE = 0
        & $Command
        $code = $LASTEXITCODE
    } catch {
        Write-Host $_ -ForegroundColor Red
        $code = 1
    } finally {
        Pop-Location
    }
    if ($code -ne 0) {
        Write-Host ''
        Write-Host "ÉCHEC à l'étape [$script:step] $Name (code $code)." -ForegroundColor Red
        exit $code
    }
    Write-Host "OK : $Name" -ForegroundColor Green
}

# Dépendances natives dans .cache/ : llama-server, runtime Visual C++, transcribe.cpp.
$prets = (Test-Path (Join-Path $root '.cache\transcribe-0.5.0\lib\transcribe-link.json')) -and
    (Test-Path (Join-Path $root '.cache\llama\b12951\vcruntime140_1.dll')) -and
    (Test-Path (Join-Path $root '.cache\vcredist\msvcp140.dll'))
if (-not $prets) {
    Invoke-Step -Name 'scripts\preparer-dependances.ps1' -Directory $root -Command {
        powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'scripts\preparer-dependances.ps1')
    }
}

# Aucune trace du projet amont dans les sources suivies par Git. Exceptions : les
# notices de licence MIT (obligatoires) et l'organisation Hugging Face d'où
# viennent les modèles. Le motif est découpé pour que ce fichier ne se signale pas lui-même.
Invoke-Step -Name 'aucune trace du projet amont' -Directory $root -Command {
    $motif = 'han' + 'dy'
    $traces = git grep -n -i -I $motif -- . ':(exclude)**/LICENSE' |
        Where-Object { $_ -notmatch "$motif-computer" }
    if ($traces) {
        $traces | ForEach-Object { Write-Host $_ }
        $global:LASTEXITCODE = 1
    }
}

# Aucune information privée dans le dépôt public : noms de personne, d'entreprise,
# de ville ou de matériel de l'auteur. Termes découpés pour que ce fichier ne se
# signale pas lui-même.
Invoke-Step -Name 'aucune information privée' -Directory $root -Command {
    $termes = @(('guil' + 'laume'), ('blan' + 'co'), ('wpso' + 'luces'), ('copil' + 'host'),
        ('ubi' + 'dash'), ('al' + 'bi'), ('90' + '70'), ('lea' + 'gue of legends'))
    $traces = git grep -n -i -I -w -E ($termes -join '|') -- . ':(exclude)**/LICENSE'
    # git grep renvoie 1 quand il ne trouve rien : c'est le cas attendu.
    if ($traces) {
        $traces | ForEach-Object { Write-Host $_ }
        $global:LASTEXITCODE = 1
    } else {
        $global:LASTEXITCODE = 0
    }
}

Invoke-Step -Name 'cargo fmt --check' -Directory $tauriDir -Command { cargo fmt --check }
Invoke-Step -Name 'cargo clippy --all-targets -- -D warnings' -Directory $tauriDir -Command {
    cargo clippy --all-targets -- -D warnings
}
Invoke-Step -Name 'cargo test' -Directory $tauriDir -Command { cargo test }
Invoke-Step -Name 'bun run lint' -Directory $root -Command { bun run lint }
Invoke-Step -Name 'bun run test:keyboard' -Directory $root -Command { bun run test:keyboard }
Invoke-Step -Name 'bun run test:front' -Directory $root -Command { bun run test:front }
Invoke-Step -Name 'bun run check:translations' -Directory $root -Command { bun run check:translations }

if ($SkipBuild) {
    Write-Host ''
    Write-Host 'bun run tauri build sauté (-SkipBuild).' -ForegroundColor Yellow
} else {
    Invoke-Step -Name 'bun run tauri build' -Directory $root -Command { bun run tauri build }
}

$elapsed = [int]((Get-Date) - $started).TotalSeconds
Write-Host ''
Write-Host "Vérification réussie : $script:step étapes en $elapsed s." -ForegroundColor Green
exit 0

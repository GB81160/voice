<#
.SYNOPSIS
  Affiche les latences des dernières dictées, lues dans le fichier de log de Voice.

.DESCRIPTION
  Lit les lignes écrites par src-tauri/src/timing.rs (target voice::timing, niveau DEBUG) :
    [2026-12-03][14:22:05][voice::timing][DEBUG] Arrêt → collé : 512.3 ms dictee=3 phase="arret_colle" ms=512.3
  et affiche, pour les N dernières dictées, appui → écoute, arrêt → texte prêt,
  texte prêt → collé et arrêt → collé, puis la médiane de chaque colonne.

  Fichier lu par défaut : le .log le plus récent de %LOCALAPPDATA%\app.voice.dictee\logs
  (TargetKind::LogDir de tauri-plugin-log). En mode portable, passer -LogFile <exe>\Data\logs\voice.log.

.PARAMETER Last
  Nombre de dictées à afficher (défaut 10).

.PARAMETER LogFile
  Chemin explicite du fichier de log.

.EXAMPLE
  .\scripts\latences.ps1
  .\scripts\latences.ps1 -Last 20
  .\scripts\latences.ps1 -LogFile "$env:LOCALAPPDATA\app.voice.dictee\logs\voice.log"
#>
[CmdletBinding()]
param(
    [ValidateRange(1, 100000)]
    [int]$Last = 10,
    [string]$LogFile
)

$ErrorActionPreference = 'Stop'
$invariant = [Globalization.CultureInfo]::InvariantCulture

if (-not $LogFile) {
    $logDir = Join-Path $env:LOCALAPPDATA 'app.voice.dictee\logs'
    if (-not (Test-Path $logDir)) {
        Write-Error "Dossier de logs introuvable : $logDir. Lance Voice au moins une fois, ou passe -LogFile."
    }
    $latest = Get-ChildItem -Path $logDir -Filter '*.log' -File |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
    if (-not $latest) {
        Write-Error "Aucun fichier .log dans $logDir."
    }
    $LogFile = $latest.FullName
}
if (-not (Test-Path $LogFile)) {
    Write-Error "Fichier de log introuvable : $LogFile"
}

# Champs structurés de timing.rs : dictee=<n> phase="<id>" ms=<x.y>
$pattern = '^\[(?<date>[^\]]+)\]\[(?<time>[^\]]+)\]\[voice::timing\]\[DEBUG\].*?\bdictee=(?<id>\d+)\s+phase="?(?<phase>[a-z_]+)"?\s+ms=(?<ms>[0-9]+(?:\.[0-9]+)?)'
$phases = @('appui_ecoute', 'arret_texte', 'texte_colle', 'arret_colle')

# Regroupe les lignes par dictée. Un nouveau groupe commence quand le numéro change
# ou quand une phase déjà vue réapparaît (redémarrage de l'app : numérotation remise à 1).
$groups = New-Object System.Collections.Generic.List[object]
$current = $null
foreach ($line in [IO.File]::ReadLines($LogFile, [Text.Encoding]::UTF8)) {
    $m = [regex]::Match($line, $pattern)
    if (-not $m.Success) { continue }
    $id = [int]$m.Groups['id'].Value
    $phase = $m.Groups['phase'].Value
    if ($phases -notcontains $phase) { continue }
    if ($null -eq $current -or $current.Id -ne $id -or $current.Values.ContainsKey($phase)) {
        $current = [pscustomobject]@{
            Id     = $id
            Date   = $m.Groups['date'].Value
            Heure  = $m.Groups['time'].Value
            Values = @{}
        }
        $groups.Add($current)
    }
    $current.Values[$phase] = [double]::Parse($m.Groups['ms'].Value, $invariant)
}

if ($groups.Count -eq 0) {
    Write-Host "Aucune mesure voice::timing dans $LogFile."
    Write-Host "Vérifie que le niveau de log fichier est Debug (réglage log_level de Voice, Debug par défaut)."
    exit 1
}

function Get-Median([double[]]$values) {
    if ($values.Count -eq 0) { return $null }
    $sorted = $values | Sort-Object
    $n = $sorted.Count
    if ($n % 2 -eq 1) { return [double]$sorted[[int][math]::Floor($n / 2)] }
    return ([double]$sorted[$n / 2 - 1] + [double]$sorted[$n / 2]) / 2
}

function Format-Ms($value) {
    if ($null -eq $value) { return '-' }
    return ([double]$value).ToString('0.0', $invariant)
}

$selected = @($groups | Select-Object -Last $Last)
$rows = foreach ($g in $selected) {
    [pscustomobject]@{
        'Date'               = $g.Date
        'Heure'              = $g.Heure
        'Dictée'             = $g.Id
        'Appui→écoute (ms)'  = Format-Ms $g.Values['appui_ecoute']
        'Arrêt→texte (ms)'   = Format-Ms $g.Values['arret_texte']
        'Texte→collé (ms)'   = Format-Ms $g.Values['texte_colle']
        'Arrêt→collé (ms)'   = Format-Ms $g.Values['arret_colle']
    }
}

$medians = @{}
$counts = @{}
foreach ($p in $phases) {
    $vals = @($selected | Where-Object { $_.Values.ContainsKey($p) } | ForEach-Object { $_.Values[$p] })
    $counts[$p] = $vals.Count
    $medians[$p] = Get-Median $vals
}
$rows = @($rows) + [pscustomobject]@{
    'Date'               = 'Médiane'
    'Heure'              = ''
    'Dictée'             = ''
    'Appui→écoute (ms)'  = Format-Ms $medians['appui_ecoute']
    'Arrêt→texte (ms)'   = Format-Ms $medians['arret_texte']
    'Texte→collé (ms)'   = Format-Ms $medians['texte_colle']
    'Arrêt→collé (ms)'   = Format-Ms $medians['arret_colle']
}
$rows = @($rows) + [pscustomobject]@{
    'Date'               = 'Mesures'
    'Heure'              = ''
    'Dictée'             = ''
    'Appui→écoute (ms)'  = $counts['appui_ecoute']
    'Arrêt→texte (ms)'   = $counts['arret_texte']
    'Texte→collé (ms)'   = $counts['texte_colle']
    'Arrêt→collé (ms)'   = $counts['arret_colle']
}

Write-Host "Fichier : $LogFile"
Write-Host "$($selected.Count) dictée(s) affichée(s) sur $($groups.Count) trouvée(s). Cibles : appui→écoute < 150 ms, arrêt→collé < 700 ms (sans LLM)."
$rows | Format-Table -AutoSize | Out-String -Width 200 | Write-Host

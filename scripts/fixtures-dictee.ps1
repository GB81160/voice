<#
.SYNOPSIS
  Génère les phrases de test de la recette (voix Hortense, WAV 16 kHz mono) dans
  .cache\fixtures. Ce ne sont pas des dictées : des fixtures synthétiques, hors Git.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\fixtures-dictee.ps1
#>
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$dir = Join-Path (Split-Path -Parent $PSScriptRoot) '.cache\fixtures'
New-Item -ItemType Directory -Force $dir | Out-Null

$phrases = [ordered]@{
    'extrait'          = 'Je te rappelle demain pour le devis. Ma signature.'
    'correction-orale' = 'On se voit lundi, non plutôt mardi, à dix heures.'
    'entree'           = "C'est envoyé, appuie sur entrée."
    'commande'         = 'Passe ce texte en vouvoiement.'
    'courte'           = 'Bonjour Marc, merci pour ton retour.'
    'prompt'           = 'Transforme ça en prompt.'
    'liste'            = 'Mets ça sous forme de liste.'
    'snippet-mail'     = 'Tu peux me répondre à mon adresse email.'
    'snippet-lien'     = 'Réserve un créneau avec mon lien Calendly, merci.'
    'snippet-seul'     = 'Ma signature.'
}
$format = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo 16000, ([System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen), ([System.Speech.AudioFormat.AudioChannel]::Mono)
foreach ($name in $phrases.Keys) {
    $synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
    $synth.SelectVoice('Microsoft Hortense Desktop')
    $synth.Rate = 0
    $wav = Join-Path $dir "$name.wav"
    $synth.SetOutputToWaveFile($wav, $format)
    $synth.Speak($phrases[$name])
    $synth.Dispose()
    [IO.File]::WriteAllText((Join-Path $dir "$name.ref.txt"), $phrases[$name], (New-Object Text.UTF8Encoding $false))
    Write-Host "$name.wav"
}

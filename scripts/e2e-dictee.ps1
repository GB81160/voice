<#
.SYNOPSIS
  Test de bout en bout d'une dictée : Bloc-notes, Ctrl+Win, phrase de test jouée
  sur les haut-parleurs, Ctrl+Win, lecture du texte collé et taux d'erreur de mots.

.DESCRIPTION
  Voice doit tourner, avec un modèle chargé. La phrase de test (synthèse vocale
  Windows, voix Hortense) est jouée sur la sortie audio par défaut : il faut que
  le micro sélectionné dans Voice l'entende (haut-parleurs, pas de casque).
  Le fichier de test n'est pas une dictée : c'est une fixture synthétique, hors
  Git, dans .cache/fixtures.

.EXAMPLE
  .\scripts\e2e-dictee.ps1 -Repetitions 5
#>
[CmdletBinding()]
param(
    [string]$Wav = (Join-Path (Split-Path -Parent $PSScriptRoot) '.cache\fixtures\phrase-15s.wav'),
    [string]$Ref = (Join-Path (Split-Path -Parent $PSScriptRoot) '.cache\fixtures\phrase-15s.ref.txt'),
    [int]$Repetitions = 1,
    [int]$AttenteMs = 8000
)
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class VoiceKeys {
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)] struct INPUTUNION { [FieldOffset(0)] public KEYBDINPUT ki; [FieldOffset(0)] public long pad1; [FieldOffset(8)] public long pad2; [FieldOffset(16)] public long pad3; [FieldOffset(24)] public long pad4; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTUNION u; }
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    const uint KEYUP = 2, EXTENDED = 1;
    static INPUT K(ushort vk, bool up, bool ext) { var i = new INPUT(); i.type = 1; i.u.ki.wVk = vk; i.u.ki.dwFlags = (up ? KEYUP : 0) | (ext ? EXTENDED : 0); return i; }
    public static void Chord(params ushort[] vks) {
        var list = new System.Collections.Generic.List<INPUT>();
        foreach (var v in vks) list.Add(K(v, false, v == 0x5B));
        System.Threading.Thread.Sleep(40);
        for (int j = vks.Length - 1; j >= 0; j--) list.Add(K(vks[j], true, vks[j] == 0x5B));
        foreach (var i in list) {
            // INPUT doit faire 40 octets en x64 (union de la taille de MOUSEINPUT) : sinon SendInput refuse tout.
            if (SendInput(1, new[] { i }, Marshal.SizeOf(typeof(INPUT))) != 1) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            System.Threading.Thread.Sleep(15);
        }
    }
}
'@

function Get-Words([string]$t) {
    $apos = "[" + [char]0x2019 + "']"
    $t = $t.ToLowerInvariant() -replace $apos, ' ' -replace '[^\p{L}\p{Nd}\s-]', ' ' -replace '-', ' '
    return @($t -split '\s+' | Where-Object { $_ })
}
function Get-Wer([string]$ref, [string]$hyp) {
    $r = Get-Words $ref; $h = Get-Words $hyp
    # Distance d'édition sur les mots, tableau à une dimension (ligne × largeur + colonne).
    $w = $h.Count + 1
    $d = New-Object 'int[]' (($r.Count + 1) * $w)
    for ($i = 0; $i -le $r.Count; $i++) { $d[$i * $w] = $i }
    for ($j = 0; $j -le $h.Count; $j++) { $d[$j] = $j }
    for ($i = 1; $i -le $r.Count; $i++) {
        for ($j = 1; $j -le $h.Count; $j++) {
            $c = 1
            if ($r[$i - 1] -eq $h[$j - 1]) { $c = 0 }
            $haut = $d[($i - 1) * $w + $j] + 1
            $gauche = $d[$i * $w + $j - 1] + 1
            $diag = $d[($i - 1) * $w + $j - 1] + $c
            $d[$i * $w + $j] = [Math]::Min([Math]::Min($haut, $gauche), $diag)
        }
    }
    if ($r.Count -eq 0) { return 0 }
    return [Math]::Round(100.0 * $d[$r.Count * $w + $h.Count] / $r.Count, 1)
}
function Get-NotepadText($proc) {
    $root = [System.Windows.Automation.AutomationElement]::FromHandle($proc.MainWindowHandle)
    $cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Document)
    $doc = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
    if (-not $doc) { return '' }
    $tp = $doc.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
    return $tp.DocumentRange.GetText(-1)
}

if (-not (Get-Process voice -ErrorAction SilentlyContinue)) { throw 'Voice ne tourne pas : lance-le avant le test.' }
$reference = (Get-Content -Raw -Encoding utf8 $Ref).Trim()
$player = New-Object System.Media.SoundPlayer $Wav
$player.Load()

$resultats = @()
for ($n = 1; $n -le $Repetitions; $n++) {
    $np = Start-Process notepad -PassThru
    Start-Sleep -Milliseconds 1500
    # Windows 11 : le lanceur du Bloc-notes se termine et passe la main à un autre processus.
    $np = Get-Process -Id $np.Id -ErrorAction SilentlyContinue
    if (-not $np -or $np.MainWindowHandle -eq 0) { $np = Get-Process notepad | Where-Object { $_.MainWindowHandle -ne 0 } | Sort-Object StartTime -Descending | Select-Object -First 1 }
    [void][VoiceKeys]::SetForegroundWindow($np.MainWindowHandle)
    Start-Sleep -Milliseconds 500

    [VoiceKeys]::Chord(0x11, 0x5B)          # Ctrl+Win : début
    Start-Sleep -Milliseconds 400
    $player.PlaySync()
    Start-Sleep -Milliseconds 300
    [VoiceKeys]::Chord(0x11, 0x5B)          # Ctrl+Win : arrêt
    Start-Sleep -Milliseconds $AttenteMs

    $texte = (Get-NotepadText $np).Trim()
    $wer = Get-Wer $reference $texte
    $resultats += [pscustomobject]@{ Essai = $n; WER = $wer; Mots = (Get-Words $texte).Count; Texte = $texte }
    Write-Host ("Essai {0} : WER {1} %, {2} mots" -f $n, $wer, (Get-Words $texte).Count)
    Stop-Process -Id $np.Id -Force
    Start-Sleep -Milliseconds 800
}
$resultats | Format-List

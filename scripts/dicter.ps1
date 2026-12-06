<#
.SYNOPSIS
  Dicte une phrase de test dans la fenêtre au premier plan : Ctrl+Win, lecture du
  WAV sur les haut-parleurs, Ctrl+Win. Avec -Commande, Ctrl+Win+Maj (mode commande).
  Avec -Recette, la phrase est confiée à Voice (build `--features recette`) qui
  l'entend à la place du micro : utile quand les haut-parleurs n'atteignent pas
  le micro.

.EXAMPLE
  .\scripts\dicter.ps1 -Nom extrait
  .\scripts\dicter.ps1 -Nom commande -Commande
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string]$Nom,
    [switch]$Commande,
    [switch]$Recette,
    # Fenêtre à mettre au premier plan avant la dictée (handle décimal), facultatif.
    [long]$Fenetre = 0
)
$ErrorActionPreference = 'Stop'
$wav = Join-Path (Split-Path -Parent $PSScriptRoot) ".cache\fixtures\$Nom.wav"
if (-not (Test-Path $wav)) { throw "Fixture absente : $wav (lance scripts\fixtures-dictee.ps1)" }

Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class DicterKeys {
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)] struct INPUTUNION { [FieldOffset(0)] public KEYBDINPUT ki; [FieldOffset(0)] public long pad1; [FieldOffset(8)] public long pad2; [FieldOffset(16)] public long pad3; [FieldOffset(24)] public long pad4; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTUNION u; }
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    static INPUT K(ushort vk, bool up) { var i = new INPUT(); i.type = 1; i.u.ki.wVk = vk; i.u.ki.dwFlags = (up ? 2u : 0u) | (vk == 0x5B ? 1u : 0u); return i; }
    public static void Chord(params ushort[] vks) {
        var list = new System.Collections.Generic.List<INPUT>();
        foreach (var v in vks) list.Add(K(v, false));
        for (int j = vks.Length - 1; j >= 0; j--) list.Add(K(vks[j], true));
        foreach (var i in list) {
            if (SendInput(1, new[] { i }, Marshal.SizeOf(typeof(INPUT))) != 1) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            System.Threading.Thread.Sleep(20);
        }
    }
}
'@
# Revérifie que la fenêtre visée est toujours devant (une autre fenêtre a pu
# s'ouvrir entre-temps) ; sinon, Échap annule la dictée en cours sans coller.
function Test-Devant([switch]$Annuler) {
    if ($Fenetre -eq 0 -or [DicterKeys]::GetForegroundWindow() -eq [IntPtr]$Fenetre) { return }
    if ($Annuler) { [DicterKeys]::Chord(0x1B) }
    throw "La fenêtre $Fenetre n'est plus au premier plan : dictée annulée."
}
if ($Fenetre -ne 0) {
    # Une frappe neutre (VK 0xE8, sans effet) lève le verrou du premier plan.
    # Seulement si elle n'est pas déjà devant : Voice compte toute frappe comme un
    # déplacement possible du curseur (espace entre deux dictées).
    if ([DicterKeys]::GetForegroundWindow() -ne [IntPtr]$Fenetre) {
        [DicterKeys]::Chord(0xE8); [void][DicterKeys]::SetForegroundWindow([IntPtr]$Fenetre); Start-Sleep -Milliseconds 400
    }
    # Windows peut refuser le premier plan (jeu plein écran, autre appli active) :
    # ne jamais envoyer le raccourci ailleurs que dans la fenêtre visée.
    if ([DicterKeys]::GetForegroundWindow() -ne [IntPtr]$Fenetre) { throw "La fenêtre $Fenetre n'est pas au premier plan : dictée annulée." }
}
if ($Recette) {
    $voice = Join-Path $env:LOCALAPPDATA 'Voice\voice.exe'
    $duree = [int]((Get-Item $wav).Length / 32000 * 1000) + 500 + 800
    $arg = "--recette-wav=$wav"
    # Hors du conteneur de l'app Claude, l'instance réelle reçoit l'argument.
    Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = "`"$voice`" `"$arg`"" } | Out-Null
    Start-Sleep -Milliseconds 1500
    Test-Devant
    if ($Commande) { [DicterKeys]::Chord(0x11, 0x5B, 0x10) } else { [DicterKeys]::Chord(0x11, 0x5B) }
    Start-Sleep -Milliseconds $duree
} else {
    $player = New-Object System.Media.SoundPlayer $wav
    $player.Load()
    if ($Commande) { [DicterKeys]::Chord(0x11, 0x5B, 0x10) } else { [DicterKeys]::Chord(0x11, 0x5B) }
    Start-Sleep -Milliseconds 450
    $player.PlaySync()
    Start-Sleep -Milliseconds 400
}
Test-Devant -Annuler
[DicterKeys]::Chord(0x11, 0x5B)
Write-Host "Dictée « $Nom » envoyée."

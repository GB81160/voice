<#
.SYNOPSIS
  Affiche la VRAM dédiée utilisée sur la carte discrète, globale et par processus.

.DESCRIPTION
  Lit les compteurs de performance Windows
    \GPU Adapter Memory(*)\Dedicated Usage
    \GPU Process Memory(*)\Dedicated Usage
  et ne garde que les instances de la carte choisie. Les instances sont nommées par LUID
  d'adaptateur (luid_0x<haut>_0x<bas>_phys_0) ; le LUID de chaque carte est lu par DXGI
  (CreateDXGIFactory1, IDXGIFactory1::EnumAdapters1, IDXGIAdapter1::GetDesc1).

  Carte par défaut : l'adaptateur matériel qui a le plus de VRAM dédiée (la carte dédiée, pas l'iGPU).
  Go = 1024^3 octets, Mo = 1024^2 octets.

.PARAMETER Process
  Nom de processus sans .exe (ex. voice, llama-server). Somme sur tous ses PID.
  Sans ce paramètre : les 10 processus qui occupent le plus de VRAM sur la carte.

.PARAMETER Adapter
  Motif (wildcard) sur le nom DXGI de la carte, ex. "*Radeon*". Remplace le choix par défaut.

.PARAMETER Watch
  Rafraîchit chaque seconde (Ctrl+C pour arrêter) et suit le pic.

.PARAMETER Count
  Avec -Watch : nombre de relevés avant de s'arrêter (0 = sans fin).

.PARAMETER ListAdapters
  Liste les adaptateurs DXGI avec leur LUID et sort.

.EXAMPLE
  .\scripts\vram.ps1
  .\scripts\vram.ps1 -Process voice
  .\scripts\vram.ps1 -Process voice -Watch
  .\scripts\vram.ps1 -Process llama-server -Watch -Count 30
#>
[CmdletBinding()]
param(
    [string]$Process,
    [string]$Adapter,
    [switch]$Watch,
    [ValidateRange(0, 1000000)]
    [int]$Count = 0,
    [switch]$ListAdapters
)

$ErrorActionPreference = 'Stop'

if (-not ('VoiceVram.Dxgi' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

namespace VoiceVram
{
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct DXGI_ADAPTER_DESC1
    {
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
        public string Description;
        public uint VendorId;
        public uint DeviceId;
        public uint SubSysId;
        public uint Revision;
        public UIntPtr DedicatedVideoMemory;
        public UIntPtr DedicatedSystemMemory;
        public UIntPtr SharedSystemMemory;
        public uint LuidLowPart;
        public int LuidHighPart;
        public uint Flags;
    }

    public class AdapterInfo
    {
        public string Name;
        public uint VendorId;
        public uint DeviceId;
        public ulong DedicatedVideoMemory;
        public string Luid;
        public bool Software;
    }

    public static class Dxgi
    {
        [DllImport("dxgi.dll")]
        private static extern int CreateDXGIFactory1(ref Guid riid, out IntPtr factory);

        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate int EnumAdapters1Fn(IntPtr self, uint index, out IntPtr adapter);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)]
        private delegate int GetDesc1Fn(IntPtr self, out DXGI_ADAPTER_DESC1 desc);

        private const int DXGI_ERROR_NOT_FOUND = unchecked((int)0x887A0002);
        private const uint DXGI_ADAPTER_FLAG_SOFTWARE = 2;
        // Vtable slots: IUnknown 0-2, IDXGIObject 3-6, IDXGIFactory 7-11, IDXGIFactory1::EnumAdapters1 = 12.
        private const int SlotEnumAdapters1 = 12;
        // IDXGIAdapter 7-9 after IDXGIObject, IDXGIAdapter1::GetDesc1 = 10.
        private const int SlotGetDesc1 = 10;

        private static T Method<T>(IntPtr com, int slot)
        {
            IntPtr vtable = Marshal.ReadIntPtr(com);
            IntPtr fn = Marshal.ReadIntPtr(vtable, slot * IntPtr.Size);
            return (T)(object)Marshal.GetDelegateForFunctionPointer(fn, typeof(T));
        }

        public static List<AdapterInfo> Adapters()
        {
            var result = new List<AdapterInfo>();
            Guid iid = new Guid("770aae78-f26f-4dba-a829-253c83d1b387"); // IID_IDXGIFactory1
            IntPtr factory;
            int hr = CreateDXGIFactory1(ref iid, out factory);
            if (hr < 0) { Marshal.ThrowExceptionForHR(hr); }
            try
            {
                var enumAdapters = Method<EnumAdapters1Fn>(factory, SlotEnumAdapters1);
                for (uint i = 0; ; i++)
                {
                    IntPtr adapter;
                    hr = enumAdapters(factory, i, out adapter);
                    if (hr == DXGI_ERROR_NOT_FOUND) { break; }
                    if (hr < 0) { Marshal.ThrowExceptionForHR(hr); }
                    try
                    {
                        DXGI_ADAPTER_DESC1 desc;
                        hr = Method<GetDesc1Fn>(adapter, SlotGetDesc1)(adapter, out desc);
                        if (hr < 0) { Marshal.ThrowExceptionForHR(hr); }
                        result.Add(new AdapterInfo {
                            Name = desc.Description,
                            VendorId = desc.VendorId,
                            DeviceId = desc.DeviceId,
                            DedicatedVideoMemory = desc.DedicatedVideoMemory.ToUInt64(),
                            Luid = String.Format("luid_0x{0:x8}_0x{1:x8}", desc.LuidHighPart, desc.LuidLowPart),
                            Software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0
                        });
                    }
                    finally { Marshal.Release(adapter); }
                }
            }
            finally { Marshal.Release(factory); }
            return result;
        }
    }
}
'@
}

function Format-Size([double]$bytes) {
    '{0:N2} Go ({1:N0} Mo)' -f ($bytes / 1GB), ($bytes / 1MB)
}

$adapters = [VoiceVram.Dxgi]::Adapters()

if ($ListAdapters) {
    $adapters | Select-Object Name, Luid,
        @{ n = 'VRAM dédiée'; e = { Format-Size $_.DedicatedVideoMemory } },
        @{ n = 'Vendor'; e = { '0x{0:X4}' -f $_.VendorId } },
        @{ n = 'Device'; e = { '0x{0:X4}' -f $_.DeviceId } },
        Software | Format-Table -AutoSize
    return
}

if ($Adapter) {
    $card = $adapters | Where-Object { $_.Name -like $Adapter } | Select-Object -First 1
    if (-not $card) { Write-Error "Aucun adaptateur DXGI ne correspond à '$Adapter'. Voir -ListAdapters." }
} else {
    $card = $adapters | Where-Object { -not $_.Software } |
        Sort-Object DedicatedVideoMemory -Descending | Select-Object -First 1
    if (-not $card) { Write-Error 'Aucun adaptateur matériel trouvé par DXGI.' }
}
$luid = $card.Luid.ToLowerInvariant()

function Get-Sample {
    $samples = (Get-Counter -Counter '\GPU Adapter Memory(*)\Dedicated Usage', '\GPU Process Memory(*)\Dedicated Usage' -ErrorAction Stop).CounterSamples
    $total = 0.0
    $byPid = @{}
    foreach ($s in $samples) {
        $instance = $s.InstanceName.ToLowerInvariant()
        if (-not $instance.Contains($luid)) { continue }
        if ($s.Path -like '*\gpu adapter memory(*') {
            $total += $s.CookedValue
        } elseif ($instance -match '^pid_(\d+)_') {
            $procId = [int]$Matches[1]
            if ($byPid.ContainsKey($procId)) { $byPid[$procId] += $s.CookedValue } else { $byPid[$procId] = $s.CookedValue }
        }
    }
    [pscustomobject]@{ Time = Get-Date; Total = $total; ByPid = $byPid }
}

function Get-ProcessUsage($sample, [string]$name) {
    $pids = @(Get-Process -Name $name -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
    $sum = 0.0
    foreach ($p in $pids) { if ($sample.ByPid.ContainsKey($p)) { $sum += $sample.ByPid[$p] } }
    [pscustomobject]@{ Pids = $pids; Bytes = $sum }
}

Write-Host ("Carte : {0} ({1}), VRAM dédiée {2}" -f $card.Name, $card.Luid, (Format-Size $card.DedicatedVideoMemory))

if (-not $Watch) {
    $sample = Get-Sample
    Write-Host ("Utilisée (tous processus) : {0}" -f (Format-Size $sample.Total))
    if ($Process) {
        $usage = Get-ProcessUsage $sample $Process
        if ($usage.Pids.Count -eq 0) {
            Write-Host "Processus '$Process' introuvable."
        } else {
            Write-Host ("{0} (PID {1}) : {2}" -f $Process, ($usage.Pids -join ', '), (Format-Size $usage.Bytes))
        }
    } else {
        $sample.ByPid.GetEnumerator() | Where-Object { $_.Value -gt 0 } |
            Sort-Object Value -Descending | Select-Object -First 10 |
            ForEach-Object {
                $proc = Get-Process -Id $_.Key -ErrorAction SilentlyContinue
                [pscustomobject]@{
                    'PID'       = $_.Key
                    'Processus' = if ($proc) { $proc.ProcessName } else { '?' }
                    'Dédiée'    = Format-Size $_.Value
                }
            } | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
    }
    return
}

Write-Host 'Relevé chaque seconde, Ctrl+C pour arrêter.'
$peakTotal = 0.0
$peakProcess = 0.0
$n = 0
$clock = [Diagnostics.Stopwatch]::new()
while ($Count -eq 0 -or $n -lt $Count) {
    $clock.Restart()
    $sample = Get-Sample
    $n++
    if ($sample.Total -gt $peakTotal) { $peakTotal = $sample.Total }
    $line = '{0:HH:mm:ss}  carte {1:N0} Mo (pic {2:N0})' -f $sample.Time, ($sample.Total / 1MB), ($peakTotal / 1MB)
    if ($Process) {
        $usage = Get-ProcessUsage $sample $Process
        if ($usage.Bytes -gt $peakProcess) { $peakProcess = $usage.Bytes }
        $state = if ($usage.Pids.Count -eq 0) { 'absent' } else { '{0:N0} Mo' -f ($usage.Bytes / 1MB) }
        $line += '  {0} {1} (pic {2:N0} Mo)' -f $Process, $state, ($peakProcess / 1MB)
    }
    Write-Host $line
    # Get-Counter prend déjà une partie de la seconde : on ne dort que le reste.
    $rest = 1000 - [int]$clock.ElapsedMilliseconds
    if (($Count -eq 0 -or $n -lt $Count) -and $rest -gt 0) { Start-Sleep -Milliseconds $rest }
}
Write-Host ("Pic carte : {0}" -f (Format-Size $peakTotal))
if ($Process) { Write-Host ("Pic {0} : {1}" -f $Process, (Format-Size $peakProcess)) }

<#
.SYNOPSIS
  Redessine les icônes de la zone de notification (64x64) au format de l'icône
  de Voice : carré accent #df9654, V encre #282624, pastille d'état en bas à droite.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\icones-zone-notification.ps1
#>
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$out = Join-Path (Split-Path -Parent $PSScriptRoot) 'src-tauri\resources'

function New-TrayIcon([string]$Name, [System.Drawing.Color]$Dot) {
    $size = 64
    $bmp = New-Object System.Drawing.Bitmap $size, $size
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.Clear([System.Drawing.Color]::Transparent)

    # Carré à coins légèrement adoucis (même rayon relatif que voice-icon.svg).
    $r = 6
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $path.AddArc(0, 0, 2 * $r, 2 * $r, 180, 90)
    $path.AddArc($size - 2 * $r - 1, 0, 2 * $r, 2 * $r, 270, 90)
    $path.AddArc($size - 2 * $r - 1, $size - 2 * $r - 1, 2 * $r, 2 * $r, 0, 90)
    $path.AddArc(0, $size - 2 * $r - 1, 2 * $r, 2 * $r, 90, 90)
    $path.CloseFigure()
    $g.FillPath((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(0xdf, 0x96, 0x54))), $path)

    # Le V de voice-icon.svg, ramené de 1024 à 64 px.
    $k = $size / 1024.0
    $pts = @(@(232, 212), @(366, 212), @(512, 646), @(658, 212), @(792, 212), @(584, 812), @(440, 812)) |
        ForEach-Object { New-Object System.Drawing.PointF ([single]($_[0] * $k)), ([single]($_[1] * $k)) }
    $g.FillPolygon((New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(0x28, 0x26, 0x24))), [System.Drawing.PointF[]]$pts)

    if ($Dot -ne [System.Drawing.Color]::Empty) {
        # Pastille d'état cerclée de blanc, lisible sur une barre claire ou sombre.
        $g.FillEllipse([System.Drawing.Brushes]::White, 36, 36, 28, 28)
        $g.FillEllipse((New-Object System.Drawing.SolidBrush $Dot), 39, 39, 22, 22)
    }
    $g.Dispose()
    $bmp.Save((Join-Path $out "$Name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

$none = [System.Drawing.Color]::Empty
$rec = [System.Drawing.Color]::FromArgb(0x30, 0x2c, 0x29)
$busy = [System.Drawing.Color]::FromArgb(0xe9, 0xb6, 0x83)
$warn = [System.Drawing.Color]::FromArgb(0xb5, 0x42, 0x2e)

foreach ($suffix in '', '_dark') {
    New-TrayIcon "tray_idle$suffix" $none
    New-TrayIcon "tray_recording$suffix" $rec
    New-TrayIcon "tray_transcribing$suffix" $busy
    New-TrayIcon "tray_idle_warning$suffix" $warn
}
Write-Host "Icônes écrites dans $out"

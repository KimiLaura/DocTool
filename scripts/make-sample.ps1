# Generates samples/sample.emf: TrueType text + geometric lines, for testing
# emfdump / emfopt without opening AutoCAD.
param(
    [string]$Path = (Join-Path $PSScriptRoot '..\samples\sample.emf')
)

Add-Type -AssemblyName System.Drawing

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class SampleDC {
    [DllImport("user32.dll")] public static extern IntPtr GetDC(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern int ReleaseDC(IntPtr hWnd, IntPtr hDC);
}
"@

$dir = Split-Path -Parent $Path
if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }

$hdc = [SampleDC]::GetDC([IntPtr]::Zero)
try {
    $emf = New-Object System.Drawing.Imaging.Metafile(
        $Path, $hdc, [System.Drawing.Imaging.EmfType]::EmfOnly)
    try {
        $g = [System.Drawing.Graphics]::FromImage($emf)
        try {
            $g.Clear([System.Drawing.Color]::White)
            $font = New-Object System.Drawing.Font(
                'Arial', 24, [System.Drawing.FontStyle]::Regular)
            try {
                # Keep the script ASCII-only so Windows PowerShell 5.1 reads it
                # correctly regardless of the file's ANSI/UTF-8 encoding.
                $cn = [Text.Encoding]::UTF8.GetString(
                    [Convert]::FromBase64String('5paH5a2X57KX57uG'))
                $g.DrawString("Hello BetterWMF $cn", $font,
                    [System.Drawing.Brushes]::Black, 20, 20)
            } finally { $font.Dispose() }

            $pen = New-Object System.Drawing.Pen([System.Drawing.Color]::Red, 1)
            try {
                $g.DrawLine($pen, 20, 100, 400, 100)
                $g.DrawRectangle($pen, 20, 140, 200, 100)
            } finally { $pen.Dispose() }
        } finally { $g.Dispose() }
    } finally { $emf.Dispose() }
} finally {
    [SampleDC]::ReleaseDC([IntPtr]::Zero, $hdc) | Out-Null
}

Get-Item $Path | Select-Object Length, FullName

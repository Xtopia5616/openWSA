#requires -Version 5.1
<#
.SYNOPSIS
    Reads scores and timer warnings from a Geekbench result screenshot using Windows OCR.
.DESCRIPTION
    Accepts crosvm PNG and gameDroid P6 PPM captures. Windows PowerShell 5.1 hosts the
    WinRT OCR engine. Missing or unreadable scores leave the run unvalidated.
#>
param([Parameter(Mandatory)][string]$Path)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]
$null = [Windows.Storage.Streams.IRandomAccessStream,Windows.Storage.Streams,ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.SoftwareBitmap,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrResult,Windows.Foundation,ContentType=WindowsRuntime]
$null = [Windows.Globalization.Language,Windows.Globalization,ContentType=WindowsRuntime]
$asTask = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.IsGenericMethod -and $_.GetParameters().Length -eq 1 -and
    $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
} | Select-Object -First 1
function Wait-WindowsRuntimeOperation($Operation,[type]$ResultType) {
    $task = $asTask.MakeGenericMethod($ResultType).Invoke($null,@($Operation))
    $task.GetAwaiter().GetResult()
}
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language]::new('en-US'))
if (-not $engine) { $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages() }
if (-not $engine) { throw 'No Windows OCR language is available.' }
$stream = $null
$bitmap = $null
try {
    if ([IO.Path]::GetExtension($Path) -eq '.ppm') {
        # gameDroid emits binary P6 with one RGB8 pixel per three bytes and no row padding.
        Add-Type -TypeDefinition @"
using System;
using System.IO;
using System.Text;

public static class M0Ppm {
    public static byte[] BGRA(string path, out int width, out int height) {
        byte[] source = File.ReadAllBytes(path);
        int end = 0;
        for (int i = 0; i < 3; ++i) {
            end = Array.IndexOf(source, (byte)10, end);
            if (end < 0) throw new InvalidDataException("Invalid PPM header.");
            ++end;
        }
        string[] header = Encoding.ASCII.GetString(source, 0, end).Split(
            (char[])null, StringSplitOptions.RemoveEmptyEntries);
        if (header.Length != 4 || header[0] != "P6" || header[3] != "255"
            || !int.TryParse(header[1], out width) || !int.TryParse(header[2], out height)
            || width <= 0 || height <= 0 || (long)width * height * 3 != source.Length - end) {
            throw new InvalidDataException("Expected a gameDroid P6/RGB8 screenshot.");
        }
        byte[] pixels = new byte[checked(width * height * 4)];
        for (int i = end, j = 0; i < source.Length; i += 3, j += 4) {
            pixels[j] = source[i + 2];
            pixels[j + 1] = source[i + 1];
            pixels[j + 2] = source[i];
            pixels[j + 3] = 255;
        }
        return pixels;
    }
}
"@
        $width = 0
        $height = 0
        $pixels = [M0Ppm]::BGRA($Path, [ref]$width, [ref]$height)
        $buffer = [System.Runtime.InteropServices.WindowsRuntime.WindowsRuntimeBufferExtensions]::AsBuffer($pixels)
        $bitmap = [Windows.Graphics.Imaging.SoftwareBitmap]::CreateCopyFromBuffer(
            $buffer, [Windows.Graphics.Imaging.BitmapPixelFormat]::Bgra8, $width, $height)
    } else {
        $file = Wait-WindowsRuntimeOperation ([Windows.Storage.StorageFile]::GetFileFromPathAsync($Path)) ([Windows.Storage.StorageFile])
        $stream = Wait-WindowsRuntimeOperation ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
        $decoder = Wait-WindowsRuntimeOperation ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
        $bitmap = Wait-WindowsRuntimeOperation ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
    }
    $result=Wait-WindowsRuntimeOperation ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
    $lines = @($result.Lines | ForEach-Object { $_.Text })
    $text = $lines -join [Environment]::NewLine
    $single = [regex]::Match($text, '(?im)^\s*([1-9](?:[ \t]*\d){1,4})[ \t]*\r?\n[ \t]*single.core score\b')
    $multi = [regex]::Match($text, '(?im)^\s*([1-9](?:[ \t]*\d){1,4})[ \t]*\r?\n[ \t]*multi.core score\b')
    if (-not $single.Success -or -not $multi.Success) {
        throw 'Result screenshot does not contain both Geekbench scores.'
    }
    [ordered]@{
        single_core = [int]($single.Groups[1].Value -replace '[ 	]', '')
        multi_core = [int]($multi.Groups[1].Value -replace '[ 	]', '')
        timer_warning = $text -match '(?im)^\s*[iIl1]nvalid\s*$|timers on this system|benchmark result .*invalid'
        recognized_text = $text
    } | ConvertTo-Json -Compress
} finally {
    if ($bitmap) { $bitmap.Dispose() }
    if ($stream) { $stream.Dispose() }
}

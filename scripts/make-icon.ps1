#requires -Version 7
# 生成 GitGate 图标资源：assets\icon.png（256×256）、assets\icon_256.rgba（RGBA 原始字节）、assets\icon.ico（多尺寸 PNG-in-ICO）
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
$assets = Join-Path $root 'assets'
New-Item -ItemType Directory -Force -Path $assets | Out-Null

function New-LogoBitmap([int]$size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $s = [single]$size
    # 圆角方形背景（蓝色渐变）
    $r = $s * 0.24
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2.0
    $path.AddArc(0, 0, $d, $d, 180, 90)
    $path.AddArc($s - $d, 0, $d, $d, 270, 90)
    $path.AddArc($s - $d, $s - $d, $d, $d, 0, 90)
    $path.AddArc(0, $s - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    $rect = New-Object System.Drawing.RectangleF(0, 0, $s, $s)
    $c1 = [System.Drawing.Color]::FromArgb(255, 0x2E, 0x7F, 0xE6)
    $c2 = [System.Drawing.Color]::FromArgb(255, 0x12, 0x3A, 0x70)
    $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush($rect, $c1, $c2, [single]55)
    $g.FillPath($brush, $path)

    $white = [System.Drawing.Color]::FromArgb(255, 0xF2, 0xF8, 0xFF)
    $wb = New-Object System.Drawing.SolidBrush($white)

    function Fill-RR([System.Drawing.Graphics]$g, [single]$x, [single]$y, [single]$w, [single]$h, [single]$rad, [System.Drawing.Brush]$b) {
        $p = New-Object System.Drawing.Drawing2D.GraphicsPath
        $dd = [Math]::Min($rad * 2.0, [Math]::Min($w, $h))
        $p.AddArc($x, $y, $dd, $dd, 180, 90)
        $p.AddArc($x + $w - $dd, $y, $dd, $dd, 270, 90)
        $p.AddArc($x + $w - $dd, $y + $h - $dd, $dd, $dd, 0, 90)
        $p.AddArc($x, $y + $h - $dd, $dd, $dd, 90, 90)
        $p.CloseFigure()
        $g.FillPath($b, $p)
        $p.Dispose()
    }

    # 闸门：顶梁 + 两根立柱
    Fill-RR $g ($s * 0.24) ($s * 0.22) ($s * 0.52) ($s * 0.11) ($s * 0.055) $wb
    Fill-RR $g ($s * 0.24) ($s * 0.22) ($s * 0.11) ($s * 0.54) ($s * 0.055) $wb
    Fill-RR $g ($s * 0.65) ($s * 0.22) ($s * 0.11) ($s * 0.54) ($s * 0.055) $wb

    # 穿过闸门的数据流 + 箭头（圆头圆角）
    $pen = New-Object System.Drawing.Pen($white, [single]($s * 0.07))
    $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
    $y = [single]($s * 0.52)
    $g.DrawLine($pen, [single]($s * 0.07), $y, [single]($s * 0.72), $y)
    $g.DrawLine($pen, [single]($s * 0.78), [single]($s * 0.40), [single]($s * 0.93), $y)
    $g.DrawLine($pen, [single]($s * 0.78), [single]($s * 0.64), [single]($s * 0.93), $y)

    $pen.Dispose()
    $wb.Dispose()
    $brush.Dispose()
    $path.Dispose()
    $g.Dispose()
    return $bmp
}

# 1) 256×256 PNG 与 RGBA 原始字节
$bmp256 = New-LogoBitmap 256
$pngPath = Join-Path $assets 'icon.png'
$bmp256.Save($pngPath, [System.Drawing.Imaging.ImageFormat]::Png)

$rect = New-Object System.Drawing.Rectangle(0, 0, 256, 256)
$data = $bmp256.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$stride = $data.Stride
$raw = New-Object byte[] ($stride * 256)
[System.Runtime.InteropServices.Marshal]::Copy($data.Scan0, $raw, 0, $raw.Length)
$bmp256.UnlockBits($data)
$rgba = New-Object byte[] (256 * 256 * 4)
for ($y = 0; $y -lt 256; $y++) {
    for ($x = 0; $x -lt 256; $x++) {
        $si = $y * $stride + $x * 4
        $di = ($y * 256 + $x) * 4
        $rgba[$di] = $raw[$si + 2]       # R
        $rgba[$di + 1] = $raw[$si + 1]   # G
        $rgba[$di + 2] = $raw[$si]       # B
        $rgba[$di + 3] = $raw[$si + 3]   # A
    }
}
[System.IO.File]::WriteAllBytes((Join-Path $assets 'icon_256.rgba'), $rgba)
$bmp256.Dispose()

# 2) 多尺寸 PNG-in-ICO
$sizes = @(16, 24, 32, 48, 64, 128, 256)
$frames = @()
foreach ($sz in $sizes) {
    $b = New-LogoBitmap $sz
    $ms = New-Object System.IO.MemoryStream
    $b.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $frames += , @{ size = $sz; bytes = $ms.ToArray() }
    $ms.Dispose()
    $b.Dispose()
}
$ico = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter($ico)
$bw.Write([uint16]0)                 # reserved
$bw.Write([uint16]1)                 # type = ICO
$bw.Write([uint16]$frames.Count)
$offset = 6 + 16 * $frames.Count
foreach ($f in $frames) {
    $szByte = if ($f.size -ge 256) { 0 } else { $f.size }
    $bw.Write([byte]$szByte)
    $bw.Write([byte]$szByte)
    $bw.Write([byte]0)
    $bw.Write([byte]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]32)
    $bw.Write([uint32]$f.bytes.Length)
    $bw.Write([uint32]$offset)
    $offset += $f.bytes.Length
}
foreach ($f in $frames) { $bw.Write($f.bytes) }
$bw.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $assets 'icon.ico'), $ico.ToArray())
$bw.Dispose()
$ico.Dispose()

Write-Host "已生成图标：icon.png / icon_256.rgba（$($rgba.Length) 字节）/ icon.ico（$($frames.Count) 个尺寸）"

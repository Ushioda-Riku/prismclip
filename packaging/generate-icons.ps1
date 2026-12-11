<#
.SYNOPSIS
    Generates Microsoft Store (MSIX) PNG icon assets and multi-resolution Win32 ICO for PrismClip.
#>
param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot)
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Add-Type -AssemblyName System.Drawing

$assetsDir = Join-Path $RepoRoot "packaging\msix\Assets"
$icoDir = Join-Path $RepoRoot "assets"
New-Item -ItemType Directory -Force -Path $assetsDir | Out-Null
New-Item -ItemType Directory -Force -Path $icoDir | Out-Null

function New-RoundedRectPath {
    param([float]$x, [float]$y, [float]$w, [float]$h, [float]$r)
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function Render-PrismClipSquare {
    param([int]$Size, [bool]$Unplated = $false)
    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $s = [float]$Size / 512.0

    # Background Fluent 2 squircle plate
    if (-not $Unplated) {
        $pad = [float](24.0 * $s)
        $bw = [float]($Size - 2 * $pad)
        $plate = New-RoundedRectPath $pad $pad $bw $bw ([float](104.0 * $s))
        $bgBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
            [System.Drawing.PointF]::new(0.0, 0.0),
            [System.Drawing.PointF]::new([float]$Size, [float]$Size),
            [System.Drawing.Color]::FromArgb(255, 18, 25, 42),
            [System.Drawing.Color]::FromArgb(255, 29, 43, 72)
        )
        $g.FillPath($bgBrush, $plate)
        $rimPen = [System.Drawing.Pen]::new([System.Drawing.Color]::FromArgb(72, 255, 255, 255), [float][Math]::Max(1.0, 5.0 * $s))
        $g.DrawPath($rimPen, $plate)
        $rimPen.Dispose()
        $bgBrush.Dispose()
        $plate.Dispose()
    }

    # Clipboard body
    $cx = [float](128.0 * $s)
    $cy = [float](108.0 * $s)
    $cw = [float](256.0 * $s)
    $ch = [float](312.0 * $s)
    $clipPath = New-RoundedRectPath $cx $cy $cw $ch ([float](34.0 * $s))
    $clipBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
        [System.Drawing.PointF]::new($cx, $cy),
        [System.Drawing.PointF]::new([float]($cx + $cw), [float]($cy + $ch)),
        [System.Drawing.Color]::FromArgb(238, 240, 247, 255),
        [System.Drawing.Color]::FromArgb(228, 198, 224, 255)
    )
    $g.FillPath($clipBrush, $clipPath)
    $clipBrush.Dispose()
    $clipPath.Dispose()

    # Clipboard top clasp
    $claspPath = New-RoundedRectPath ([float](192.0 * $s)) ([float](74.0 * $s)) ([float](128.0 * $s)) ([float](58.0 * $s)) ([float](20.0 * $s))
    $claspBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
        [System.Drawing.PointF]::new([float](192.0 * $s), [float](74.0 * $s)),
        [System.Drawing.PointF]::new([float](320.0 * $s), [float](132.0 * $s)),
        [System.Drawing.Color]::FromArgb(255, 56, 189, 248),
        [System.Drawing.Color]::FromArgb(255, 99, 102, 241)
    )
    $g.FillPath($claspBrush, $claspPath)
    $claspBrush.Dispose()
    $claspPath.Dispose()

    # Refracted Prism triangle inside clipboard
    $tri = [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new([float](256.0 * $s), [float](168.0 * $s)),
        [System.Drawing.PointF]::new([float](346.0 * $s), [float](336.0 * $s)),
        [System.Drawing.PointF]::new([float](166.0 * $s), [float](336.0 * $s))
    )
    $triBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
        [System.Drawing.PointF]::new([float](166.0 * $s), [float](168.0 * $s)),
        [System.Drawing.PointF]::new([float](346.0 * $s), [float](336.0 * $s)),
        [System.Drawing.Color]::FromArgb(255, 14, 165, 233),
        [System.Drawing.Color]::FromArgb(255, 139, 92, 246)
    )
    $g.FillPolygon($triBrush, $tri)
    $triBrush.Dispose()

    # Inner luminous facet
    $facet = [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new([float](256.0 * $s), [float](168.0 * $s)),
        [System.Drawing.PointF]::new([float](346.0 * $s), [float](336.0 * $s)),
        [System.Drawing.PointF]::new([float](256.0 * $s), [float](294.0 * $s))
    )
    $facetBrush = [System.Drawing.SolidBrush]::new([System.Drawing.Color]::FromArgb(95, 255, 255, 255))
    $g.FillPolygon($facetBrush, $facet)
    $facetBrush.Dispose()

    # Spectrum accent bar beneath prism
    $barPath = New-RoundedRectPath ([float](176.0 * $s)) ([float](360.0 * $s)) ([float](160.0 * $s)) ([float](20.0 * $s)) ([float](10.0 * $s))
    $barBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
        [System.Drawing.PointF]::new([float](176.0 * $s), [float](360.0 * $s)),
        [System.Drawing.PointF]::new([float](336.0 * $s), [float](360.0 * $s)),
        [System.Drawing.Color]::FromArgb(255, 56, 189, 248),
        [System.Drawing.Color]::FromArgb(255, 192, 132, 252)
    )
    $g.FillPath($barBrush, $barPath)
    $barBrush.Dispose()
    $barPath.Dispose()

    $g.Dispose()
    return $bmp
}

function Resize-Bitmap {
    param([System.Drawing.Bitmap]$Src, [int]$W, [int]$H)
    $dst = New-Object System.Drawing.Bitmap($W, $H, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($dst)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.DrawImage($Src, 0, 0, $W, $H)
    $g.Dispose()
    return $dst
}

function Render-WideTile {
    param([System.Drawing.Bitmap]$Icon512, [int]$W, [int]$H, [string]$OutPath)
    $bmp = New-Object System.Drawing.Bitmap($W, $H, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $bgBrush = [System.Drawing.Drawing2D.LinearGradientBrush]::new(
        [System.Drawing.PointF]::new(0.0, 0.0),
        [System.Drawing.PointF]::new([float]$W, [float]$H),
        [System.Drawing.Color]::FromArgb(255, 18, 25, 42),
        [System.Drawing.Color]::FromArgb(255, 29, 43, 72)
    )
    $g.FillRectangle($bgBrush, 0, 0, $W, $H)
    $bgBrush.Dispose()

    $iconSize = [int]([Math]::Round($H * 0.64))
    $ix = [int](($W - $iconSize) / 2)
    $iy = [int](($H - $iconSize) / 2)
    $g.DrawImage($Icon512, $ix, $iy, $iconSize, $iconSize)
    $g.Dispose()
    $bmp.Save($OutPath, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

$masterPlated = Render-PrismClipSquare 512 $false
$masterUnplated = Render-PrismClipSquare 512 $true

$squareTargets = @(
    @{ Name = "StoreLogo.png"; Size = 50; Unplated = $false },
    @{ Name = "StoreLogo.scale-200.png"; Size = 100; Unplated = $false },
    @{ Name = "Square44x44Logo.png"; Size = 44; Unplated = $false },
    @{ Name = "Square44x44Logo.scale-200.png"; Size = 88; Unplated = $false },
    @{ Name = "Square44x44Logo.targetsize-24_altform-unplated.png"; Size = 24; Unplated = $true },
    @{ Name = "Square44x44Logo.targetsize-32_altform-unplated.png"; Size = 32; Unplated = $true },
    @{ Name = "Square44x44Logo.targetsize-48_altform-unplated.png"; Size = 48; Unplated = $true },
    @{ Name = "Square44x44Logo.targetsize-256_altform-unplated.png"; Size = 256; Unplated = $true },
    @{ Name = "Square150x150Logo.png"; Size = 150; Unplated = $false },
    @{ Name = "Square150x150Logo.scale-200.png"; Size = 300; Unplated = $false }
)

foreach ($t in $squareTargets) {
    $src = if ($t.Unplated) { $masterUnplated } else { $masterPlated }
    $img = Resize-Bitmap $src $t.Size $t.Size
    $img.Save((Join-Path $assetsDir $t.Name), [System.Drawing.Imaging.ImageFormat]::Png)
    $img.Dispose()
}

Render-WideTile $masterPlated 310 150 (Join-Path $assetsDir "Wide310x150Logo.png")
Render-WideTile $masterPlated 620 300 (Join-Path $assetsDir "Wide310x150Logo.scale-200.png")
Render-WideTile $masterPlated 620 300 (Join-Path $assetsDir "SplashScreen.png")

# Build multi-resolution PNG-encoded Win32 ICO (16, 24, 32, 48, 64, 256)
$icoSizes = @(16, 24, 32, 48, 64, 256)
$pngBlobs = @()
foreach ($sz in $icoSizes) {
    $img = Resize-Bitmap $masterPlated $sz $sz
    $ms = New-Object System.IO.MemoryStream
    $img.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $pngBlobs += ,($ms.ToArray())
    $ms.Dispose()
    $img.Dispose()
}

$icoPath = Join-Path $icoDir "prismclip.ico"
$fs = [System.IO.File]::Open($icoPath, [System.IO.FileMode]::Create)
$bw = New-Object System.IO.BinaryWriter($fs)
# ICONDIR header
$bw.Write([uint16]0)
$bw.Write([uint16]1)
$bw.Write([uint16]$icoSizes.Count)

$offset = 6 + 16 * $icoSizes.Count
for ($i = 0; $i -lt $icoSizes.Count; $i++) {
    $sz = $icoSizes[$i]
    $blob = $pngBlobs[$i]
    $dim = [byte]0
    if ($sz -lt 256) { $dim = [byte]$sz }
    $bw.Write($dim)
    $bw.Write($dim)
    $bw.Write([byte]0)
    $bw.Write([byte]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]32)
    $bw.Write([uint32]$blob.Length)
    $bw.Write([uint32]$offset)
    $offset += $blob.Length
}
foreach ($blob in $pngBlobs) {
    $bw.Write($blob)
}
$bw.Flush()
$bw.Dispose()
$fs.Dispose()

$masterPlated.Dispose()
$masterUnplated.Dispose()
Write-Host "Generated MSIX PNG assets in $assetsDir and ICO at $icoPath"

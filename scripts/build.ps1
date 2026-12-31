#requires -Version 7
<#
.SYNOPSIS
  一键构建 GitGate：Rust 测试 → release 可执行文件 → dist 打包（zip）。

.DESCRIPTION
  所有缓存与临时文件都写入项目内的 .runtime\ 与 target\，不向 C 盘用户临时目录写文件。
  产物：
    target\release\gitgate.exe              桌面端单文件（CPUI 界面 + 图标）
    target\release\gitgate-cli.exe          命令行
    dist\GitGate\                           可分发目录（exe + README.md + LICENSE + docs）
    dist\GitGate-<version>-win64.zip        便携压缩包

.PARAMETER SkipTests
  跳过 cargo test（单元测试 + 集成测试）。

.PARAMETER SkipPackage
  只构建 exe，不生成 dist 目录与 zip。

.EXAMPLE
  pwsh -File scripts\build.ps1
  pwsh -File scripts\build.ps1 -SkipTests
#>
param(
    [switch]$SkipTests,
    [switch]$SkipPackage
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$runtime = Join-Path $root '.runtime'
foreach ($d in @($runtime, (Join-Path $runtime 'tmp'))) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}

# 全程不写 C 盘临时目录：TEMP/TMP/Cargo target 全部落在项目内
$env:TEMP = Join-Path $runtime 'tmp'
$env:TMP = $env:TEMP
$env:CARGO_TARGET_DIR = Join-Path $root 'target'
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (-not (($env:PATH -split ';') | Where-Object { $_ -and (Test-Path (Join-Path $_ 'cargo.exe')) })) {
    $env:PATH = "$cargoBin;$env:PATH"
}

$versionLine = Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
$version = if ($versionLine) { $versionLine.Matches[0].Groups[1].Value } else { '0.0.0' }

Push-Location $root
try {
    if (-not $SkipTests) {
        Write-Host '[1/3] 运行 Rust 测试（单元 + 集成）…' -ForegroundColor Cyan
        cargo test
        if ($LASTEXITCODE -ne 0) { throw "cargo test 失败（exit $LASTEXITCODE）" }
    } else {
        Write-Host '[1/3] 跳过测试' -ForegroundColor DarkGray
    }

    Write-Host '[2/3] 构建 release 可执行文件…' -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release 失败（exit $LASTEXITCODE）" }

    $exe = Join-Path $root 'target\release\gitgate.exe'
    $cli = Join-Path $root 'target\release\gitgate-cli.exe'
    if (-not (Test-Path $exe)) { throw "找不到构建产物：$exe" }
    if (-not (Test-Path $cli)) { throw "找不到构建产物：$cli" }

    if (-not $SkipPackage) {
        Write-Host '[3/3] 打包 dist…' -ForegroundColor Cyan
        # 先在 .runtime\pkg 组出干净的发布目录再压缩，避免把运行期 data/logs/tmp 打进 zip
        $pkg = Join-Path $runtime 'pkg\GitGate'
        if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
        New-Item -ItemType Directory -Force -Path $pkg | Out-Null
        New-Item -ItemType Directory -Force -Path (Join-Path $pkg 'docs') | Out-Null
        Copy-Item $exe (Join-Path $pkg 'gitgate.exe')
        Copy-Item $cli (Join-Path $pkg 'gitgate-cli.exe')
        foreach ($f in @('README.md', 'LICENSE')) {
            $src = Join-Path $root $f
            if (Test-Path $src) { Copy-Item $src (Join-Path $pkg $f) }
        }
        Get-ChildItem (Join-Path $root 'docs') -Filter '*.md' -ErrorAction SilentlyContinue | ForEach-Object {
            Copy-Item $_.FullName (Join-Path $pkg "docs\$($_.Name)")
        }
        $zipDir = Join-Path $root 'dist'
        New-Item -ItemType Directory -Force -Path $zipDir | Out-Null
        $zip = Join-Path $zipDir "GitGate-$version-win64.zip"
        if (Test-Path $zip) { Remove-Item -Force $zip }
        Compress-Archive -Path (Join-Path $pkg '*') -DestinationPath $zip -CompressionLevel Optimal

        # 覆盖 dist\GitGate 时只替换发布文件，保留同级 data/（配置、日志、备份）
        $dist = Join-Path $root 'dist\GitGate'
        New-Item -ItemType Directory -Force -Path $dist | Out-Null
        foreach ($f in @('gitgate.exe', 'gitgate-cli.exe', 'README.md', 'LICENSE')) {
            $src = Join-Path $pkg $f
            if (Test-Path $src) { Copy-Item $src (Join-Path $dist $f) -Force }
        }
        $distDocs = Join-Path $dist 'docs'
        New-Item -ItemType Directory -Force -Path $distDocs | Out-Null
        Get-ChildItem (Join-Path $pkg 'docs') -Filter '*.md' | ForEach-Object {
            Copy-Item $_.FullName (Join-Path $distDocs $_.Name) -Force
        }
        Write-Host '构建完成：' -ForegroundColor Green
        Write-Host "  exe : $exe ($([math]::Round((Get-Item $exe).Length / 1MB, 2)) MB)" -ForegroundColor Green
        Write-Host "  cli : $cli ($([math]::Round((Get-Item $cli).Length / 1MB, 2)) MB)" -ForegroundColor Green
        Write-Host "  dir : $dist" -ForegroundColor Green
        Write-Host "  zip : $zip ($([math]::Round((Get-Item $zip).Length / 1MB, 2)) MB)" -ForegroundColor Green
    } else {
        Write-Host "构建完成：$exe" -ForegroundColor Green
    }
} finally {
    Pop-Location
}

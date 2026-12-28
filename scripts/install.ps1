#Requires -Version 5.1
<#
.SYNOPSIS
  zpack Windows 一行安装 / 离线拉包脚本（支持自定义安装目录与 SHA256 自动校验）。

.EXAMPLE
  # 默认安装到 %LOCALAPPDATA%\zpack\bin
  irm https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.ps1 | iex

.EXAMPLE
  # 自定义安装目录
  $env:ZPACK_INSTALL_DIR="D:\Tools\zpack"; irm https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.ps1 | iex

.EXAMPLE
  # 安装或拉取桌面版安装包（gui）
  $env:ZPACK_EDITION="gui"; irm https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.ps1 | iex

.EXAMPLE
  # 仅拉取离线压缩包到桌面（适合刻盘）
  $env:ZPACK_DOWNLOAD_ONLY="1"; $env:ZPACK_INSTALL_DIR="$HOME\Desktop"; irm https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.ps1 | iex
#>
param(
  [string]$Dir = $env:ZPACK_INSTALL_DIR,
  [ValidateSet("cli", "gui")]
  [string]$Edition = $(if ($env:ZPACK_EDITION) { $env:ZPACK_EDITION } else { "cli" }),
  [string]$Version = $(if ($env:ZPACK_VERSION) { $env:ZPACK_VERSION } else { "latest" }),
  [string]$Repo = $(if ($env:ZPACK_REPO) { $env:ZPACK_REPO } else { "guohub8080/zpack" }),
  [string]$Mirror = $env:ZPACK_GITHUB_MIRROR,
  [string]$BaseUrl = $env:ZPACK_BASE_URL,
  [switch]$DownloadOnly,
  [switch]$NoModifyPath
)

$ErrorActionPreference = "Stop"

function Sync-AgentSkills {
  param([string]$ZpackExe)
  if ([string]::IsNullOrWhiteSpace($ZpackExe) -or -not (Test-Path -LiteralPath $ZpackExe)) {
    return
  }
  foreach ($SkillRoot in @(
    (Join-Path $HOME ".agents\skills"),
    (Join-Path $HOME ".claude\skills")
  )) {
    if (Test-Path -LiteralPath $SkillRoot -PathType Container) {
      try {
        & $ZpackExe skill --install $SkillRoot | Out-Null
        Write-Host "✓ 已自动同步 AI Agent 技能文档: $(Join-Path $SkillRoot 'zpack\SKILL.md')"
      } catch {}
    }
  }
}

if (-not $DownloadOnly -and ($env:ZPACK_DOWNLOAD_ONLY -eq "1" -or $env:ZPACK_DOWNLOAD_ONLY -eq "true")) {
  $DownloadOnly = $true
}
if (-not $NoModifyPath -and ($env:ZPACK_NO_MODIFY_PATH -eq "1" -or $env:ZPACK_NO_MODIFY_PATH -eq "true")) {
  $NoModifyPath = $true
}

$Asset = if ($Edition -eq "gui") { "zpack-windows-x86_64-setup.exe" } else { "zpack-windows-x86_64.zip" }

if ([string]::IsNullOrWhiteSpace($Dir)) {
  if ($DownloadOnly) {
    $Dir = (Get-Location).Path
  } else {
    $LocalAppData = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $HOME "AppData\Local" }
    $Dir = Join-Path $LocalAppData "zpack\bin"
  }
}

if (-not [string]::IsNullOrWhiteSpace($BaseUrl)) {
  $DownloadBase = $BaseUrl.TrimEnd("/")
} else {
  if ($Version -eq "latest") {
    $RawBase = "https://github.com/$Repo/releases/latest/download"
  } else {
    $RawBase = "https://github.com/$Repo/releases/download/$Version"
  }
  if (-not [string]::IsNullOrWhiteSpace($Mirror)) {
    $DownloadBase = "$($Mirror.TrimEnd('/'))/$RawBase"
  } else {
    $DownloadBase = $RawBase
  }
}

$AssetUrl = "$DownloadBase/$Asset"
$SumsUrl = "$DownloadBase/SHA256SUMS.txt"

$WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("zpack-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null

try {
  Write-Host "==> 准备拉取 $Asset（版本: $Version）"
  Write-Host "    来源: $AssetUrl"
  $ZipPath = Join-Path $WorkDir $Asset
  Invoke-WebRequest -Uri $AssetUrl -OutFile $ZipPath -UseBasicParsing

  $ExpectedSha = $null
  try {
    $SumsPath = Join-Path $WorkDir "SHA256SUMS.txt"
    Invoke-WebRequest -Uri $SumsUrl -OutFile $SumsPath -UseBasicParsing
    foreach ($Line in Get-Content -Path $SumsPath) {
      if ($Line -match "^\s*([0-9a-fA-F]{64})\s+\*?$([Regex]::Escape($Asset))\s*$") {
        $ExpectedSha = $Matches[1].ToLowerInvariant()
        break
      }
    }
  } catch {
    Write-Host "! 未找到远端 SHA256SUMS.txt，跳过校验"
  }

  if ($ExpectedSha) {
    $ActualSha = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualSha -ne $ExpectedSha) {
      throw "SHA256 校验失败！预期: $ExpectedSha 实际: $ActualSha"
    }
    Write-Host "✓ SHA256 校验通过: $ActualSha"
  }

  New-Item -ItemType Directory -Path $Dir -Force | Out-Null
  $ResolvedDir = (Resolve-Path -Path $Dir).Path

  if ($DownloadOnly) {
    $DestAsset = Join-Path $ResolvedDir $Asset
    Copy-Item -Path $ZipPath -Destination $DestAsset -Force
    if ($ExpectedSha) {
      Set-Content -Path "$DestAsset.sha256" -Value "$ExpectedSha  $Asset" -Encoding ASCII
    }
    Write-Host "✓ 离线安装包已保存至: $DestAsset"
    return
  }

  if ($Edition -eq "gui") {
    $SetupDest = Join-Path $ResolvedDir $Asset
    Copy-Item -Path $ZipPath -Destination $SetupDest -Force
    Write-Host "✓ 正在启动 Windows 桌面版安装向导: $SetupDest"
    Start-Process -FilePath $SetupDest -Wait
    $LocalAppData = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $HOME "AppData\Local" }
    $GuiBundledCli = Join-Path $LocalAppData "Programs\zpack\zpack.exe"
    if (Test-Path -LiteralPath $GuiBundledCli) {
      Sync-AgentSkills -ZpackExe $GuiBundledCli
    }
    return
  }

  $ExtractDir = Join-Path $WorkDir "extracted"
  Expand-Archive -Path $ZipPath -DestinationPath $ExtractDir -Force
  $ExeSource = Get-ChildItem -Path $ExtractDir -Filter "zpack.exe" -Recurse | Select-Object -First 1
  if (-not $ExeSource) {
    throw "归档内未找到 zpack.exe"
  }

  $ExeDest = Join-Path $ResolvedDir "zpack.exe"
  Copy-Item -Path $ExeSource.FullName -Destination $ExeDest -Force
  Write-Host "✓ zpack 已安装至: $ExeDest"
  & $ExeDest --version
  Sync-AgentSkills -ZpackExe $ExeDest

  if (-not $NoModifyPath) {
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $Segments = if ($UserPath) { $UserPath.Split(";") | Where-Object { $_ -ne "" } } else { @() }
    $AlreadyPresent = $Segments | Where-Object { $_.TrimEnd("\") -ieq $ResolvedDir.TrimEnd("\") }
    if (-not $AlreadyPresent) {
      $NewPath = if ([string]::IsNullOrWhiteSpace($UserPath)) { $ResolvedDir } else { "$UserPath;$ResolvedDir" }
      [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
      Write-Host "✓ 已将 $ResolvedDir 加入当前用户 PATH（重新打开终端生效）"
    }
  }
} finally {
  Remove-Item -Path $WorkDir -Recurse -Force -ErrorAction SilentlyContinue
}

# Extract a version section from CHANGELOG.md and render GitHub Release notes.
# Compatible with Windows PowerShell 5.1 and PowerShell 7+.
#requires -Version 5.1
[CmdletBinding()]
param(
    [string]$Version,
    [string]$ChangelogPath,
    [string]$OutputFile,
    [string]$Sha256SumsPath,
    [switch]$AllowFallback
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path

function Get-WorkspaceVersion([string]$CargoTomlPath) {
    $inWorkspacePkg = $false
    foreach ($line in [IO.File]::ReadAllLines($CargoTomlPath)) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[(.+)\]$') {
            $inWorkspacePkg = ($Matches[1].Trim() -eq 'workspace.package')
            continue
        }
        if ($inWorkspacePkg -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1].Trim()
        }
    }
    throw "Could not read [workspace.package].version from $CargoTomlPath"
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = Get-WorkspaceVersion (Join-Path $root 'Cargo.toml')
}
$Version = $Version.Trim().TrimStart('v', 'V')
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$') {
    throw "Invalid version '$Version'"
}

if ([string]::IsNullOrWhiteSpace($ChangelogPath)) {
    $ChangelogPath = Join-Path $root 'CHANGELOG.md'
}
if (!(Test-Path -LiteralPath $ChangelogPath -PathType Leaf)) {
    if ($AllowFallback) {
        Write-Warning "CHANGELOG not found at $ChangelogPath; caller should fall back to generated notes."
        exit 0
    }
    throw "CHANGELOG not found: $ChangelogPath"
}

$lines = [IO.File]::ReadAllLines($ChangelogPath, [Text.Encoding]::UTF8)
$escapedVer = [regex]::Escape($Version)
$headingPattern = "^##\s+\[v?$escapedVer\](\s|$)"

$startIndex = -1
for ($i = 0; $i -lt $lines.Length; $i++) {
    if ($lines[$i] -imatch $headingPattern) {
        $startIndex = $i + 1
        break
    }
}

if ($startIndex -lt 0) {
    if ($AllowFallback) {
        Write-Warning "No section '## [$Version]' found in $ChangelogPath; caller should fall back to generated notes."
        exit 0
    }
    throw "Section '## [$Version]' not found in $ChangelogPath"
}

$sectionLines = New-Object System.Collections.Generic.List[string]
for ($i = $startIndex; $i -lt $lines.Length; $i++) {
    if ($lines[$i] -match '^##\s+') {
        break
    }
    if ($lines[$i] -match '^\[[^\]]+\]:\s+https?://') {
        break
    }
    [void]$sectionLines.Add($lines[$i])
}

while ($sectionLines.Count -gt 0 -and [string]::IsNullOrWhiteSpace($sectionLines[0])) {
    $sectionLines.RemoveAt(0)
}
while ($sectionLines.Count -gt 0 -and [string]::IsNullOrWhiteSpace($sectionLines[$sectionLines.Count - 1])) {
    $sectionLines.RemoveAt($sectionLines.Count - 1)
}

if ($sectionLines.Count -eq 0) {
    if ($AllowFallback) {
        Write-Warning "Section '## [$Version]' in $ChangelogPath is empty; caller should fall back to generated notes."
        exit 0
    }
    throw "Section '## [$Version]' in $ChangelogPath is empty"
}

$zipName = "MeaPet-win64-core-v$Version.zip"
$isPrerelease = $Version.Contains('-')
$channelNote = if ($isPrerelease) {
    "> [!NOTE]`n> This is a public prerelease. To receive subsequent prerelease updates via the built-in read-only update checker, enable ``include_prerelease`` under Settings -> Updates."
} else {
    ''
}

$body = ($sectionLines -join "`n")
$sb = New-Object System.Text.StringBuilder
if (-not [string]::IsNullOrEmpty($channelNote)) {
    [void]$sb.Append($channelNote + "`n`n")
}
[void]$sb.Append($body + "`n`n")
[void]$sb.Append("---`n`n")
[void]$sb.Append("### Download & Verification (Windows x64 Core)`n`n")
[void]$sb.Append("- Portable core archive: ``$zipName`` (static CRT, no VC++ Redistributable required; contains zero models, sprites, WebView, or user data).`n")
[void]$sb.Append("- Extracting over an existing directory will not overwrite user data (``config.json``, ``mea_memory.db*``, ``addons/``, ``models/``).`n")
[void]$sb.Append("- Verify SHA-256 in PowerShell:`n`n")
[void]$sb.Append("``````powershell`n")
[void]$sb.Append("(Get-FileHash .\$zipName -Algorithm SHA256).Hash.ToLowerInvariant()`n")
[void]$sb.Append("Get-Content .\SHA256SUMS.txt`n")
[void]$sb.Append("```````n")

if (-not [string]::IsNullOrWhiteSpace($Sha256SumsPath) -and (Test-Path -LiteralPath $Sha256SumsPath -PathType Leaf)) {
    $sumsText = ([IO.File]::ReadAllText($Sha256SumsPath, [Text.Encoding]::UTF8)).Replace("`r`n", "`n").Trim()
    if (-not [string]::IsNullOrWhiteSpace($sumsText)) {
        [void]$sb.Append("`n#### SHA256SUMS.txt`n`n``````text`n$sumsText`n```````n")
    }
}

$rendered = $sb.ToString().Replace("`r`n", "`n").TrimEnd() + "`n"
if (-not [string]::IsNullOrWhiteSpace($OutputFile)) {
    $parent = Split-Path -Path $OutputFile -Parent
    if (-not [string]::IsNullOrWhiteSpace($parent)) {
        [void][IO.Directory]::CreateDirectory($parent)
    }
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($OutputFile, $rendered, $utf8NoBom)
    Write-Output "Rendered release notes for v$Version -> $OutputFile ($($rendered.Length) chars)"
} else {
    Write-Output $rendered
}

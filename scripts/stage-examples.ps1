# Public rule examples only. A user's active grants, settings and assets never enter the package.
param([Parameter(Mandatory)][string]$OutputDir, [switch]$VerifyOnly)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath "$PSScriptRoot\..").Path
$root = (Resolve-Path -LiteralPath $OutputDir).Path
$files = [ordered]@{
    'docs\harness-install.zh-CN.md'       = 'harness-install.zh-CN.md'
    'docs\harness-connectors.zh-CN.md'    = 'harness-connectors.zh-CN.md'
    'examples\harness.local.example.json' = 'harness.local.example.json'
    'examples\plugins\sprite.json'        = 'examples\plugins\sprite.json'
    'examples\skills\sorted-unique.json'  = 'examples\skills\sorted-unique.json'
    'examples\skills\double-rhai.json'    = 'examples\skills\double-rhai.json'
    'examples\skills\git-module-checklist.json' = 'examples\skills\git-module-checklist.json'
    'examples\skills\extract-error-lines.json'  = 'examples\skills\extract-error-lines.json'
    'examples\skills\tally-log-levels.json'     = 'examples\skills\tally-log-levels.json'
    'examples\skills\extract-markdown-todos.json' = 'examples\skills\extract-markdown-todos.json'
    'examples\skills\extract-markdown-headings.json' = 'examples\skills\extract-markdown-headings.json'
    'examples\skills\extract-urls.json'         = 'examples\skills\extract-urls.json'
    'examples\skills\extract-kv-config.json'    = 'examples\skills\extract-kv-config.json'
    'examples\skills\compact-blank-lines.json'  = 'examples\skills\compact-blank-lines.json'
    'examples\skills\tally-tags.json'     = 'examples\skills\tally-tags.json'
    'docs\mcp-loopback-guide.zh-CN.md'    = 'mcp-loopback-guide.zh-CN.md'
}
foreach ($source in $files.Keys) {
    $original = Join-Path $repo $source
    $out = Join-Path $root $files[$source]
    $current = $root
    foreach ($part in ($files[$source] -split '\\')) {
        $current = Join-Path $current $part
        if ((Test-Path -LiteralPath $current) -and
            ((Get-Item -LiteralPath $current -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Invalid example path $current"
        }
    }
    if (!$VerifyOnly) {
        $dir = Split-Path -Parent $out
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        Copy-Item -LiteralPath $original -Destination $out
    }
    if ((Get-FileHash -LiteralPath $out).Hash -ne (Get-FileHash -LiteralPath $original).Hash) {
        throw "Example checksum mismatch $out"
    }
}
"Skill and appearance guides verified ($($files.Count) files)"

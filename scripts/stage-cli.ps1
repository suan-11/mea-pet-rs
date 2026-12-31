# Only JSON rules are shipped. Installing a rule never grants execution permission.
param([Parameter(Mandatory)][string]$OutputDir, [switch]$VerifyOnly)
$ErrorActionPreference = 'Stop'
$source = Join-Path $PSScriptRoot '..\cli-adapters'
$dest = Join-Path $OutputDir 'cli-adapters'
foreach ($old in 'agent-runtime','node.exe','node_modules','RabiRoute') {
    if (Test-Path -LiteralPath (Join-Path $OutputDir $old)) { throw "Obsolete CLI component $old. Choose a clean output directory." }
}
if (!$VerifyOnly) { New-Item -ItemType Directory -Path $dest -Force | Out-Null }
$rules = @(Get-ChildItem -LiteralPath $source -File -Filter '*.json')
if (!$rules.Count) { throw 'No CLI adapters found' }
if ((Get-Item -LiteralPath $dest).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Invalid CLI adapter directory' }
foreach ($entry in Get-ChildItem -LiteralPath $dest -Force) {
    if ($entry.PSIsContainer -or $entry.Attributes -band [IO.FileAttributes]::ReparsePoint -or $entry.Name -notin $rules.Name) {
        throw "Unexpected CLI package entry $($entry.Name)"
    }
}
foreach ($rule in $rules) {
    $file = Join-Path $dest $rule.Name
    if (!$VerifyOnly) { Copy-Item -LiteralPath $rule.FullName -Destination $file }
    if ((Get-FileHash -LiteralPath $file).Hash -ne (Get-FileHash -LiteralPath $rule.FullName).Hash) {
        throw "CLI adapter checksum mismatch $file"
    }
    if ($VerifyOnly) {
        & "$OutputDir\meapet-addons.exe" check-cli $file | Out-Null
        if ($LASTEXITCODE) { throw "CLI fixture verification failed $file" }
    }
}
"CLI adapters verified ($($rules.Count) JSON files, $(($rules | Measure-Object Length -Sum).Sum) bytes)"

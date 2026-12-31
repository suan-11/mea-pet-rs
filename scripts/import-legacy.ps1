#requires -Version 5.1
<#
.SYNOPSIS
    Copy config.json and mea_memory.db from a closed legacy installation.
.DESCRIPTION
    Imports the available top-level files byte for byte. Specify both directories
    explicitly, and close both copies of MeaPet before importing. The application
    handles any config or SQLite schema migration when it next opens the files.
.PARAMETER Force
    Allow replacing existing allowlisted files. Locks and reparse points still
    cause the import to stop. Use -WhatIf to preview the plan without opening files.
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [Parameter(Mandatory = $true)] [Alias('SourceDir')] [string]$Source,
    [Parameter(Mandatory = $true)] [Alias('DestinationDir')] [string]$Destination,
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$windowsPaths = [IO.Path]::DirectorySeparatorChar -eq [char]92

function Assert-ImportWindowsPath([string]$Path) {
    $native = $Path.Replace([char]47, [char]92)
    if ($native.StartsWith('\\?\') -or $native.StartsWith('\\.\') -or
        $native.StartsWith('\??\') -or ($native -replace '^[a-zA-Z]:', '').Contains(':')) {
        throw 'Device paths and alternate data streams are unsupported.'
    }
    foreach ($part in ($native -split '\\+')) {
        if ($part -in '.', '..') { continue }
        if ($part -match '[. ]$' -or $part -match '^(?:CON|CONIN\$|CONOUT\$|PRN|AUX|NUL|COM[0-9\u00B9\u00B2\u00B3]|LPT[0-9\u00B9\u00B2\u00B3]) *(?:\.|$)') {
            throw 'Windows device names and path components ending in a dot or space are unsupported.'
        }
    }
}

function Get-ImportFullPath([string]$Path) {
    # Check the supplied spelling before either PowerShell or .NET rewrites it.
    if ($windowsPaths) { Assert-ImportWindowsPath ($Path -replace '^(?:Microsoft\.PowerShell\.Core\\)?FileSystem::', '') }
    $provider = $null
    $drive = $null
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path, [ref]$provider, [ref]$drive)
    if ($provider.Name -ne 'FileSystem') { throw 'Import paths must use the file system.' }
    if ($windowsPaths) { Assert-ImportWindowsPath $full }
    $full = [IO.Path]::GetFullPath($full)
    $root = [IO.Path]::GetPathRoot($full)
    if ($full.Length -gt $root.Length) { return $full.TrimEnd([IO.Path]::DirectorySeparatorChar, [IO.Path]::AltDirectorySeparatorChar) }
    return $full
}

function Get-ImportAttributes([string]$Path) {
    # Check top-down so this never walks through an existing reparse point.
    $parent = [IO.Path]::GetDirectoryName($Path)
    if ($parent) {
        $parentAttributes = Get-ImportAttributes $parent
        if ($null -eq $parentAttributes) { return $null }
        if (-not ($parentAttributes -band [IO.FileAttributes]::Directory)) {
            throw 'An import path has a parent that is a file.'
        }
    }
    try { $attributes = [IO.File]::GetAttributes($Path) }
    catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { return $null }
    if ($attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Import path contains a junction, symbolic link, or other reparse point.'
    }
    return $attributes
}

function Test-ImportFile([string]$Path, [string]$Name) {
    $attributes = Get-ImportAttributes $Path
    if ($attributes -band [IO.FileAttributes]::Directory) { throw "Expected a regular file for $Name." }
    return $null -ne $attributes
}

function Assert-ImportUnlocked([string]$Directory, [string]$Role) {
    $attributes = Get-ImportAttributes $Directory
    if ($null -eq $attributes) { return }
    if (-not ($attributes -band [IO.FileAttributes]::Directory)) { throw "$Role must be a directory." }
    foreach ($entry in [IO.Directory]::EnumerateFileSystemEntries($Directory)) {
        $name = [IO.Path]::GetFileName($entry)
        if ($name -like 'mea_memory.db-*' -or $name -in 'config.json.lock', 'mea_memory.db.lock') {
            throw "$Role contains a lock or SQLite sidecar. Close MeaPet and let SQLite finish recovery or checkpointing before retrying."
        }
    }
}

function Open-ImportFile([string]$Path, [string]$Name, [string]$Role) {
    if (-not (Test-ImportFile $Path $Name)) { throw "$Name disappeared from the $Role directory." }
    try { return [IO.File]::Open($Path, 'Open', 'Read', 'None') }
    catch [IO.IOException], [UnauthorizedAccessException] {
        throw "Could not open $Name exclusively in the $Role directory. Close MeaPet and check file permissions."
    }
}

function Get-ImportHash([IO.Stream]$Stream) {
    $hasher = [Security.Cryptography.SHA256]::Create()
    try {
        $Stream.Position = 0
        return [Convert]::ToBase64String($hasher.ComputeHash($Stream))
    } finally { $hasher.Dispose() }
}

$sourcePath = Get-ImportFullPath $Source
$destinationPath = Get-ImportFullPath $Destination
$pathComparison = if ($windowsPaths) { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal }
if ([string]::Equals($sourcePath, $destinationPath, $pathComparison)) { throw 'Source and destination must differ.' }
if (-not ((Get-ImportAttributes $sourcePath) -band [IO.FileAttributes]::Directory)) { throw 'Source must be an existing directory.' }
Assert-ImportUnlocked $sourcePath 'Source'
Assert-ImportUnlocked $destinationPath 'Destination'
$destinationExists = $null -ne (Get-ImportAttributes $destinationPath)
$untouched = @{}

$plan = @(
    foreach ($name in 'config.json', 'mea_memory.db') {
        $from = [IO.Path]::Combine($sourcePath, $name)
        # Inspect both allowlisted target paths even if only one input is present.
        $to = [IO.Path]::Combine($destinationPath, $name)
        $replace = Test-ImportFile $to $name
        if (-not (Test-ImportFile $from $name)) {
            if ($replace) { $untouched[$name] = $to }
            continue
        }
        if ($replace -and -not $Force) { throw "Destination already contains $name. Use -Force to replace it." }
        [pscustomobject]@{ Name = $name; From = $from; To = $to; Replace = $replace; Input = $null; Original = $null;
            Stage = $null; Backup = $null; Hash = $null; Installed = $false }
    }
)
if (!$plan.Count) { throw 'Source must contain config.json or mea_memory.db.' }
$description = ($plan | ForEach-Object { if ($_.Replace) { "replace $($_.Name)" } else { "add $($_.Name)" } }) -join ', '
if (-not $PSCmdlet.ShouldProcess("'$destinationPath' ($description)", 'Import legacy data')) { return }

# Stage on the destination volume. If any destination directories are missing, build
# the whole missing subtree off to the side so one rename can publish it.
$anchor = $destinationPath
$missing = [Collections.Generic.List[string]]::new()
if (-not $destinationExists) {
    while ($null -eq (Get-ImportAttributes $anchor)) {
        $missing.Insert(0, [IO.Path]::GetFileName($anchor))
        $anchor = [IO.Path]::GetDirectoryName($anchor)
        if (-not $anchor) { throw 'Destination must be on an accessible volume.' }
    }
}

$stageRoot = [IO.Path]::Combine($anchor, ('.meapet-import-' + [guid]::NewGuid().ToString('N')))
$stageDirectories = [Collections.Generic.List[string]]::new()
$failure = $null
$committed = $false
$cleanupErrors = [Collections.Generic.List[string]]::new()
$recoveryFiles = [Collections.Generic.List[string]]::new()
$untouchedHandles = [Collections.Generic.List[IO.Stream]]::new()
try {
    # A partial import must still reject an active destination installation.
    foreach ($name in $untouched.Keys) {
        $untouchedHandles.Add((Open-ImportFile $untouched[$name] $name 'destination'))
    }
    foreach ($item in $plan) {
        $item.Input = Open-ImportFile $item.From $item.Name 'source'
        if ($item.Replace) {
            $item.Original = Open-ImportFile $item.To $item.Name 'destination'
        }
    }
    Assert-ImportUnlocked $sourcePath 'Source'
    Assert-ImportUnlocked $destinationPath 'Destination'
    if ($null -ne (Get-ImportAttributes $stageRoot)) { throw 'Could not reserve a staging directory.' }
    [void][IO.Directory]::CreateDirectory($stageRoot)
    $stageDirectories.Add($stageRoot)
    $publishRoot = $stageRoot
    foreach ($part in $missing) {
        $publishRoot = [IO.Path]::Combine($publishRoot, $part)
        if ($null -ne (Get-ImportAttributes $publishRoot)) { throw 'Unexpected path in the staging directory.' }
        [void][IO.Directory]::CreateDirectory($publishRoot)
        $stageDirectories.Add($publishRoot)
    }

    foreach ($item in $plan) {
        $staged = [IO.Path]::Combine($publishRoot, $item.Name)
        if ($null -ne (Get-ImportAttributes $staged)) { throw 'Unexpected file in the staging directory.' }
        $output = [IO.File]::Open($staged, 'CreateNew', 'ReadWrite', 'None')
        $item.Stage = $staged
        try {
            $item.Input.CopyTo($output)
            $output.Flush($true)
            $item.Hash = Get-ImportHash $item.Input
            if ($output.Length -ne $item.Input.Length -or (Get-ImportHash $output) -cne $item.Hash) {
                throw "Staged copy of $($item.Name) did not verify."
            }
        } finally { $output.Dispose() }
    }

    Assert-ImportUnlocked $sourcePath 'Source'
    Assert-ImportUnlocked $destinationPath 'Destination'
    if (-not $destinationExists) {
        $firstStaged = $stageDirectories[1]
        $firstTarget = [IO.Path]::Combine($anchor, $missing[0])
        if ($null -ne (Get-ImportAttributes $firstTarget) -or
            -not ((Get-ImportAttributes $firstStaged) -band [IO.FileAttributes]::Directory)) {
            throw 'Destination changed during import.'
        }
        [IO.Directory]::Move($firstStaged, $firstTarget)
    } else {
        foreach ($item in $plan) {
            Assert-ImportUnlocked $destinationPath 'Destination'
            if (-not (Test-ImportFile $item.Stage $item.Name) -or
                (Test-ImportFile $item.To $item.Name) -ne $item.Replace -or
                -not ((Get-ImportAttributes $destinationPath) -band [IO.FileAttributes]::Directory)) {
                throw "Destination or staging changed during import of $($item.Name)."
            }
            if ($item.Replace) {
                $backup = [IO.Path]::Combine($stageRoot, ('saved-' + $item.Name))
                if ($null -ne (Get-ImportAttributes $backup)) { throw 'Unexpected backup path in the staging directory.' }
                $item.Backup = $backup
                # Windows needs the exclusive handle released for File.Replace.
                $item.Original.Dispose()
                $item.Original = $null
                [IO.File]::Replace($item.Stage, $item.To, $backup)
            } else {
                [IO.File]::Move($item.Stage, $item.To)
            }
            $item.Installed = $true
        }
    }
    $committed = $true
} catch {
    $failure = $_
    for ($i = $plan.Count - 1; $i -ge 0; $i--) {
        $item = $plan[$i]
        if (-not ($item.Installed -or $item.Backup)) { continue }
        try {
            $hasBackup = $item.Backup -and (Test-ImportFile $item.Backup $item.Name)
            $hasTarget = Test-ImportFile $item.To $item.Name
            if ($hasTarget -and ($hasBackup -or $item.Installed)) {
                # Do not overwrite or remove a new version left by another writer.
                if (-not $item.Installed) { throw 'Unexpected destination file during rollback.' }
                $check = Open-ImportFile $item.To $item.Name 'destination'
                try {
                    if ((Get-ImportHash $check) -cne $item.Hash) { throw 'Destination changed during rollback.' }
                } finally { $check.Dispose() }
            }
            if ($hasBackup) {
                if ($hasTarget) { [IO.File]::Replace($item.Backup, $item.To, [NullString]::Value) }
                else { [IO.File]::Move($item.Backup, $item.To) }
            } elseif ($item.Installed -and $item.Replace) {
                throw 'The original backup is missing.'
            } elseif ($item.Installed -and $hasTarget) {
                [IO.File]::Delete($item.To)
            }
        } catch { $recoveryFiles.Add($item.Name) }
    }
} finally {
    foreach ($handle in $untouchedHandles) { $handle.Dispose() }
    foreach ($item in $plan) {
        if ($item.Input) { $item.Input.Dispose() }
        if ($item.Original) { $item.Original.Dispose() }
    }
    if ($stageDirectories.Count -and !$recoveryFiles.Count) {
        # Only remove files we staged or backed up, and never recurse into links.
        foreach ($item in $plan) {
            foreach ($path in $item.Stage, $item.Backup) {
                if (-not $path) { continue }
                try {
                    if (Test-ImportFile $path $item.Name) { [IO.File]::Delete($path) }
                } catch { $cleanupErrors.Add($item.Name) }
            }
        }
        for ($i = $stageDirectories.Count - 1; $i -ge 0; $i--) {
            $path = $stageDirectories[$i]
            try {
                if ((Get-ImportAttributes $path) -band [IO.FileAttributes]::Directory) { [IO.Directory]::Delete($path) }
            } catch { $cleanupErrors.Add('staging directory') }
        }
    }
}

if ($recoveryFiles.Count) {
    throw "Import failed and could not roll back $($recoveryFiles -join ', '). Keep '$stageRoot' for recovery. $failure"
}
if ($cleanupErrors.Count) {
    $status = if ($committed) { 'Import succeeded' } else { "Import failed ($failure)" }
    throw "$status but could not clean staging. Review '$stageRoot'."
}
if ($failure) { throw $failure }
Write-Host ('Imported ' + ($plan.Name -join ', ') + '.')

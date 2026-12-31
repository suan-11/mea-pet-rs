#requires -Version 5.1
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$import = Join-Path (Split-Path -Parent $PSScriptRoot) 'scripts/import-legacy.ps1'
$utf8 = New-Object System.Text.UTF8Encoding($false)
$unicode = [string][char]0x5bfc + [char]0x5165
$root = Join-Path ([IO.Path]::GetFullPath([IO.Path]::GetTempPath())) "MeaPet-test-$unicode-$([Guid]::NewGuid().ToString('N'))"
$source = Join-Path $root "old [$unicode]"
$destination = Join-Path $root "new [$unicode]"
$config = '{"name":"' + $unicode + '"}'
$database = [byte[]](0, 1, 255, 128)
$oldDb = [byte[]](9, 8, 7)

function Set-TestFile([string]$Directory, [string]$Name, [byte[]]$Bytes) {
    [void][IO.Directory]::CreateDirectory($Directory)
    [IO.File]::WriteAllBytes((Join-Path $Directory $Name), $Bytes)
}

function Assert-TestFile([string]$Directory, [string]$Name, [byte[]]$Expected) {
    $actual = [IO.File]::ReadAllBytes((Join-Path $Directory $Name))
    if ([Convert]::ToBase64String($actual) -cne [Convert]::ToBase64String($Expected)) {
        throw "Unexpected contents in '$Directory/$Name'."
    }
}

function Assert-NoImportStage([string]$Directory) {
    if ([IO.Directory]::GetFileSystemEntries($Directory, '.meapet-import-*').Count) {
        throw "Unexpected staging data in '$Directory'."
    }
}

function Assert-ImportRejected([string]$From, [string]$To, [string]$Reason, [switch]$Overwrite) {
    $failure = $null
    try { & $import -Source $From -Destination $To -Force:$Overwrite }
    catch { $failure = $_ }
    if (!$failure -or $failure.ToString() -notmatch $Reason) {
        throw "Expected '$Reason' for '$From' to '$To'. Received '$failure'."
    }
    Assert-NoImportStage $root
    if ([IO.Directory]::Exists($To)) { Assert-NoImportStage $To }
}

try {
    $configBytes = $utf8.GetBytes($config)
    $priorConfig = $utf8.GetBytes('{"name":"backup"}')
    Set-TestFile $source 'config.json' $configBytes
    Set-TestFile $source 'mea_memory.db' $database
    [IO.File]::WriteAllText((Join-Path $source 'credentials.txt'), 'exclude this synthetic file')
    Set-TestFile (Join-Path $source 'sprites') 'extra.png' ([byte[]](1))

    & $import -Source $source -Destination $destination -WhatIf
    if ([IO.Directory]::Exists($destination) -or [IO.Directory]::GetFileSystemEntries($root).Count -ne 1) {
        throw 'WhatIf created files or directories.'
    }
    & $import -Source $source -Destination $destination
    $names = @([IO.Directory]::GetFileSystemEntries($destination) | ForEach-Object { [IO.Path]::GetFileName($_) } | Sort-Object)
    if (($names -join ',') -cne 'config.json,mea_memory.db') { throw 'The destination differs from the allowlist.' }
    Assert-TestFile $destination 'config.json' $configBytes
    Assert-TestFile $destination 'mea_memory.db' $database

    $partial = Join-Path $root 'config only'
    Set-TestFile $partial 'config.json' $configBytes
    $nested = Join-Path $root 'missing/inner/destination'
    & $import -Source $partial -Destination $nested -WhatIf
    if ([IO.Directory]::Exists((Join-Path $root 'missing'))) { throw 'WhatIf created a parent directory.' }
    & $import -Source $partial -Destination $nested
    Assert-TestFile $nested 'config.json' $configBytes
    if ([IO.Directory]::GetFileSystemEntries($nested).Count -ne 1) { throw 'Partial import created an unexpected file.' }

    $dbOnly = Join-Path $root 'db only'
    Set-TestFile $dbOnly 'mea_memory.db' $oldDb
    & $import -Source $dbOnly -Destination $destination -Force
    Assert-TestFile $destination 'config.json' $configBytes
    Assert-TestFile $destination 'mea_memory.db' $oldDb

    $empty = Join-Path $root 'empty source'
    Set-TestFile $empty 'credentials.txt' ([byte[]](1))
    $absent = Join-Path $root 'still absent'
    Assert-ImportRejected $empty $absent 'must contain'
    if ([IO.Directory]::Exists($absent)) { throw 'Rejected import created its destination.' }

    $existing = Join-Path $root 'existing'
    Set-TestFile $existing 'mea_memory.db' $oldDb
    Assert-ImportRejected $source $existing 'already contains mea_memory.db'
    if ([IO.Directory]::GetFileSystemEntries($existing).Count -ne 1) { throw 'Default import partially changed its destination.' }
    Assert-TestFile $existing 'mea_memory.db' $oldDb
    & $import -Source $source -Destination $existing -Force -WhatIf
    Assert-TestFile $existing 'mea_memory.db' $oldDb
    if ([IO.File]::Exists((Join-Path $existing 'config.json'))) { throw 'Forced WhatIf installed a file.' }

    $sourceDb = [IO.File]::Open((Join-Path $source 'mea_memory.db'), 'Open', 'Read', 'Read')
    try { Assert-ImportRejected $source $existing 'exclusively in the source directory' -Overwrite }
    finally { $sourceDb.Dispose() }

    $existingDb = Join-Path $existing 'mea_memory.db'
    $destinationDb = [IO.File]::Open($existingDb, 'Open', 'Read', 'Read')
    try {
        Assert-ImportRejected $source $existing 'exclusively in the destination directory' -Overwrite
        Assert-ImportRejected $partial $existing 'exclusively in the destination directory'
        & $import -Source $source -Destination $existing -Force -WhatIf
    } finally { $destinationDb.Dispose() }
    Assert-TestFile $existing 'mea_memory.db' $oldDb
    if ([IO.File]::Exists((Join-Path $existing 'config.json'))) { throw 'A locked import installed a file.' }

    foreach ($dir in $source, $existing) {
        $role = if ($dir -eq $source) { 'Source' } else { 'Destination' }
        foreach ($sidecar in 'mea_memory.db-wal', 'mea_memory.db-shm', 'mea_memory.db-journal', 'config.json.lock', 'mea_memory.db.lock') {
            Set-TestFile $dir $sidecar ([byte[]](42))
            try {
                Assert-ImportRejected $source $existing "$role contains a lock or SQLite sidecar" -Overwrite
                Assert-TestFile $dir $sidecar ([byte[]](42))
                Assert-TestFile $existing 'mea_memory.db' $oldDb
                if ([IO.File]::Exists((Join-Path $existing 'config.json'))) { throw 'A sidecar import installed a file.' }
            } finally { [IO.File]::Delete((Join-Path $dir $sidecar)) }
        }
    }

    # File.Replace fails on a read-only target after the first file has been installed.
    # Exercise rollback of an added file and restoration of a replaced file.
    if ([IO.Path]::DirectorySeparatorChar -eq [char]92) {
        foreach ($replaceConfig in $false, $true) {
            if ($replaceConfig) { Set-TestFile $existing 'config.json' $priorConfig }
            [IO.File]::SetAttributes($existingDb, [IO.FileAttributes]::ReadOnly)
            try { Assert-ImportRejected $source $existing 'Replace' -Overwrite }
            finally { [IO.File]::SetAttributes($existingDb, [IO.FileAttributes]::Normal) }
            Assert-TestFile $existing 'mea_memory.db' $oldDb
            if ($replaceConfig) { Assert-TestFile $existing 'config.json' $priorConfig }
            elseif ([IO.File]::Exists((Join-Path $existing 'config.json'))) { throw 'Rollback left a new config.' }
        }
    }

    Assert-ImportRejected $source (Join-Path $source ("../old [$unicode]")) 'must differ' -Overwrite
    if ([IO.Path]::DirectorySeparatorChar -eq [char]92) {
        Assert-ImportRejected $source ($source.ToUpperInvariant()) 'must differ' -Overwrite
        Assert-ImportRejected $source ($source + '.') 'ending in a dot or space' -Overwrite
        Assert-ImportRejected $source ($source + ':data') 'alternate data streams' -Overwrite

        $junction = Join-Path $root 'alias'
        $junctionTarget = Join-Path $root 'alias target'
        Set-TestFile $junctionTarget 'config.json' $priorConfig
        $linkedFile = Join-Path (Join-Path $root 'leaf-junction') 'config.json'
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($linkedFile))
        try {
            New-Item -Path $junction -ItemType Junction -Target $junctionTarget | Out-Null
            New-Item -Path $linkedFile -ItemType Junction -Target $junctionTarget | Out-Null
            Assert-ImportRejected $junction $absent 'reparse point'
            Assert-ImportRejected $source (Join-Path $junction 'cannot create') 'reparse point' -Overwrite
            Assert-ImportRejected ([IO.Path]::GetDirectoryName($linkedFile)) $absent 'reparse point'
            Assert-ImportRejected $source ([IO.Path]::GetDirectoryName($linkedFile)) 'reparse point' -Overwrite
            Assert-TestFile $junctionTarget 'config.json' $priorConfig
            if ([IO.Directory]::GetFileSystemEntries($junctionTarget).Count -ne 1) { throw 'Import traversed a junction.' }
        } finally {
            foreach ($link in $linkedFile, $junction) {
                if ([IO.Directory]::Exists($link)) { [IO.Directory]::Delete($link) }
            }
        }

        $hardlinkDir = Join-Path $root 'hard link'
        [void][IO.Directory]::CreateDirectory($hardlinkDir)
        New-Item -Path (Join-Path $hardlinkDir 'config.json') -ItemType HardLink -Target (Join-Path $junctionTarget 'config.json') | Out-Null
        Assert-ImportRejected $junctionTarget $hardlinkDir 'exclusively in the destination directory' -Overwrite
        Assert-TestFile $hardlinkDir 'config.json' $priorConfig
    }
    & $import -Source $source -Destination $existing -Force
    Assert-TestFile $existing 'config.json' $configBytes
    Assert-TestFile $existing 'mea_memory.db' $database
    Assert-TestFile $source 'config.json' $configBytes
    Assert-TestFile $source 'mea_memory.db' $database
    foreach ($dir in $root, $destination, $nested, $existing, $source) { Assert-NoImportStage $dir }
    Write-Host "PASS import on $($PSVersionTable.PSVersion)"
} finally {
    $resolved = (Resolve-Path -LiteralPath $root -ErrorAction SilentlyContinue).ProviderPath
    if ($resolved -and $resolved -ceq $root -and [IO.Path]::GetFileName($resolved) -match '^MeaPet-test-.+-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}

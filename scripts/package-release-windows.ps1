# Assemble a clean public Windows x64 core portable zip and SHA256SUMS.txt.
# Zero external .dev caches, zero personal configs/databases, zero WebView/Cubism/models.
# Output filename contract matches crates/meapet-core/src/updater.rs (`MeaPet-win64-core-v<version>.zip`).
#requires -Version 5.1
[CmdletBinding()]
param(
    [string]$Version,
    [ValidateSet('debug', 'release')][string]$Profile = 'release',
    [string]$OutputDir,
    [switch]$SkipBuild,
    [switch]$SkipSmoke,
    [switch]$StaticCrt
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

function Get-PeImportedDlls([string]$ExePath) {
    $bytes = [IO.File]::ReadAllBytes($ExePath)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Not a valid PE binary: $ExePath"
    }
    $pe = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($pe -lt 0 -or ($pe + 24) -gt $bytes.Length) {
        throw "Invalid PE header offset in $ExePath"
    }
    $nSec = [BitConverter]::ToUInt16($bytes, $pe + 6)
    $optSize = [BitConverter]::ToUInt16($bytes, $pe + 20)
    $magic = [BitConverter]::ToUInt16($bytes, $pe + 24)
    $ddOff = if ($magic -eq 0x20B) { $pe + 24 + 112 } else { $pe + 24 + 96 }
    $impRva = [BitConverter]::ToUInt32($bytes, $ddOff + 8)
    if ($impRva -eq 0) {
        return @()
    }
    $secOff = $pe + 24 + $optSize
    $secs = @()
    for ($i = 0; $i -lt $nSec; $i++) {
        $o = $secOff + $i * 40
        $secs += [pscustomobject]@{
            VA      = [BitConverter]::ToUInt32($bytes, $o + 12)
            VS      = [BitConverter]::ToUInt32($bytes, $o + 8)
            Raw     = [BitConverter]::ToUInt32($bytes, $o + 20)
            RawSize = [BitConverter]::ToUInt32($bytes, $o + 16)
        }
    }
    $rvaToOff = {
        param([uint32]$rva)
        foreach ($s in $secs) {
            $sz = [Math]::Max($s.VS, $s.RawSize)
            if ($rva -ge $s.VA -and $rva -lt ($s.VA + $sz)) {
                return [int]($s.Raw + ($rva - $s.VA))
            }
        }
        return -1
    }
    $off = & $rvaToOff $impRva
    $dlls = @()
    while ($off -ge 0 -and ($off + 20) -le $bytes.Length) {
        $nameRva = [BitConverter]::ToUInt32($bytes, $off + 12)
        if ($nameRva -eq 0) {
            break
        }
        $no = & $rvaToOff $nameRva
        if ($no -lt 0 -or $no -ge $bytes.Length) {
            break
        }
        $end = $no
        while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) {
            $end++
        }
        $dlls += [Text.Encoding]::ASCII.GetString($bytes, $no, $end - $no)
        $off += 20
    }
    return @($dlls | Sort-Object -Unique)
}

function Assert-CleanPeImports([string]$StageDir, [string[]]$BinaryNames, [bool]$RequireStaticCrt) {
    $allowedSystemDlls = @(
        'advapi32.dll', 'bcrypt.dll', 'bcryptprimitives.dll', 'comctl32.dll', 'comdlg32.dll',
        'crypt32.dll', 'dwmapi.dll', 'gdi32.dll', 'gdiplus.dll', 'imm32.dll', 'iphlpapi.dll',
        'kernel32.dll', 'ntdll.dll', 'ole32.dll', 'oleaut32.dll', 'opengl32.dll', 'powrprof.dll',
        'propsys.dll', 'psapi.dll', 'rpcrt4.dll', 'secur32.dll', 'shcore.dll', 'shell32.dll',
        'shlwapi.dll', 'ucrtbase.dll', 'user32.dll', 'userenv.dll', 'uxtheme.dll', 'version.dll',
        'winmm.dll', 'ws2_32.dll'
    )
    $vcRuntimeSeen = @()
    foreach ($exe in $BinaryNames) {
        $exePath = Join-Path $StageDir $exe
        $imports = Get-PeImportedDlls $exePath
        foreach ($dll in $imports) {
            $lower = $dll.ToLowerInvariant()
            if ($lower.StartsWith('api-ms-win-') -or $lower.StartsWith('ext-ms-win-')) {
                continue
            }
            if ($allowedSystemDlls -contains $lower) {
                continue
            }
            if ($lower -match '^vcruntime140(_\d+)?\.dll$') {
                if ($RequireStaticCrt) {
                    throw "Static CRT violation: '$exe' dynamically imports '$dll'"
                }
                $vcRuntimeSeen += "$exe -> $dll"
                continue
            }
            throw "Disallowed non-system DLL import in '$exe': '$dll'"
        }
    }
    if ($vcRuntimeSeen.Count -gt 0) {
        Write-Warning ("Dynamic VC++ runtime detected ({0}). Clean Windows machines without VC++ Redistributable require -StaticCrt or VC++ 2015-2022 Redistributable." -f ($vcRuntimeSeen -join '; '))
    }
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = Get-WorkspaceVersion (Join-Path $root 'Cargo.toml')
}
$Version = $Version.Trim().TrimStart('v', 'V')
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+([-.+][0-9A-Za-z.-]+)?$') {
    throw "Invalid release version '$Version'. Expected semver like 0.1.0 or 0.2.0-rc.1."
}

if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    $OutputDir = Join-Path $root 'dist'
}
$OutputDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)

$packages = @('meapet-desktop', 'meapet-native-panel', 'meapet-addons', 'meapet-skills')
$binaries = @('meapet-desktop.exe', 'meapet-native-panel.exe', 'meapet-addons.exe', 'meapet-skill-worker.exe')

$pkgArgs = @()
foreach ($pkg in $packages) {
    $pkgArgs += @('-p', $pkg)
}

$stageDir = Join-Path ([IO.Path]::GetFullPath([IO.Path]::GetTempPath())) ("MeaPet-stage-" + [Guid]::NewGuid().ToString('N'))
$smokeDir = Join-Path ([IO.Path]::GetFullPath([IO.Path]::GetTempPath())) ("MeaPet-smoke-" + [Guid]::NewGuid().ToString('N'))
$zipTemp = Join-Path ([IO.Path]::GetFullPath([IO.Path]::GetTempPath())) ("MeaPet-zip-" + [Guid]::NewGuid().ToString('N') + '.zip')

Push-Location -LiteralPath $root
try {
    $tree = & cargo tree --locked -e normal @pkgArgs --prefix none
    if ($LASTEXITCODE -ne 0) {
        throw 'cargo tree dependency check failed'
    }
    $forbiddenDeps = @($tree | Where-Object { $_ -match '(?i)^(tauri|wry|webview2|webkit2gtk|cef|meapet-live2d-sys)(-| |$)' })
    if ($forbiddenDeps.Count -gt 0) {
        throw "Unexpected non-core dependency in release tree: $($forbiddenDeps -join ', ')"
    }

    if (!$SkipBuild) {
        $buildArgs = @('build', '--locked')
        if ($Profile -eq 'release') {
            $buildArgs += '--release'
        }
        $buildArgs += $pkgArgs
        $buildArgs += '--bins'
        $prevRustFlags = $env:RUSTFLAGS
        try {
            if ($StaticCrt) {
                $env:RUSTFLAGS = if ([string]::IsNullOrWhiteSpace($prevRustFlags)) {
                    '-C target-feature=+crt-static'
                } else {
                    "$prevRustFlags -C target-feature=+crt-static"
                }
            }
            & cargo @buildArgs
            if ($LASTEXITCODE -ne 0) {
                throw "cargo build ($Profile) failed with exit code $LASTEXITCODE"
            }
        } finally {
            $env:RUSTFLAGS = $prevRustFlags
        }
    }

    $metaRaw = & cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) {
        throw 'cargo metadata failed'
    }
    $meta = $metaRaw | ConvertFrom-Json
    $binDir = Join-Path $meta.target_directory $Profile
    if (!(Test-Path -LiteralPath $binDir -PathType Container)) {
        throw "Cargo output directory not found: $binDir"
    }
    foreach ($exe in $binaries) {
        $exePath = Join-Path $binDir $exe
        if (!(Test-Path -LiteralPath $exePath -PathType Leaf)) {
            throw "Missing $Profile binary: $exePath"
        }
    }

    [void][IO.Directory]::CreateDirectory($stageDir)
    foreach ($exe in $binaries) {
        Copy-Item -LiteralPath (Join-Path $binDir $exe) -Destination (Join-Path $stageDir $exe)
    }

    & (Join-Path $PSScriptRoot 'stage-cli.ps1') -OutputDir $stageDir | Out-Null
    & (Join-Path $PSScriptRoot 'stage-examples.ps1') -OutputDir $stageDir | Out-Null

    $docFiles = [ordered]@{
        'LICENSE'                    = 'LICENSE'
        'README.md'                  = 'README.md'
        'CHANGELOG.md'               = 'CHANGELOG.md'
        'docs\native-panel.zh-CN.md' = 'native-panel.zh-CN.md'
        'docs\chat-tools.zh-CN.md'   = 'chat-tools.zh-CN.md'
    }
    foreach ($srcRel in $docFiles.Keys) {
        $srcPath = Join-Path $root $srcRel
        if (!(Test-Path -LiteralPath $srcPath -PathType Leaf)) {
            throw "Missing required public doc: $srcPath"
        }
        Copy-Item -LiteralPath $srcPath -Destination (Join-Path $stageDir $docFiles[$srcRel])
    }

    # Update-safety & clean-core gate (aligned with meapet_config::assert_update_safe).
    $protectedTopFiles = @('config.json', 'config.v1.bak.json', 'pet_window_state.json', 'wizard_window_state.json')
    $protectedTopPrefixes = @('mea_memory.db')
    $protectedTopDirs = @(
        'logs', 'voice_cache', 'voice_asr', 'addons', 'audio_cache',
        'models', 'live2d', 'sprites', 'interaction_voices', 'gpt-sovits', 'sherpa-onnx', '.dev-data'
    )
    $forbiddenNames = @('webview2loader.dll', 'live2dcubismcore.dll', '.env')
    $forbiddenExts = @('.pdb', '.key', '.pem', '.env')

    $stagedEntries = @(Get-ChildItem -LiteralPath $stageDir -Recurse -Force)
    $fileCount = 0
    foreach ($item in $stagedEntries) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Refusing to package symlink/reparse point: $($item.FullName)"
        }
        $rel = $item.FullName.Substring($stageDir.Length).TrimStart('\', '/').Replace('\', '/')
        $lower = $rel.ToLowerInvariant()
        $segments = $lower.Split('/')
        $head = $segments[0]
        if ($head -eq '_internal' -and $segments.Length -gt 1) {
            $head = $segments[1]
        }
        if ($protectedTopDirs -contains $head) {
            throw "Update-safety violation: protected/non-core directory '$rel' in staging dir"
        }
        if ($segments.Length -eq 1 -and !$item.PSIsContainer) {
            if ($protectedTopFiles -contains $head) {
                throw "Update-safety violation: protected user file '$rel' in staging dir"
            }
            foreach ($prefix in $protectedTopPrefixes) {
                if ($head.StartsWith($prefix)) {
                    throw "Update-safety violation: protected user file '$rel' in staging dir"
                }
            }
        }
        if (!$item.PSIsContainer) {
            $fileCount++
            $leaf = $item.Name.ToLowerInvariant()
            $ext = [IO.Path]::GetExtension($leaf)
            if (($forbiddenNames -contains $leaf) -or ($forbiddenExts -contains $ext)) {
                throw "Forbidden file in public core package: '$rel'"
            }
        }
    }

    Assert-CleanPeImports -StageDir $stageDir -BinaryNames $binaries -RequireStaticCrt ([bool]$StaticCrt)

    if (!$SkipSmoke) {
        & (Join-Path $PSScriptRoot 'stage-cli.ps1') -OutputDir $stageDir -VerifyOnly | Out-Null

        [void][IO.Directory]::CreateDirectory($smokeDir)
        $doctorStdout = Join-Path $smokeDir 'doctor.stdout.json'
        $doctorStderr = Join-Path $smokeDir 'doctor.stderr.txt'
        # Release builds use windows_subsystem="windows", so wait explicitly via Start-Process
        # instead of PowerShell's '&' operator (which returns immediately for GUI-subsystem EXEs).
        $doctorArgs = @(
            '--config', ('"{0}"' -f (Join-Path $smokeDir 'config.json')),
            '--db', ('"{0}"' -f (Join-Path $smokeDir 'mea_memory.db')),
            '--doctor',
            '--doctor-format', 'json'
        )
        $proc = Start-Process -FilePath (Join-Path $stageDir 'meapet-desktop.exe') `
            -ArgumentList $doctorArgs `
            -NoNewWindow -Wait -PassThru `
            -RedirectStandardOutput $doctorStdout `
            -RedirectStandardError $doctorStderr
        if ($proc.ExitCode -ne 0) {
            $errText = if (Test-Path -LiteralPath $doctorStderr) { [IO.File]::ReadAllText($doctorStderr) } else { '' }
            throw "Staged meapet-desktop.exe --doctor exited with code $($proc.ExitCode): $errText"
        }
        $doctorRaw = if (Test-Path -LiteralPath $doctorStdout) { [IO.File]::ReadAllText($doctorStdout) } else { '' }
        if ([string]::IsNullOrWhiteSpace($doctorRaw)) {
            $errText = if (Test-Path -LiteralPath $doctorStderr) { [IO.File]::ReadAllText($doctorStderr) } else { '' }
            throw "Staged meapet-desktop.exe --doctor produced empty stdout (stderr: $errText)"
        }
        $doctorJson = $doctorRaw | ConvertFrom-Json
        if ($null -eq $doctorJson.overall_ready -or $null -eq $doctorJson.memory.schema_version) {
            throw 'Unexpected --doctor JSON payload from staged meapet-desktop.exe'
        }
        # Confirm --doctor did not pollute staging dir with user files.
        foreach ($probe in 'config.json', 'mea_memory.db') {
            if (Test-Path -LiteralPath (Join-Path $stageDir $probe)) {
                throw "Smoke run polluted staging directory with $probe"
            }
        }
    }

    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zipOut = [System.IO.Compression.ZipFile]::Open($zipTemp, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        $stageFiles = @(Get-ChildItem -LiteralPath $stageDir -Recurse -File -Force | Sort-Object FullName)
        foreach ($file in $stageFiles) {
            $entryName = $file.FullName.Substring($stageDir.Length).TrimStart('\', '/').Replace('\', '/')
            [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $zipOut,
                $file.FullName,
                $entryName,
                [System.IO.Compression.CompressionLevel]::Optimal
            )
        }
    } finally {
        $zipOut.Dispose()
    }

    # Verify zip entry paths are clean relative paths.
    $archive = [System.IO.Compression.ZipFile]::OpenRead($zipTemp)
    try {
        if ($archive.Entries.Count -lt $binaries.Count) {
            throw "Unexpectedly few zip entries: $($archive.Entries.Count)"
        }
        foreach ($entry in $archive.Entries) {
            $norm = $entry.FullName.Replace('\', '/')
            if ($norm.StartsWith('/') -or $norm.Contains('..') -or $norm -match '^[A-Za-z]:') {
                throw "Unsafe zip entry path: $($entry.FullName)"
            }
        }
    } finally {
        $archive.Dispose()
    }

    [void][IO.Directory]::CreateDirectory($OutputDir)
    $zipName = "MeaPet-win64-core-v$Version.zip"
    $zipDest = Join-Path $OutputDir $zipName
    if (Test-Path -LiteralPath $zipDest) {
        Remove-Item -LiteralPath $zipDest -Force
    }
    Move-Item -LiteralPath $zipTemp -Destination $zipDest

    $hash = (Get-FileHash -LiteralPath $zipDest -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($hash -notmatch '^[0-9a-f]{64}$') {
        throw "Unexpected SHA-256 digest: $hash"
    }
    $sumsPath = Join-Path $OutputDir 'SHA256SUMS.txt'
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($sumsPath, "$hash  $zipName`n", $utf8NoBom)

    $zipSize = (Get-Item -LiteralPath $zipDest).Length
    Write-Output "Packaged $zipDest ($zipSize bytes, $fileCount files)"
    Write-Output "SHA256   $hash  $zipName"
    Write-Output "Manifest $sumsPath"
} finally {
    Pop-Location
    foreach ($tmp in $stageDir, $smokeDir, $zipTemp) {
        if (Test-Path -LiteralPath $tmp) {
            Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

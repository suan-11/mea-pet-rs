# Check the actual Windows resources before packaging, without running the panel.
# Resource lookup by ID alone can silently return the first of two conflicting entries.
#requires -Version 7
param([Parameter(Mandatory)][string]$Path)
$ErrorActionPreference = 'Stop'
$pe = $null
$stream = [IO.File]::OpenRead((Resolve-Path -LiteralPath $Path).Path)
try {
    $pe = [System.Reflection.PortableExecutable.PEReader]::new($stream)
    $directory = $pe.PEHeaders.PEHeader.ResourceTableDirectory
    if (!$directory.Size) { throw 'Panel has no Windows resources' }
    $resources = [byte[]]$pe.GetSectionData($directory.RelativeVirtualAddress).GetContent(0, $directory.Size)
    # IMAGE_RESOURCE_DIRECTORY has a 16-byte header followed by 8-byte entries.
    function Get-ResourceEntries([int]$Offset) {
        $count = [BitConverter]::ToUInt16($resources, $Offset + 12) + [int][BitConverter]::ToUInt16($resources, $Offset + 14)
        for ($i = 0; $i -lt $count; $i++) {
            $pos = $Offset + 16 + 8 * $i
            $child = [BitConverter]::ToUInt32($resources, $pos + 4)
            [pscustomobject]@{
                Id = [BitConverter]::ToUInt32($resources, $pos)
                Offset = $child -band 0x7fffffff
                IsDirectory = $child -ge 2147483648
            }
        }
    }
    $types = @(Get-ResourceEntries 0)
    $type = @($types | Where-Object Id -eq 24) # RT_MANIFEST
    if ($type.Count -ne 1 -or !$type[0].IsDirectory) { throw 'Expected one RT_MANIFEST resource type' }
    $names = @(Get-ResourceEntries $type[0].Offset)
    if ($names.Count -ne 1 -or $names[0].Id -ne 1 -or !$names[0].IsDirectory) {
        throw "Expected one application manifest (ID 1), found $($names.Count) entries"
    }
    $languages = @(Get-ResourceEntries $names[0].Offset)
    if ($languages.Count -ne 1 -or $languages[0].IsDirectory) { throw 'Expected one panel manifest language' }
    # Select GetSectionData(Int32), not the section-name overload.
    [int]$rva = [BitConverter]::ToUInt32($resources, $languages[0].Offset)
    $size = [BitConverter]::ToUInt32($resources, $languages[0].Offset + 4)
    $xmlBytes = [byte[]]$pe.GetSectionData($rva).GetContent(0, $size)
    [xml]$manifest = [Text.Encoding]::UTF8.GetString($xmlBytes).Trim()
} finally {
    if ($pe) { $pe.Dispose() }
    $stream.Dispose()
}
$ns = [Xml.XmlNamespaceManager]::new($manifest.NameTable)
$ns.AddNamespace('asm', 'urn:schemas-microsoft-com:asm.v1')
$ns.AddNamespace('app', 'urn:schemas-microsoft-com:asm.v3')
$ns.AddNamespace('win', 'http://schemas.microsoft.com/SMI/2016/WindowsSettings')
$ns.AddNamespace('sec', 'urn:schemas-microsoft-com:asm.v2')
if (!$manifest.SelectSingleNode("/asm:assembly/asm:dependency/asm:dependentAssembly/asm:assemblyIdentity[@name='Microsoft.Windows.Common-Controls' and @version='6.0.0.0']", $ns)) {
    throw 'Panel manifest missing Common Controls v6'
}
if (!$manifest.SelectSingleNode("/asm:assembly/app:application/app:windowsSettings/win:longPathAware[text()='true']", $ns)) {
    throw 'Panel manifest missing long path support'
}
if (!$manifest.SelectSingleNode("/asm:assembly/sec:trustInfo/sec:security/sec:requestedPrivileges/sec:requestedExecutionLevel[@level='asInvoker' and @uiAccess='false']", $ns)) {
    throw 'Panel manifest missing asInvoker / uiAccess=false'
}
foreach ($id in 3, 14, 16) {
    if ($id -notin $types.Id) { throw "Missing panel icon or version resource (type $id)" }
}
'Panel resources OK. One manifest, Common Controls v6, long paths, asInvoker, icon and version.'

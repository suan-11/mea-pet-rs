# PowerShell 7. Assemble the seven checked Mandarin assets from local files.
# Do not re-synthesize the reference here. The VITS graph contains a random
# operator even with deterministic GPT sampling. Keep the approved take.
[CmdletBinding(DefaultParameterSetName='Clip')]
param(
    [Parameter(Mandatory)][string]$RecognizerDir,
    [Parameter(Mandatory,ParameterSetName='Clip')][string]$VerifiedPrompt,
    [Parameter(Mandatory,ParameterSetName='Take')][string]$ReferenceTake,
    [string]$DecoderDir = "$PSScriptRoot\..\..\.dev\V2Pro-mobile",
    [string]$Destination = "$PSScriptRoot\..\..\.dev\gsv-zh"
)
$ErrorActionPreference = 'Stop'
if (Test-Path -LiteralPath $Destination) { throw "Choose an unused destination: $Destination" }
$expected = Get-Content -Raw -LiteralPath "$PSScriptRoot\..\docs\gsv-zh.json" | ConvertFrom-Json
$utf8 = [Text.UTF8Encoding]::new($false)
$prompt = '好啦，我知道了，你也要好好照顾自己。'
$scratch = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("mea-prompt-" + [Guid]::NewGuid().ToString('N')))).FullName
try {
    [IO.File]::WriteAllText("$scratch\zh_clear.txt", $prompt, $utf8)
    if ($PSCmdlet.ParameterSetName -eq 'Clip') {
        Copy-Item -LiteralPath $VerifiedPrompt -Destination "$scratch\zh_clear.wav"
    } else {
        $take = (Resolve-Path -LiteralPath $ReferenceTake).Path
        & ffmpeg -nostdin -loglevel error -i $take -af 'atrim=end=3.98' -ar 32000 -ac 1 -c:a pcm_s16le "$scratch\zh_clear.wav"
        if ($LASTEXITCODE) { throw 'Unable to trim the Mandarin reference' }
    }
    $files = @{}
    foreach ($item in $expected.PSObject.Properties) {
        $name = $item.Name
        $dir = if ($name -like 'zh_clear.*') { $scratch } elseif ($name -like 't2s_*') { $DecoderDir } else { $RecognizerDir }
        $path = Join-Path $dir $name
        if (!(Test-Path -LiteralPath $path -PathType Leaf) -or (Get-FileHash -LiteralPath $path).Hash -ne $item.Value) {
            throw "Missing or different Mandarin asset $path. The destination has not been created."
        }
        $files[$name] = $path
    }
    $out = (New-Item -ItemType Directory -Path $Destination).FullName
    foreach ($entry in $files.GetEnumerator()) {
        $dst = Join-Path $out $entry.Key
        Copy-Item -LiteralPath $entry.Value -Destination $dst
        if ((Get-FileHash -LiteralPath $dst).Hash -ne $expected.($entry.Key)) {
            throw "Copy verification failed for $dst"
        }
    }
    "SHA256 OK $($files.Count) Mandarin assets in $out"
} finally {
    foreach ($name in 'zh_clear.txt','zh_clear.wav') {
        $file = Join-Path $scratch $name
        if (Test-Path -LiteralPath $file -PathType Leaf) { Remove-Item -LiteralPath $file }
    }
    Remove-Item -LiteralPath $scratch
}

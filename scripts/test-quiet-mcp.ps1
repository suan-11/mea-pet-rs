# Only synthetic input. Does not read a real profile or start a model.
param([Parameter(Mandatory)][string]$Package,[switch]$Live)
$ErrorActionPreference='Stop'
$exe = (Resolve-Path -LiteralPath (Join-Path $Package "meapet-mcp.exe")).Path
$opts = [Diagnostics.ProcessStartInfo]::new($exe, '--mcp')
$opts.UseShellExecute = $false
$opts.CreateNoWindow = $true
$opts.WindowStyle = 'Hidden'
$opts.RedirectStandardOutput = $true
$opts.RedirectStandardError = $true
$opts.RedirectStandardInput = $true
$opts.StandardOutputEncoding = $opts.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
$private = Join-Path ([IO.Path]::GetTempPath()) ('quiet-mcp-'+[guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $private |Out-Null
$opts.EnvironmentVariables['LOCALAPPDATA']=$private
$proc=[Diagnostics.Process]::Start($opts)
$stderr=$proc.StandardError.ReadToEndAsync()
function Invoke-QuietRequest([int]$seq, [string]$method, $payload) {
    $req=@{jsonrpc='2.0';method=$method;params=$payload}
    if($seq){$req.id=$seq}
    $proc.StandardInput.WriteLine((ConvertTo-Json -InputObject $req -Depth 10 -Compress))
    $proc.StandardInput.Flush()
    if(!$seq){return}
    $read=$proc.StandardOutput.ReadLineAsync()
    if(!$read.Wait(145000) -or !$read.Result){throw 'MCP response missing'}
    $v=ConvertFrom-Json -InputObject $read.Result
    if($seq -ne $v.id -or $v.jsonrpc -ne '2.0'){throw 'MCP correlation failed'}
    return $v
}
try {
    $hello=Invoke-QuietRequest 1 initialize @{protocolVersion='2025-03-26';capabilities=@{};clientInfo=@{name='quiet-test';version='1.0'}}
    if($hello.result.protocolVersion -ne '2025-03-26'){throw 'Incorrect protocol'}
    Invoke-QuietRequest 0 'notifications/initialized' @{}
    $list=Invoke-QuietRequest 2 'tools/list' @{}
    if(($list.result.tools.name -join ',') -ne 'meapet_status,meapet_ask'){throw 'Unexpected surface'}
    $bad=Invoke-QuietRequest 3 'tools/call' @{name='meapet_ask';arguments=@{text='invalid args';profile='unavailable'}}
    if($bad.error.code -ne -32602){throw 'Unexpected argument accepted'}
    'PASS initialize, notifications, tools/list, reject profile override'
    if($Live) {
        $status=Invoke-QuietRequest 4 'tools/call' @{name='meapet_status';arguments=@{}}
        if($status.result.isError -or $status.result.content[0].text -notmatch 'qwen4-35b-a3b-ud-iq4_xs'){throw 'Expected preloaded local model not available'}
        'PASS meapet_status loaded local Strata Qwen4'
        $one=Invoke-QuietRequest 5 'tools/call' @{name='meapet_ask';arguments=@{text='这次测试的取件代号是星砂6512。请记住，只回收到。'}}
        if($one.result.isError -or $one.result.content[0].text -notmatch '收到'){throw 'First answer mismatch'}
        'PASS meapet_ask first answer acknowledged'
        $two=Invoke-QuietRequest 6 'tools/call' @{name='meapet_ask';arguments=@{text='刚才的取件代号是什么？只答代号。'}}
        if($two.result.isError -or $two.result.content[0].text -notmatch '星砂6512'){throw 'Follow-up mismatch'}
        'PASS meapet_ask second answer recalled 星砂6512'
        if(@(Get-ChildItem -Path $private -Recurse -File -Filter 'history.db').Count -ne 1){throw 'Expected one isolated history'}
    }
} finally {
    $proc.StandardInput.Close()
    if(!$proc.WaitForExit(5000)){throw 'stdio exit timeout'}
    if($proc.ExitCode -ne 0){throw 'MCP server failed'}
    $proc.Dispose()
}
'PASS exit on stdin EOF'

param([string]$Action,[string]$App,[string]$Current,[string]$Signer)
$ErrorActionPreference='Stop'
$env:PSModulePath=Join-Path $PSHOME 'Modules'
$ProgressPreference='SilentlyContinue'
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
$App=[IO.Path]::GetFullPath($App)
$store=Join-Path $App '.portstack-updates'
function File-Digest([string]$path) {
    $stream=[IO.File]::OpenRead($path)
    $sha=[Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-','') }
    finally { $sha.Dispose(); $stream.Dispose() }
}
function Save-Text($path,$value) {
    $temp=$path+'.'+[guid]::NewGuid().ToString('N')
    [IO.File]::WriteAllText($temp,$value,[Text.UTF8Encoding]::new($false))
    if ([IO.File]::Exists($path)) { $old=$temp+'.old'; [IO.File]::Replace($temp,$path,$old); [IO.File]::Delete($old) }
    else { [IO.File]::Move($temp,$path) }
}
function Safe-File($base,$relative) {
    if (!$relative -or $relative -match '(^[/\\]|[:*?"<>|]|(^|[/\\])\.\.?([/\\]|$)|(^|[/\\])[^/\\]*[. ]([/\\]|$))') {throw "Invalid release path $relative"}
    $first=($relative -split '[/\\]')[0]
    if ($first -in @('packages','data','run','www','backups','config','logs','source','reviews','commands','.git','.portstack-updates')){throw "Reserved workspace path $first"}
    $path=[IO.Path]::GetFullPath([IO.Path]::Combine($base,$relative))
    if (!$path.StartsWith($base.TrimEnd('\')+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'File outside release directory'}
    for($walk=$path; $walk -and $walk.Length -ge $base.Length; $walk=[IO.Path]::GetDirectoryName($walk)){
        if (([IO.File]::Exists($walk) -or [IO.Directory]::Exists($walk)) -and ([IO.File]::GetAttributes($walk) -band [IO.FileAttributes]::ReparsePoint)){throw "Linked release path $walk"}
    }
    return $path
}
function Inventory($base) {
    $list=Join-Path $base 'portstack-files.json'
    if (!(Test-Path -LiteralPath $list)){throw "Release inventory missing at $base"}
    $values=[IO.File]::ReadAllText($list) | ConvertFrom-Json
    $result=@{}
    foreach($item in $values){
        $relative=([string]$item.path).Replace([char]92,[char]47)
        $path=Safe-File $base $relative
        if ($result.ContainsKey($relative) -or $item.sha256 -notmatch '^[a-fA-F0-9]{64}$'){throw 'Invalid release inventory'}
        $result[$relative]=$item.sha256
    }
    $result['portstack-files.json']=(File-Digest $list)
    return $result
}
function Verify-Files($base,$files){
    foreach($name in $files.Keys){
        if ((File-Digest (Safe-File $base $name)) -ne $files[$name]){throw "Changed application file: $name"}
    }
}
function Copy-Atomic($from,$to){
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($to))
    $tmp=$to+'.'+[guid]::NewGuid().ToString('N')
    try {
        [IO.File]::Copy($from,$tmp)
        if ([IO.File]::Exists($to)) { $old=$tmp+'.old'; [IO.File]::Replace($tmp,$to,$old);[IO.File]::Delete($old) }
        else {[IO.File]::Move($tmp,$to)}
    } finally {if ([IO.File]::Exists($tmp)){[IO.File]::Delete($tmp)}}
}
function Deploy($base,$incoming,$outgoing) {
    $order=@($incoming.Keys | Where-Object {$_ -ne 'portstack-files.json'})+@('portstack-files.json')
    foreach($name in $order){
        $dest=Safe-File $App $name
        if ([IO.File]::Exists($dest) -and (File-Digest $dest) -eq $incoming[$name]) {continue}
        Copy-Atomic (Safe-File $base $name) $dest
    }
    foreach($name in $outgoing.Keys){
        if (!$incoming.ContainsKey($name)){ $dest=Safe-File $App $name; if ([IO.File]::Exists($dest)){[IO.File]::Delete($dest)} }
    }
}
function Commit {
    $id=[IO.File]::ReadAllText($pending)
    if ($id -notmatch '^[a-f0-9]{32}$'){throw 'Invalid update transaction'}
    $txn=Join-Path $store $id; $new=Join-Path $txn 'new';$old=Join-Path $txn 'old'
    $to=Inventory $new; $from=Inventory $old
    Verify-Files $new $to; Verify-Files $old $from
    $files=@($to.Keys)+@($from.Keys)
    foreach($name in $files | Sort-Object -Unique){
        $path=Safe-File $App $name
        if ([IO.File]::Exists($path)){
            $actual=(File-Digest $path)
            if ($actual -ne $to[$name] -and $actual -ne $from[$name]){throw "Application file changed since staging: $name"}
        }
    }
    try {Deploy $new $to $from;Verify-Files $App $to}
    catch { $errorMessage=$_.Exception.Message; Deploy $old $from $to; throw "Update rolled back. $errorMessage" }
    Save-Text (Join-Path $store 'previous') $id
    [IO.File]::Delete($pending)
    "Application files updated. Previous version retained."
}
if ([IO.Directory]::Exists($store) -and ([IO.File]::GetAttributes($store) -band [IO.FileAttributes]::ReparsePoint)){throw 'Update directory is linked'}
[void][IO.Directory]::CreateDirectory($store)
$pending=Join-Path $store 'pending'
if ($Action -eq 'commit') {
    $deadline=[DateTime]::UtcNow.AddMinutes(10)
    while (@(Get-Process -Name portstack,PortstackDesktop -ErrorAction SilentlyContinue | Where-Object {$_.Path -and [IO.Path]::GetDirectoryName($_.Path) -eq $App}).Count){
        if ([DateTime]::UtcNow -ge $deadline){throw 'Close Portstack and its MCP clients, then choose Apply again.'};Start-Sleep -Milliseconds 400
    }
}
$lock=[IO.File]::Open((Join-Path $store 'lock'),'OpenOrCreate','ReadWrite','None')
try{
 if ($Action -eq 'commit'){try {Save-Text (Join-Path $store 'result.txt') (Commit)}catch{Save-Text (Join-Path $store 'result.txt') $_.Exception.Message;throw}; return}
 if (Test-Path -LiteralPath $pending){
    if ($Action -eq 'check'){Write-Output 'Update staged. Close Portstack and its MCP clients. Choose Apply to resume.';return}
    if ($Action -eq 'rollback'){throw 'Finish or resume the pending update before requesting rollback.'}
    Write-Output 'STAGED';return
 }
 $api='https://api.github.com/repos/Oveews/Portstack/releases/latest'
 $client=New-Object Net.WebClient
 $client.Headers.Add('User-Agent','Portstack-Updater')
 [Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12
 if ($Action -ne 'rollback'){
    $release=$client.DownloadString($api)|ConvertFrom-Json
    if ($release.tag_name -notmatch '^v(\d+\.\d+\.\d+)$'){throw 'Unexpected release version'}
    $version=$matches[1]
    if ($Action -eq 'check'){
        $summary="Installed $Current. Latest $version. "+$release.html_url+[Environment]::NewLine+$release.body
        $result=Join-Path $store 'result.txt';if ([IO.File]::Exists($result)){$summary+=[Environment]::NewLine+[IO.File]::ReadAllText($result)};Write-Output $summary;return
    }
    if ([version]$version -le [version]$Current){Write-Output "Portstack $Current is current.";return}
 }
 $id=[Guid]::NewGuid().ToString('N'); $txn=Join-Path $store $id;$old=Join-Path $txn 'old';$new=Join-Path $txn 'new'
 [void][IO.Directory]::CreateDirectory($old);[void][IO.Directory]::CreateDirectory($new)
 if ($Action -eq 'rollback'){
    $previous=[IO.File]::ReadAllText((Join-Path $store 'previous'));if ($previous -notmatch '^[a-f0-9]{32}$'){throw 'Invalid rollback record'}
    $from=Join-Path (Join-Path $store $previous) 'old';$files=Inventory $from;Verify-Files $from $files
    foreach($n in $files.Keys){Copy-Atomic (Safe-File $from $n) (Safe-File $new $n)}
 }else{
    $url='https://github.com/Oveews/Portstack/releases/download/v'+$version+'/'
    $manifest=$client.DownloadData($url+'release.json')
    $signature=$client.DownloadData($url+'release.p7s')
    Add-Type -AssemblyName System.Security
    $cms=[Security.Cryptography.Pkcs.SignedCms]::new([Security.Cryptography.Pkcs.ContentInfo]::new($manifest),$true)
    $cms.Decode($signature);$cms.CheckSignature($true)
    $identity=$cms.SignerInfos[0].Certificate
    $hash=[BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($identity.RawData)).Replace('-','')
    if ($cms.SignerInfos.Count -ne 1 -or $hash -ne $Signer){throw 'Unrecognized Portstack release signer'}
    $metadata=[Text.Encoding]::UTF8.GetString($manifest)|ConvertFrom-Json
    if ($metadata.version -ne $version -or $metadata.sha256 -notmatch '^[a-fA-F0-9]{64}$'){throw 'Signed version or digest mismatch'}
    $zip=Join-Path $txn 'release.zip';$client.DownloadFile($url+'Portstack-windows-x64.zip',$zip)
    if ((File-Digest $zip) -ne $metadata.sha256){throw 'Signed release checksum mismatch'}
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive=[IO.Compression.ZipFile]::OpenRead($zip)
    try{foreach($e in $archive.Entries){if (!$e.Name){continue};$rel=$e.FullName.Replace('\','/');if (!$rel.StartsWith('Portstack/')){throw 'Unexpected ZIP layout'};$dest=Safe-File $new $rel.Substring(10);[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($dest));[IO.Compression.ZipFileExtensions]::ExtractToFile($e,$dest)}}finally{$archive.Dispose()}
    [IO.File]::Delete($zip)
 }
 $from=Inventory $App;$to=Inventory $new
 Verify-Files $App $from;Verify-Files $new $to
 foreach($n in $to.Keys){if (!$from.ContainsKey($n) -and (Test-Path -LiteralPath (Safe-File $App $n))){throw "User file already exists at $n"}}
 foreach($n in $from.Keys){Copy-Atomic (Safe-File $App $n) (Safe-File $old $n)}
 Copy-Atomic $PSCommandPath (Join-Path $store 'worker.ps1')
 Save-Text $pending $id
 Write-Output 'STAGED'
}finally{$lock.Dispose()}

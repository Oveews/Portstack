$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
$target = [IO.Path]::GetFullPath($env:PORTSTACK_ACL_TARGET).TrimEnd('\')
$parent = [IO.Path]::GetDirectoryName($target)
$leaf = [IO.Path]::GetFileName($target)
$operation = $env:PORTSTACK_ACL_ACTION
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
$trusted = @($sid.Value, 'S-1-5-18', 'S-1-5-32-544')
$systemTool = Join-Path ([Environment]::SystemDirectory) 'icacls.exe'
$systemFolders = @([Environment]::GetFolderPath('UserProfile'), $env:WINDIR, $env:ProgramFiles,
    [Environment]::GetFolderPath('LocalApplicationData'), [Environment]::GetFolderPath('MyDocuments'),
    [Environment]::GetFolderPath('DesktopDirectory'), [Environment]::GetFolderPath('ApplicationData'))
$broadTarget = $systemFolders | Where-Object { $_ -and ($_ -eq $target -or $_.StartsWith($target+'\',[StringComparison]::OrdinalIgnoreCase)) }
if (!$leaf -or !$parent -or $broadTarget -or !$target.Contains('\')) {
    throw "Choose a dedicated Portstack directory. Cannot manage permissions on $target."
}
$volume = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($target))
if ($volume.DriveFormat -notin @('NTFS','ReFS')) {
    throw "$target is on $($volume.DriveFormat). Use NTFS or ReFS to restrict access by Windows account."
}
function Assert-OrdinaryTree {
    # Check the path to the root as well as children. Do not traverse junctions.
    for ($dir = [IO.DirectoryInfo]::new($target); $dir; $dir = $dir.Parent) {
        if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Linked directory: $($dir.FullName)" }
    }
    $acl = [IO.Directory]::GetAccessControl($parent)
    foreach ($ace in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
        if (($ace.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -or $ace.AccessControlType -ne 'Allow') { continue }
        if (($ace.FileSystemRights -band [Security.AccessControl.FileSystemRights]::DeleteSubdirectoriesAndFiles) -and $ace.IdentityReference.Value -notin $trusted) {
            throw "Another account can replace folders in $parent. Use a location with a private parent."
        }
    }
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push($target)
    $ownerSection = [Security.AccessControl.AccessControlSections]::Owner
    $rootOwner = [IO.Directory]::GetAccessControl($target,$ownerSection).GetOwner([Security.Principal.SecurityIdentifier])
    if ($rootOwner.Value -notin $trusted) { throw "Another account owns $target. Use a folder owned by your Windows account." }
    while ($pending.Count) {
        foreach ($entry in [IO.DirectoryInfo]::new($pending.Pop()).EnumerateFileSystemInfos()) {
            if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Cannot verify a linked item: $($entry.FullName). Check its target separately."
            }
            if ($entry -is [IO.DirectoryInfo]) { $pending.Push($entry.FullName) }
            $owner = $entry.GetAccessControl($ownerSection).GetOwner([Security.Principal.SecurityIdentifier])
            if ($owner.Value -notin $trusted) { throw "Another account owns $($entry.FullName). Verify its ownership before managing permissions." }
        }
    }
}
function Invoke-AclTool([string[]]$Arguments) {
    $messages = & $systemTool @Arguments 2>&1
    if ($LASTEXITCODE -ne 0) { throw "Windows ACL operation failed on $target. $($messages | Select-Object -Last 3)" }
}
function Read-Snapshot([string]$file) {
    $lines = [IO.File]::ReadAllLines($file, [Text.Encoding]::Unicode)
    if ($lines.Count -lt 2 -or $lines.Count % 2 -ne 0 -or $lines[0] -ne $leaf) {
        throw "Invalid Windows ACL snapshot for $target."
    }
    return ,$lines
}
function Inspect-Snapshot([string[]]$lines) {
    $cache = @{}
    $shared = 0
    $first = $null
    for ($i=0; $i -lt $lines.Count; $i+=2) {
        $sddl = $lines[$i+1]
        if (!$cache.ContainsKey($sddl)) {
            $descriptor = [Security.AccessControl.RawSecurityDescriptor]::new($sddl)
            $unsafe = $null -eq $descriptor.DiscretionaryAcl
            foreach ($ace in $descriptor.DiscretionaryAcl) {
                if ($ace.AceType.ToString().StartsWith('AccessAllowed') -and $ace.SecurityIdentifier.Value -notin $trusted) { $unsafe = $true }
            }
            $cache[$sddl] = $unsafe
        }
        if ($cache[$sddl]) { $shared++; if (!$first) { $first = $lines[$i] } }
    }
    if ($shared) { return "Shared access on $shared items under $target (including $first). Choose Protect folders to restrict access." }
    return "Private access rules on $($lines.Count / 2) items under $target."
}
Assert-OrdinaryTree
$hash = [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash(
    [Text.Encoding]::UTF8.GetBytes($target.ToUpperInvariant()))).Replace('-','')
$vault = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Portstack\Permissions'
if ($vault.StartsWith($target+'\',[StringComparison]::OrdinalIgnoreCase)) { throw 'The recovery directory must be outside the managed folder.' }
$backup = Join-Path $vault "$hash.acl"
$temp = [IO.Path]::GetTempFileName()
try {
    if ($operation -eq 'permissions') {
        Invoke-AclTool @($target, '/save', $temp, '/T', '/L', '/Q')
        Inspect-Snapshot (Read-Snapshot $temp)
    } elseif ($operation -eq 'protect') {
        [IO.Directory]::CreateDirectory($vault) | Out-Null
        if (![IO.File]::Exists($backup)) {
            Invoke-AclTool @($target, '/save', $temp, '/T', '/L', '/Q')
            $null = Read-Snapshot $temp
            # Publish only a completed recovery file. Keep the original on repeat protection.
            $stage = Join-Path $vault ([Guid]::NewGuid().ToString('N'))
            try { [IO.File]::Copy($temp, $stage); [IO.File]::Move($stage, $backup) }
            finally { if ([IO.File]::Exists($stage)) { [IO.File]::Delete($stage) } }
        }
        $acl = [IO.Directory]::GetAccessControl($target,[Security.AccessControl.AccessControlSections]::Access)
        $acl.SetAccessRuleProtection($true,$false)
        foreach ($rule in @($acl.GetAccessRules($true,$false,[Security.Principal.SecurityIdentifier]))) {
            [void]$acl.RemoveAccessRuleSpecific($rule)
        }
        foreach ($identity in $trusted) {
            $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
                [Security.Principal.SecurityIdentifier]::new($identity),'FullControl','ContainerInherit,ObjectInherit','None','Allow'))
        }
        [IO.Directory]::SetAccessControl($target,$acl)
        if ([IO.Directory]::EnumerateFileSystemEntries($target).GetEnumerator().MoveNext()) {
            Invoke-AclTool @((Join-Path $target '*'), '/reset', '/T', '/L', '/Q')
        }
        Invoke-AclTool @($target,'/save',$temp,'/T','/L','/Q')
        $result = Inspect-Snapshot (Read-Snapshot $temp)
        if (!$result.StartsWith('Private')) { throw $result }
        "$result Previous permissions saved for this location."
    } elseif ($operation -eq 'restore') {
        if (![IO.File]::Exists($backup)) { throw "No saved permissions for $target on this PC." }
        $rows = Read-Snapshot $backup
        $restored = 0
        for ($i=0; $i -lt $rows.Count; $i+=2) {
            $path = [IO.Path]::GetFullPath([IO.Path]::Combine($parent,$rows[$i]))
            if ($path -ne $target -and !$path.StartsWith($target+'\',[StringComparison]::OrdinalIgnoreCase)) { throw 'Invalid recovery path.' }
            $isDirectory = [IO.Directory]::Exists($path)
            if (!$isDirectory -and ![IO.File]::Exists($path)) { continue }
            $security = if ($isDirectory) { [Security.AccessControl.DirectorySecurity]::new() } else { [Security.AccessControl.FileSecurity]::new() }
            $security.SetSecurityDescriptorSddlForm($rows[$i+1],[Security.AccessControl.AccessControlSections]::Access)
            if ($isDirectory) { [IO.Directory]::SetAccessControl($path,$security) } else { [IO.File]::SetAccessControl($path,$security) }
            $restored++
        }
        [IO.File]::Delete($backup)
        "Restored saved access rules on $restored items under $target."
    } else { throw 'Unknown permission action.' }
} finally { [IO.File]::Delete($temp) }

# Invoked only by the elevated configuration helper. All paths are derived from
# known Windows folders and the current token. The caller supplies the operation.
$ErrorActionPreference = 'Stop'
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
if ($sid.Value -ne $env:TASKBAR_EXPECT_SID) { throw 'Use the same account for administrator startup.' }
$admins = [Security.Principal.SecurityIdentifier]::new('S-1-5-32-544')
$system = [Security.Principal.SecurityIdentifier]::new('S-1-5-18')
$trusted = @($admins.Value, $system.Value, 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464')
$users = [Security.Principal.SecurityIdentifier]::new('S-1-5-32-545')
$programs = [Environment]::GetFolderPath('ProgramFiles')
$root = [IO.Path]::Combine($programs,'TaskbarWidget')
$dir = [IO.Path]::Combine($root,$sid.Value)
$exe = [IO.Path]::Combine($dir,'TaskbarWidget.exe')
$name = 'TaskbarWidget-' + $sid.Value
$mask = [int64]0x50000000 -bor [int64][Security.AccessControl.FileSystemRights]'Write, Delete, DeleteSubdirectoriesAndFiles, ChangePermissions, TakeOwnership'
function Check-Protection($path) {
    $item = Get-Item -Force -LiteralPath $path
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "Redirected administrator path $path" }
    $acl = $item.GetAccessControl()
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) { throw "Untrusted owner of $path" }
    foreach ($r in $acl.GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])) {
        if ($r.AccessControlType -eq 'Allow' -and !($r.PropagationFlags -band 2) -and ([int64]$r.FileSystemRights -band $mask) -and $r.IdentityReference.Value -notin $trusted) { throw "Untrusted write access to $path" }
    }
}
function New-Protection([bool]$directory) {
    if ($directory) { $acl = [Security.AccessControl.DirectorySecurity]::new(); $inherit = [Security.AccessControl.InheritanceFlags]'ContainerInherit,ObjectInherit' }
    else { $acl = [Security.AccessControl.FileSecurity]::new(); $inherit = [Security.AccessControl.InheritanceFlags]::None }
    $acl.SetOwner($admins)
    $acl.SetAccessRuleProtection($true,$false)
    foreach ($principal in @($admins,$system,$users)) {
        $rights = if ($principal -eq $users) {'ReadAndExecute'} else {'FullControl'}
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($principal,$rights,$inherit,'None','Allow'))
    }
    return $acl
}
$service = New-Object -ComObject Schedule.Service
$service.Connect()
$folder = $service.GetFolder('\')
# Older releases used one task name across accounts. Remove it only when
# both its owner and its single TaskbarWidget action identify this installation.
$legacy = $null
try { $legacy = $folder.GetTask('TaskbarWidget') } catch { if ($_.Exception.HResult -ne -2147024894 -and $_.Exception.InnerException.HResult -ne -2147024894) { throw } }
$ours = $false
if ($legacy -and $legacy.Definition.Actions.Count -eq 1) {
    $account = $legacy.Definition.Principal.UserId
    try {
        $owner = if ($account -like 'S-1-*') { $account } else { ([Security.Principal.NTAccount]::new($account)).Translate([Security.Principal.SecurityIdentifier]).Value }
        $ours = $owner -eq $sid.Value -and [IO.Path]::GetFileName($legacy.Definition.Actions.Item(1).Path.Trim('"')) -ieq 'TaskbarWidget.exe'
    } catch { $ours = $false }
}
$mode = $env:TASKBAR_OPERATION
if ($mode -notin @('on','off','cleanup')) {throw 'Unknown operation'}
Check-Protection $programs
if ($mode -eq 'on') {
    $installed = [IO.Path]::Combine([Environment]::GetFolderPath('LocalApplicationData'),'Programs\TaskbarWidget\TaskbarWidget.exe')
    if ($env:TASKBAR_SOURCE -notin @($installed,$exe)) { throw 'Install Taskbar Widget first.' }
    foreach ($p in @($root,$dir)) {
        if (![IO.Directory]::Exists($p)) { [void][IO.Directory]::CreateDirectory($p,(New-Protection $true)) }
        Check-Protection $p
    }
    if ([IO.File]::Exists($exe)) { Check-Protection $exe }
    if ($env:TASKBAR_SOURCE -ne $exe) {
        $tmp = [IO.Path]::Combine($dir,([guid]::NewGuid().ToString('N') + '.tmp'))
        try {
            $src = [IO.File]::OpenRead($installed)
            try {
                $dst = [IO.FileStream]::new($tmp,[IO.FileMode]::CreateNew,[Security.AccessControl.FileSystemRights]::Write,[IO.FileShare]::None,65536,[IO.FileOptions]::None,(New-Protection $false))
                try { $src.CopyTo($dst) } finally { $dst.Dispose() }
            } finally { $src.Dispose() }
            Check-Protection $tmp
            if ([IO.File]::Exists($exe)) { [IO.File]::Replace($tmp,$exe,$null) } else { [IO.File]::Move($tmp,$exe) }
        } finally { if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) } }
    }
    Check-Protection $exe
    $def = $service.NewTask(0)
    $def.Principal.UserId = $sid.Value
    $def.Principal.LogonType = 3
    $def.Principal.RunLevel = 1
    $def.Triggers.Create(9).UserId = $sid.Value
    $act = $def.Actions.Create(0)
    $act.Path = $exe
    $act.WorkingDirectory = $dir
    $act.Arguments = '--admin-logon'
    $def.Settings.DisallowStartIfOnBatteries = $false
    $def.Settings.StopIfGoingOnBatteries = $false
    $def.Settings.ExecutionTimeLimit = 'PT0S'
    $sd = 'O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;GRGX;;;' + $sid.Value + ')'
    [void]$folder.RegisterTaskDefinition($name,$def,22,$sid.Value,$null,3,$sd)
    if ($ours) { $folder.DeleteTask('TaskbarWidget',0) }
} else {
    try { $task = $folder.GetTask($name) } catch { if ($_.Exception.HResult -ne -2147024894 -and $_.Exception.InnerException.HResult -ne -2147024894) { throw } }
    if ($task) { $folder.DeleteTask($name,0) }
    if ($ours) { $folder.DeleteTask('TaskbarWidget',0) }
    if ($mode -eq 'cleanup' -and [IO.Directory]::Exists($dir)) {
        foreach ($p in @($root,$dir)) { Check-Protection $p }
        if ([IO.File]::Exists($exe)) { Check-Protection $exe; [IO.File]::Delete($exe) }
        if (![IO.Directory]::EnumerateFileSystemEntries($dir).GetEnumerator().MoveNext()) { [IO.Directory]::Delete($dir) }
    }
}

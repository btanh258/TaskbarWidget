# Shared by the elevated startup and update helpers. Derive protected paths
# from known Windows folders and the current user's token.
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

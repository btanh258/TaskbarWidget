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
            if ([IO.File]::Exists($exe)) {
                $backup = $tmp + '.bak'
                [IO.File]::Replace($tmp,$exe,$backup)
                [IO.File]::Delete($backup)
            } else { [IO.File]::Move($tmp,$exe) }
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

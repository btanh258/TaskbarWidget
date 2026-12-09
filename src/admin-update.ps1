# Input comes from the widget over an anonymous pipe. Only the protected
# installation is writable here, including staging and rollback files.
foreach ($path in @($programs,$root,$dir,$exe)) { Check-Protection $path }
$parent = Get-Process -Id ([int]$env:TASKBAR_UPDATE_PARENT)
if ($parent.Path -ne $exe) { throw 'The protected widget is no longer running.' }
$tmp = Join-Path $dir ([guid]::NewGuid().ToString('N') + '.tmp')
$backup = Join-Path $dir ([guid]::NewGuid().ToString('N') + '.bak')
$ready = $false
$replaced = $false

function Start-Widget {
    $service = New-Object -ComObject Schedule.Service
    $service.Connect()
    $task = $null
    try { $task = $service.GetFolder('\').GetTask($name) } catch {
        if ($_.Exception.HResult -ne -2147024894 -and $_.Exception.InnerException.HResult -ne -2147024894) { throw }
    }
    if ($task -and $task.Enabled -and $task.Definition.Actions.Count -eq 1 -and
        $task.Definition.Actions.Item(1).Path -eq $exe -and $task.Definition.Actions.Item(1).Arguments -eq '--admin-logon') {
        for ($i=0; $i -lt 10 -and $task.State -eq 4; $i++) { Start-Sleep -Milliseconds 100 }
        if ($task.State -eq 3) {
            [void]$task.Run($null)
            for ($i=0; $i -lt 50; $i++) {
                Start-Sleep -Milliseconds 100
                $started = Get-Process -Name TaskbarWidget -ErrorAction SilentlyContinue | Where-Object Path -eq $exe | Select-Object -First 1
                if ($started) {
                    if ($started.WaitForExit(750)) { throw 'The widget exited during restart.' }
                    return
                }
            }
            throw 'Windows did not start the updated widget.'
        }
    }
    # In some task jobs this helper still counts as a running instance.
    $child = Start-Process -FilePath $exe -WorkingDirectory $dir -ArgumentList '--admin-logon' -WindowStyle Hidden -PassThru
    if ($child.WaitForExit(750)) { throw 'The widget exited during restart.' }
}

try {
    $file = [IO.FileStream]::new($tmp,[IO.FileMode]::CreateNew,[Security.AccessControl.FileSystemRights]::Write,[IO.FileShare]::None,65536,[IO.FileOptions]::None,(New-Protection $false))
    try { [Console]::OpenStandardInput().CopyTo($file) } finally { $file.Dispose() }
    Check-Protection $tmp
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $tmp).Hash -ne $env:TASKBAR_UPDATE_SHA256) { throw 'Release digest mismatch.' }
    [Console]::Out.WriteLine('READY')
    [Console]::Out.Flush()
    $ready = $true
    if (!$parent.WaitForExit(30000)) { throw 'The previous widget did not exit.' }
    [IO.File]::Replace($tmp,$exe,$backup)
    $replaced = $true
    Start-Widget
} catch {
    $reason = $_.Exception.Message
    if (!$ready) { throw }
    try {
        if ($replaced) { [IO.File]::Replace($backup,$exe,$tmp) }
        if ($parent.HasExited) { Start-Widget }
    } catch { $reason += [Environment]::NewLine + $_.Exception.Message }
    Add-Type -AssemblyName System.Windows.Forms
    [void][Windows.Forms.MessageBox]::Show($reason,'Taskbar Widget update')
    exit 1
} finally {
    if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) }
}
if ([IO.File]::Exists($backup)) { [IO.File]::Delete($backup) }

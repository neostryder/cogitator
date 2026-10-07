$ErrorActionPreference = 'Stop'
$root = Join-Path $env:LOCALAPPDATA 'Cogitator'
$exe = Join-Path $root 'bin\cogitator.exe'
$cfg = Join-Path $root 'cogitator.toml'
$action = New-ScheduledTaskAction -Execute 'C:\Windows\System32\conhost.exe' -Argument "--headless `"$exe`" --config `"$cfg`" serve" -WorkingDirectory $root
$logon = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$tick = New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 1)
$trigger = @($logon, $tick)
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable -RestartCount 99 -RestartInterval (New-TimeSpan -Minutes 1) -ExecutionTimeLimit (New-TimeSpan -Seconds 0) -MultipleInstances IgnoreNew
$principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited
Register-ScheduledTask -TaskName 'Cogitator' -Action $action -Trigger $trigger -Settings $settings -Principal $principal -Description 'Runs the Cogitator local model host and gateway on 127.0.0.1:8470.' -Force | Out-Null
Start-ScheduledTask -TaskName 'Cogitator'
Start-Sleep -Seconds 4
Get-ScheduledTask -TaskName 'Cogitator' | Select-Object TaskName, State | Format-List

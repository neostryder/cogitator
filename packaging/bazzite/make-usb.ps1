#Requires -RunAsAdministrator
# Wipes one USB thumb drive and turns it into the Bazzite setup drive: FAT32, label COGITATOR, with setup.sh, INSTRUCTIONS.txt and the account's public key.
param(
    [Parameter(Mandatory)][int]$DiskNumber,
    [Parameter(Mandatory)][string]$PublicKey,
    [string]$Account = 'cogitator'
)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

$disk = Get-Disk -Number $DiskNumber
if ($disk.BusType -ne 'USB' -or $disk.IsBoot -or $disk.IsSystem -or $disk.Size -gt 64GB) {
    throw "Disk $DiskNumber is not a small USB drive: $($disk.FriendlyName), $($disk.BusType), $([math]::Round($disk.Size / 1GB, 1)) GB"
}
if (-not (Test-Path $PublicKey)) { throw "Public key not found: $PublicKey" }
if (-not ((Get-Content $PublicKey -Raw) -match '^ssh-ed25519 ')) { throw "$PublicKey is not an ed25519 public key" }

Clear-Disk -Number $DiskNumber -RemoveData -RemoveOEM -Confirm:$false
$style = (Get-Disk -Number $DiskNumber).PartitionStyle
if ($style -eq 'RAW') { Initialize-Disk -Number $DiskNumber -PartitionStyle MBR }
elseif ($style -ne 'MBR') { Set-Disk -Number $DiskNumber -PartitionStyle MBR }
$part = New-Partition -DiskNumber $DiskNumber -UseMaximumSize -AssignDriveLetter -IsActive
Format-Volume -Partition $part -FileSystem FAT32 -NewFileSystemLabel 'COGITATOR' -Confirm:$false | Out-Null
$letter = (Get-Partition -DiskNumber $DiskNumber | Where-Object DriveLetter).DriveLetter

Copy-Item (Join-Path $here 'setup.sh') "${letter}:\setup.sh"
Copy-Item (Join-Path $here 'INSTRUCTIONS.txt') "${letter}:\INSTRUCTIONS.txt"
Copy-Item $PublicKey "${letter}:\$Account.pub"

$crs = ([IO.File]::ReadAllBytes("${letter}:\setup.sh") | Where-Object { $_ -eq 13 }).Count
Get-ChildItem "${letter}:\" | Select-Object Name, Length | Format-Table | Out-String
"Label: $((Get-Volume -DriveLetter $letter).FileSystemLabel), file system: $((Get-Volume -DriveLetter $letter).FileSystem)"
"Carriage returns in setup.sh on the drive: $crs"

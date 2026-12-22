$ErrorActionPreference = 'Stop'

$toolsDir = Split-Path -Parent $MyInvocation.MyCommand.Definition
$packageArgs = @{
  packageName    = 'lazyhand'
  unzipLocation  = $toolsDir
  url64bit       = 'https://github.com/itaywol/lazyhand/releases/download/@tag@/lazyhand-@tag@-x86_64-pc-windows-msvc.zip'
  checksum64     = '@sha_windows@'
  checksumType64 = 'sha256'
}

Install-ChocolateyZipPackage @packageArgs

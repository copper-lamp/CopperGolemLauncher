$ErrorActionPreference='Stop'
$src='D:\CopperGolem\CopperCore\target\release'
$dst='D:\cglt'
Copy-Item (Join-Path $src 'copper-core.exe') (Join-Path $dst 'copper-core.exe') -Force
$helper=Join-Path $src 'copper-module-helper.exe'
if(Test-Path $helper){ Copy-Item $helper (Join-Path $dst 'copper-module-helper.exe') -Force }
Get-Process copper-core -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $dst 'copper-core.exe') } | ForEach-Object { $_.CloseMainWindow() | Out-Null; $_.WaitForExit(6000) | Out-Null }
"deployed"

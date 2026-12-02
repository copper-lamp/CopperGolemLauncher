$ErrorActionPreference='Continue'
. D:\CopperGolem\CopperCore\.cargo\env-check.ps1
Set-Location D:\CopperGolem\CopperCore
cargo check --offline -p copper-core --lib --message-format short

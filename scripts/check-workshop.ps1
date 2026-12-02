$ErrorActionPreference='Continue'
. D:\CopperGolem\CopperCore\.cargo\env-check.ps1
Set-Location D:\CopperGolem\CopperCore
cargo check --offline --manifest-path ../Bepack/cgl-pack-workshop/backend/Cargo.toml --lib --message-format short

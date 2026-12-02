$ErrorActionPreference='Continue'
. D:\CopperGolem\CopperCore\.cargo\env-check.ps1
Set-Location D:\CopperGolem\CopperCore
cargo test --offline --manifest-path ../Bepack/cgl-pack-workshop/backend/Cargo.toml --test pack accepts_declared_pack_capabilities -- --nocapture

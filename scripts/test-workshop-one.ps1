$ErrorActionPreference='Continue'
. D:\CopperGolem\CopperCore\.cargo\env-check.ps1
Set-Location D:\CopperGolem\CopperCore
cargo test --offline --manifest-path ../Bepack/cgl-pack-workshop/backend/Cargo.toml --test workshop creates_edits_checks_and_exports_with_the_real_workshop_dispatcher -- --nocapture 2>&1

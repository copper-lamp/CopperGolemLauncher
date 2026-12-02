$ErrorActionPreference='Continue'
. D:\CopperGolem\CopperCore\.cargo\env-check.ps1
$env:OPENSSL_STATIC='1'
$env:OPENSSL_LIBS='libssl_static:libcrypto_static'
Set-Location D:\CopperGolem\CopperCore
node scripts/stage-module-helper.mjs
npx --no-install tauri build --no-bundle --features custom-protocol --config src-tauri/tauri.release.conf.json

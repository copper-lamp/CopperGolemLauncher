cd /d/CopperGolem/CopperCore || exit 1
node "$DSH_PROGRESS_CLI" run --task downloader-lazy-client -- powershell -NoProfile -ExecutionPolicy Bypass -Command '. ".cargo/env-check.ps1"; cargo test -p copper-downloader --lib manager::tests::http_client_is_initialized_on_first_use_and_shared -- --exact; exit $LASTEXITCODE'

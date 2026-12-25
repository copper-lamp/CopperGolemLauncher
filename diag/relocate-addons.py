from pathlib import Path
p=Path('src-tauri/src/lib.rs')
s=p.read_text(encoding='utf-8')
s=s.replace("use registry::intents::IntentRegistry;\n", "use registry::helper_backend::HelperBackend;\nuse registry::intents::IntentRegistry;\nuse registry::loader::ModuleLoader;\n")
anchor="            let modules = Arc::new(ModuleRegistry::new());\n"
s=s.replace(anchor, anchor+"            // 后台装载器持有同一注册表，稍后在 setup 返回后扫描附加模块。\n            let modules_for_addons = Arc::clone(&modules);\n",1)
old="""            if !boot_from_dev_inbox {
                let app_for_addons = app.handle().clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let kernel = app_for_addons.state::<KernelContext>();
                    kernel.modules().boot_addons(kernel.inner());
                    log::info!("[kernel] 附加模块后台启动阶段已完成");
                });
            }
"""
new="""            if !boot_from_dev_inbox {
                let app_for_addons = app.handle().clone();
                let _modules_for_addons = Arc::clone(&modules_for_addons);
                tauri::async_runtime::spawn_blocking(move || {
                    let kernel_state = app_for_addons.state::<KernelContext>();
                    let kernel = kernel_state.inner();
                    let loader = ModuleLoader::new(Arc::new(HelperBackend::new(
                        Arc::clone(kernel.modules()),
                        Arc::clone(kernel.intents()),
                        Arc::clone(kernel.sandbox()),
                        Arc::clone(kernel.events()),
                        Arc::clone(kernel.module_storage()),
                    )));
                    let reports = loader.load_installed(kernel);
                    let loaded = reports.iter().filter(|r| r.loaded).count();
                    if !reports.is_empty() {
                        log::info!(
                            "[kernel] 附加模块装载完成（后端 {}）：成功 {loaded} / 共 {}",
                            loader.backend_name(),
                            reports.len()
                        );
                    }
                    kernel.modules().boot_addons(kernel);
                    log::info!("[kernel] 附加模块后台启动阶段已完成");
                });
            }
"""
if old not in s: raise SystemExit('target addon spawn block not found')
s=s.replace(old,new,1)
p.write_text(s,encoding='utf-8',newline='')

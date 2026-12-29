//! Direct launch of already prepared Windows GDK instances.
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use super::compat_directory::ExternalInstance;
use super::launch::{self, LaunchCtx, LaunchOutcome, GAME_EXE};
use crate::error::KernelError;

pub(super) fn start(
    ctx: &LaunchCtx,
    instance: ExternalInstance,
) -> Result<LaunchOutcome, KernelError> {
    static START: Mutex<()> = Mutex::new(());
    let _guard = START
        .lock()
        .map_err(|e| KernelError::Module(e.to_string()))?;
    let exe = instance.path.join(GAME_EXE);
    if launch::is_process_running_at_path(&exe) {
        return Err(KernelError::InvalidArgument("game_running".into()));
    }
    super::inject::apply_compat_console(&exe, instance.view.enable_console)?;
    let child = direct_command(
        &exe,
        &instance.path,
        &instance.args,
        &instance.env,
        instance.view.enable_console,
    )
    .spawn()?;
    launch::monitor_after_launch(ctx, &instance.view.name, instance.path, exe, child.id());
    Ok(LaunchOutcome::Spawned)
}

fn direct_command(
    exe: &Path,
    dir: &Path,
    args: &[String],
    env: &[(String, String)],
    console: bool,
) -> Command {
    let mut command = Command::new(exe);
    command
        .current_dir(dir)
        .args(args)
        .envs(env.iter().map(|(key, value)| (key, value)));
    if console {
        command.creation_flags(0x0000_0010); // CREATE_NEW_CONSOLE
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_console_changes_subsystem_without_backup_or_import_changes() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("sample.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let read = || crate::pe::parse(std::fs::read(&exe).unwrap()).unwrap();
        let before = read();
        let console = before.subsystem() != 3;
        super::super::inject::apply_compat_console(&exe, console).unwrap();
        let after = read();
        assert_eq!(after.subsystem(), if console { 3 } else { 2 });
        assert_eq!(
            after.imported_dlls().unwrap(),
            before.imported_dlls().unwrap()
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn direct_child_receives_working_directory_arguments_and_environment() {
        let dir = tempfile::tempdir().unwrap();
        let exe = std::env::current_exe().unwrap();
        let (_, probe) = concat!(module_path!(), "::child_probe")
            .split_once("::")
            .unwrap();
        let args = ["--ignored".into(), "--exact".into(), probe.into()];
        let env = [
            (
                "COPPER_COMPAT_PROBE_DIR".into(),
                dir.path().to_str().unwrap().into(),
            ),
            ("COPPER_COMPAT_PROBE_VALUE".into(), "two words=x".into()),
        ];
        let output = direct_command(&exe, dir.path(), &args, &env, false)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    #[ignore = "invoked by the direct child regression"]
    fn child_probe() {
        let expected = std::env::var_os("COPPER_COMPAT_PROBE_DIR").unwrap();
        assert_eq!(
            std::env::current_dir().unwrap().canonicalize().unwrap(),
            Path::new(&expected).canonicalize().unwrap()
        );
        assert_eq!(
            std::env::var("COPPER_COMPAT_PROBE_VALUE").unwrap(),
            "two words=x"
        );
    }
}

//! Read bounded tails of launcher-owned diagnostic files.
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};

use serde::{Deserialize, Serialize};
#[cfg(target_os = "android")]
use tauri::Manager;
use tauri::{AppHandle, State};

use crate::error::{CommandResult, KernelError};
use crate::state::KernelContext;

const MAX_BYTES: u64 = 256 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogSource {
    Launcher,
    #[cfg(target_os = "android")]
    GameLifecycle,
}

#[derive(Serialize)]
pub struct LogTail {
    text: String,
    truncated: bool,
}

#[tauri::command(async)]
pub fn read_launcher_log(
    kernel: State<'_, KernelContext>,
    app: AppHandle,
    source: LogSource,
) -> CommandResult<LogTail> {
    let path = match source {
        LogSource::Launcher => kernel.paths().logs_dir().join("kernel.log"),
        #[cfg(target_os = "android")]
        LogSource::GameLifecycle => app
            .path()
            .app_data_dir()
            .map_err(|e| super::into_command_error(KernelError::Config(e.to_string())))?
            .join("files/copper-game-lifecycle.log"),
    };
    #[cfg(not(target_os = "android"))]
    let _ = app;
    read_tail(&path).map_err(|e| super::into_command_error(KernelError::Io(e)))
}

fn read_tail(path: &std::path::Path) -> io::Result<LogTail> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(LogTail {
                text: String::new(),
                truncated: false,
            });
        }
        Err(err) => return Err(err),
    };
    let offset = file.metadata()?.len().saturating_sub(MAX_BYTES);
    let mut skip_partial_line = false;
    if offset > 0 {
        file.seek(SeekFrom::Start(offset - 1))?;
        let mut previous = [0];
        file.read_exact(&mut previous)?;
        skip_partial_line = previous[0] != b'\n';
    }
    let mut reader = BufReader::new(file.take(MAX_BYTES));
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    let start = if skip_partial_line {
        bytes
            .iter()
            .position(|&byte| byte == b'\n')
            .filter(|&index| index + 1 < bytes.len())
            .map_or(0, |index| index + 1)
    } else {
        0
    };
    Ok(LogTail {
        text: String::from_utf8_lossy(&bytes[start..]).into_owned(),
        truncated: offset > 0,
    })
}

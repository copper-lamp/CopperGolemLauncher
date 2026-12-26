import { useLocaleRef } from '../i18n';
const en = {
  bepack: 'BePack', gameVersion: 'Game version', loader: 'Loader', resourceCount: 'Resources', overrides: 'Override files', newInstance: 'New instance name',
  bepackRisk: 'This BePack includes content that can run code when the instance launches. Only continue if you trust the source.',
  nativeCapabilities: 'Native host capabilities', nativeNone: 'No native host capabilities declared',
  nativeRisk: 'Once enabled, the native backend runs with your operating-system user privileges. Host capabilities do not restrict what native code can do directly. A checksum verifies the package bytes, not its publisher.',
  nativeDisabled: 'This package is installed disabled. Review and enable it separately in Settings → Modules.',
  nativeReplacement: 'The new version is installed disabled. The previous version and its data are kept until the new version passes activation.',
  nativeSuccess: 'Native module installed disabled',
  upgrade: 'Upgrade', downgrade: 'Downgrade', reinstall: 'Reinstall same version', versionUnknown: 'Version order could not be determined; review both versions.',
  open: 'Import file', title: 'Confirm import', filename: 'Source file', version: 'Package version', installed: 'Installed version',
  instance: 'Target instance', choose: 'Choose an instance', noInstances: 'No instances are installed. Create an instance before importing this content.',
  retryInstances: 'Reload instances', permissions: 'Requested permissions', noPermissions: 'No additional permissions declared',
  unsigned: 'Publisher not verified', risk: 'This module may execute code with its declared permissions. Only continue if you trust its source.',
  replacement: 'Review both versions before replacing the installed extension. Continuing with an older package will downgrade it.',
  conflict: 'Existing content conflicts with this import. Review the details and explicitly approve replacement to retry.',
  worldCopy: 'This world will be imported as a new copy. Existing worlds are preserved.',
  commit: 'Import', installExtension: 'Install extension', replaceExtension: 'Replace extension', replaceContent: 'Replace and import', cancel: 'Cancel', working: 'Importing…', picking: 'Opening file picker…', success: 'Import completed',
  loading: 'Loading instances…', next: 'Queued files', hash: 'SHA-256', unknown: 'Not supplied',
  pack: 'Resource / behavior pack', addon: 'Add-on', world: 'World', template: 'World template', module: 'Launcher extension', llomd: 'LL mod archive', llomdNeedsWorkspace: 'This .mcmod archive is identified as an llomd mod asset. Open it from the llomd workspace to install it.',
  native_module: 'Native module', mod: 'LeviLamina mod', shader: 'Shader pack',
  drop: 'Drop files to inspect and confirm import', failed: 'Import failed. The ticket remains available for retry until it expires.',
  lockedInstance: 'Target instance (fixed for this import)', queued: 'Queued files', failureTitle: 'Import failed', dismiss: 'Dismiss',
  waiting: 'Reading the selected file…', waitTimedOut: 'Reading timed out. Please select the file again.', retryPick: 'Select again', cancelWaiting: 'Cancel',
  cancelledToast: 'Import cancelled.', technical: 'Technical details',
};
const zh: Record<keyof typeof en, string> = {
  bepack: 'BePack 整合包', gameVersion: '游戏版本', loader: '加载器', resourceCount: '资源数量', overrides: '覆盖文件数量', newInstance: '新实例名称',
  bepackRisk: '此整合包包含可在实例启动时执行代码的内容。请仅在信任来源时继续。',
  nativeCapabilities: '原生宿主能力', nativeNone: '未声明原生宿主能力',
  nativeRisk: '启用后，原生后端将以你当前操作系统用户的权限运行。宿主能力无法限制原生代码直接执行的操作。校验和验证的是包内容，并不验证发布者。',
  nativeDisabled: '此模块安装后保持禁用。请在「设置 → 模块」中复核并单独启用。',
  nativeReplacement: '新版本安装后保持禁用，在新版本通过激活验证之前会保留旧版本和用户数据。',
  nativeSuccess: '原生扩展已安装，尚未启用',
  upgrade: '升级', downgrade: '降级', reinstall: '重新安装相同版本', versionUnknown: '无法确定版本先后，请检查两侧版本。',
  open: '导入文件', title: '确认导入', filename: '来源文件', version: '包版本', installed: '已安装版本',
  instance: '目标实例', choose: '请选择实例', noInstances: '尚未安装实例，请先创建实例再导入此内容。', retryInstances: '重新读取实例',
  permissions: '请求的权限', noPermissions: '未声明额外权限', unsigned: '发布者未验证',
  risk: '此模块可能按所声明的权限执行代码，请仅在信任来源时继续。',
  replacement: '请核对两个版本再替换。继续导入较旧的包会使已安装的扩展降级。',
  conflict: '此导入与已存在的内容冲突。请检查错误详情，明确同意替换后重试。', worldCopy: '世界将作为新副本导入，已有世界会保留。',
  commit: '导入', installExtension: '安装扩展', replaceExtension: '替换扩展', replaceContent: '替换并导入', cancel: '取消', working: '正在导入…', picking: '正在打开文件选择器…', success: '导入完成', loading: '正在读取实例…',
  next: '排队文件', hash: 'SHA-256', unknown: '未提供', pack: '资源／行为包', addon: '附加包', world: '世界', template: '世界模板', module: '启动器扩展', llomd: 'LL 模组归档', llomdNeedsWorkspace: '已识别为 llomd 模组资源。请在 llomd 工作区中打开并安装此 .mcmod 文件。',
  native_module: '原生扩展', mod: 'LeviLamina 模组', shader: '光影包',
  drop: '拖放文件以检查并确认导入', failed: '导入失败，票据过期前可在此重试。',
  lockedInstance: '目标实例（本次导入固定）', queued: '排队文件', failureTitle: '导入失败', dismiss: '知道了',
  waiting: '正在读取所选文件…', waitTimedOut: '读取超时，请重新选择文件。', retryPick: '重新选择', cancelWaiting: '取消',
  cancelledToast: '已取消导入。', technical: '技术详情',
};

/** 失败码 → 用户可读原因。后端只返回稳定码，文案集中在这里。 */
const failures = {
  en: {
    unsupported_type: 'This file type is not supported. Use mcpack, mcaddon, mcworld, mctemplate, mcmod, levipack, cglm, a shader .zip or (Android) a bare .so.',
    wrong_page: 'This file does not belong to the current page. Open the matching resource, native module or mod page.',
    invalid_archive: 'The file is not a valid archive and may be damaged.',
    missing_manifest: 'The archive has no manifest.json, so it cannot be recognized as game content.',
    invalid_manifest: 'manifest.json cannot be parsed or is missing required fields.',
    missing_entry: 'The archive has no loadable .so entry.',
    multiple_modules: 'The archive contains multiple modules; the launcher cannot choose one.',
    resource_invalid: 'The resource pack is incomplete or its manifest has no usable module.',
    archive_too_large: 'The archive has too many files or expands too large to install safely.',
    invalid_entry_path: 'Some file names inside the archive contain characters Windows does not allow (? * : < > | " or a trailing dot/space). Re-pack the content and import it again.',
    unsupported_archive: 'The archive contains symbolic links or entries that cannot be installed safely.',
    shader_invalid: 'The shader pack could not be written to the instance Arke folder.',
    world_invalid: 'The world is incomplete and missing required data.',
    module_invalid: 'The launcher module cannot be installed.',
    conflict: 'Content with the same name already exists. Approve replacement to continue.',
    incompatible_version: 'This mod does not support the Minecraft version of the current instance.',
    not_android_instance: 'The current instance is not an Android instance and cannot accept this mod.',
    instance_not_found: 'The target instance no longer exists.',
    instance_required: 'Choose a target instance first.',
    permission_denied: 'No write permission. Check storage access or the target directory.',
    disk_full: 'Not enough storage space.',
    read_failed: 'The selected file cannot be read. Please select it again.',
    publish_failed: 'Copying the file failed. Please retry.',
    queue_full: 'Too many pending imports. Finish or cancel existing ones first.',
    cancelled: 'Import cancelled.',
    size_exceeded: 'The file is larger than 512 MiB.',
    missing_filename: 'The file name cannot be read.',
    expired: 'The import ticket expired. Please select the file again.',
    acknowledge_required: 'You must confirm that you trust this source before continuing.',
    android_only: 'This file type can only be imported on Android.',
    restart_required: 'This module already ran its native backend in this launcher session. Restart the launcher before replacing, re-enabling or removing it.',
  },
  zh: {
    unsupported_type: '不支持该文件类型。仅支持 mcpack、mcaddon、mcworld、mctemplate、mcmod、levipack、cglm、光影包 zip，以及（安卓）单独的 .so。',
    wrong_page: '该文件与当前页面不匹配，请在对应的资源、原生扩展或模组页导入。',
    invalid_archive: '文件不是有效的压缩包，可能已损坏。',
    missing_manifest: '压缩包内缺少 manifest.json，无法识别为游戏资源。',
    invalid_manifest: 'manifest.json 无法解析，或缺少必要字段。',
    missing_entry: '压缩包内没有可加载的 .so 入口。',
    multiple_modules: '压缩包内包含多个模组，无法确定安装哪一个。',
    resource_invalid: '资源包结构不完整，或 manifest 缺少可用模块。',
    archive_too_large: '压缩包条目过多或展开后体积过大，无法安全安装。',
    invalid_entry_path: '压缩包内有文件名含 Windows 不允许的字符（? * : < > | " 或结尾的点/空格），请重新打包后再导入。',
    unsupported_archive: '压缩包内含符号链接或无法安全安装的条目。',
    shader_invalid: '光影包无法写入该实例的 Arke 光影目录。',
    world_invalid: '世界结构不完整，缺少必要的世界数据。',
    module_invalid: '启动器扩展无法安装。',
    conflict: '已存在同名内容，需要确认替换后才能继续。',
    incompatible_version: '该模组不支持当前实例的 Minecraft 版本。',
    not_android_instance: '当前实例不是安卓实例，无法安装该模组。',
    instance_not_found: '目标实例不存在或已被删除。',
    instance_required: '请先选择目标实例。',
    permission_denied: '没有写入权限，请检查存储权限或目标目录。',
    disk_full: '存储空间不足。',
    read_failed: '无法读取所选文件，请重新选择。',
    publish_failed: '文件复制失败，请重试。',
    queue_full: '待导入文件过多，请先完成或取消现有导入。',
    cancelled: '已取消导入。',
    size_exceeded: '文件超过 512 MiB。',
    missing_filename: '无法读取文件名。',
    expired: '导入票据已过期，请重新选择文件。',
    acknowledge_required: '需要确认信任该来源后才能继续。',
    android_only: '该文件类型只能在安卓端导入。',
    restart_required: '该模块的原生后端已在本次启动中装载，需重启启动器后才能替换、重新启用或卸载。',
  },
};

export function useImportText() {
  const locale = useLocaleRef();
  return (key: keyof typeof en) => (locale.value.toLowerCase().startsWith('zh') ? zh : en)[key];
}

/** 失败原因查询；未知码回退到通用文案。 */
export function useImportFailureText() {
  const locale = useLocaleRef();
  return (code?: string | null) => {
    const table = locale.value.toLowerCase().startsWith('zh') ? failures.zh : failures.en;
    const key = (code ?? '') as keyof typeof table;
    return table[key] ?? (locale.value.toLowerCase().startsWith('zh') ? '导入失败，请重试。' : 'Import failed. Please retry.');
  };
}

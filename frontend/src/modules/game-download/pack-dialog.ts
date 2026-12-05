// 整合包安装对话框的上下文：由 content-download 提供，game-download 只负责同一套命名交互。

/** 整合包安装上下文。 */
export interface PackDialogContext {
  packId: string;
  version: string;
  /** 后端推荐的可用实例名（整合包名 + 重名序号）。 */
  suggestedInstance: string;
}

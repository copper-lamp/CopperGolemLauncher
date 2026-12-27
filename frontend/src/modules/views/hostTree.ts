import { isWorkerJson, WorkerSdkError } from "../addonWorkerProtocol.ts";

const containers = new Set(["stack", "row", "grid", "scroll", "card", "section", "tabs", "list", "table", "tree"]);
const types = new Set([...containers, "text", "badge", "button", "input", "textarea", "checkbox", "switch", "radio", "select", "progress", "empty", "error", "markdown", "icon", "image"]);
const fields = new Set(["id", "kind", "children", "text", "label", "value", "action", "options", "columns", "disabled", "source", "total", "fields", "password", "asset"]);
export interface NodeSpec {
  id: string; kind: string; asset?: string; children?: NodeSpec[]; text?: string; label?: string; value?: string | number | boolean;
  action?: string; options?: string[]; columns?: number; disabled?: boolean; source?: string; total?: number; fields?: string[]; password?: boolean;
}
export interface Tree { viewId: string; revision: number; root: NodeSpec }
const key = (v: unknown): v is string => typeof v === "string" && /^[a-zA-Z0-9_-]{1,64}$/.test(v) && !["constructor", "prototype", "__proto__"].includes(v);
const fail = (): never => { throw new WorkerSdkError("invalid_tree"); };
export function validateTree(value: unknown, viewId: string): Tree {
  if (!isWorkerJson(value)) fail();
  const tree = value as unknown as Tree;
  if (!tree || tree.viewId !== viewId || !Number.isSafeInteger(tree.revision) || tree.revision < 0) fail();
  const ids = new Map<string, NodeSpec>();
  function visit(n: NodeSpec, depth: number) {
    if (!n || typeof n !== "object" || !key(n.id) || ids.has(n.id) || depth > 12 || ids.size >= 256 || !types.has(n.kind)
      || Object.keys(n).some(k => !fields.has(k))) fail();
    if (n.kind === "image") {
      if (typeof n.asset !== "string" || n.asset.length > 220 || !/^assets\/(?:[a-zA-Z0-9_-]+\/)*[a-zA-Z0-9_-]+\.(?:png|webp|jpg|jpeg|gif)$/.test(n.asset)
        || typeof n.label !== "string") fail();
    } else if (n.asset !== undefined) fail();
    ids.set(n.id, n);
    for (const text of [n.text, n.label]) if (text !== undefined && (typeof text !== "string" || text.length > 8192)) fail();
    if (n.action !== undefined && !key(n.action)) fail();
    if (n.columns !== undefined && (!Number.isInteger(n.columns) || n.columns < 1 || n.columns > 8)) fail();
    if (n.value !== undefined && !["string", "boolean", "number"].includes(typeof n.value)) fail();
    if (n.password !== undefined && (typeof n.password !== "boolean" || n.kind !== "input" || n.value !== undefined)) fail();
    if (n.disabled !== undefined && typeof n.disabled !== "boolean") fail();
    if (n.source !== undefined && (!key(n.source) || !["table", "list", "tree"].includes(n.kind) || !Number.isSafeInteger(n.total) || n.total! < 0)) fail();
    if (n.options !== undefined && (!Array.isArray(n.options) || n.options.length > 100 || n.options.some(v => typeof v !== "string" || v.length > 256))) fail();
    if (n.fields !== undefined && (n.kind !== "button" || !Array.isArray(n.fields) || n.fields.length > 32 || !n.fields.every(key))) fail();
    if (n.children !== undefined) {
      if (!Array.isArray(n.children) || !containers.has(n.kind)) fail();
      for (const child of n.children) visit(child, depth + 1);
    }
  }
  visit(tree.root, 1);
  for (const node of ids.values()) for (const id of node.fields ?? []) {
    const target = ids.get(id);
    if (!target || !["input", "textarea", "select", "switch", "checkbox", "radio"].includes(target.kind)) fail();
  }
  return tree;
}

// Copy first. A rejected operation never changes the live render tree.
export function updateTree(tree: Tree, input: unknown): Tree {
  if (!isWorkerJson(input)) fail();
  const patch = input as unknown as { baseRevision: number; revision: number; viewId: string; ops: Array<{ op: string; id: string; parent: string; index: number; node: NodeSpec; props: Partial<NodeSpec> }> };
  if (!patch || patch.viewId !== tree.viewId || patch.baseRevision !== tree.revision) throw new WorkerSdkError("stale_revision");
  if (!Array.isArray(patch.ops) || patch.ops.length > 128 || patch.revision <= tree.revision) fail();
  const copy: Tree = JSON.parse(JSON.stringify(tree));
  copy.revision = patch.revision;
  function locate(id: string, nodes: NodeSpec[]): { nodes: NodeSpec[]; at: number; node: NodeSpec } | undefined {
    for (const [at, node] of nodes.entries()) {
      if (node.id === id) return { nodes, at, node };
      const child = locate(id, node.children ?? []); if (child) return child;
    }
  }
  const roots = [copy.root];
  for (const op of patch.ops) {
    const found = locate(op.id, roots);
    if (op.op === "insert" || op.op === "move") {
      const node = op.op === "move" ? (found ?? fail()).nodes.splice(found!.at, 1)[0] : op.node;
      const parent = locate(op.parent, roots)?.node ?? fail();
      const children = parent.children ??= [];
      if (!Number.isInteger(op.index) || op.index < 0 || op.index > children.length) fail();
      children.splice(op.index, 0, node);
    } else {
      const { nodes, at, node } = found ?? fail();
      switch (op.op) {
        case "set":
          if (!op.props || ["id", "kind", "children", "password"].some(k => k in op.props)) fail();
          Object.assign(node, op.props); break;
        case "remove": nodes.splice(at, 1); break;
        case "replace": nodes[at] = op.node; break;
        default: fail();
      }
    }
    if (roots.length !== 1) fail();
    copy.root = roots[0]; validateTree(copy, tree.viewId);
  }
  return validateTree(copy, tree.viewId);
}

import { defineComponent, h, onScopeDispose, reactive, ref, watch, type VNode, type PropType } from "vue";
import { File, Folder, Info, Puzzle } from "@lucide/vue";
import CoButton from "../../components/ui/CoButton.vue";
import { t } from "../../i18n";
import type { WorkerJson } from "../addonWorkerProtocol";
import type { NodeSpec, Tree } from "./hostTree";

type Fields = Record<string, WorkerJson>;
type Range = (params: Fields, signal: AbortSignal) => Promise<WorkerJson>;
type Row = { rowId: string; cells: string[]; level?: number };
const Paged = defineComponent({
  props: { node: { type: Object as PropType<NodeSpec>, required: true }, revision: Number,
    range: { type: Function as PropType<Range>, required: true }, choose: { type: Function as PropType<(rowId: string) => void>, required: true } },
  setup(props) {
    const offset = ref(0), rows = ref<Row[]>([]), query = ref(""), failed = ref(false), selected = ref("");
    const pageSize = 50; let request: AbortController | undefined; let timer = 0;
    function load() {
      request?.abort(); window.clearTimeout(timer);
      const task = request = new AbortController(); failed.value = false;
      timer = window.setTimeout(async () => {
        try {
          const result = await props.range({ source: props.node.source!, offset: offset.value, limit: pageSize, query: query.value }, task.signal);
          if (task.signal.aborted) return;
          const ids = new Set<string>();
          if (!Array.isArray(result) || result.length > pageSize) throw new Error("invalid_page");
          rows.value = result.map(value => {
            const row = value as unknown as Row;
            if (!row || typeof row.rowId !== "string" || !row.rowId || row.rowId.length > 128 || ids.has(row.rowId)
              || !Array.isArray(row.cells) || row.cells.length > 16 || row.cells.some(c => typeof c !== "string" || c.length > 1024)
              || (row.level !== undefined && (!Number.isInteger(row.level) || row.level < 0 || row.level > 12))) throw new Error("invalid_row");
            ids.add(row.rowId); return row;
          });
        } catch { if (!task.signal.aborted) failed.value = true; }
      }, 120);
    }
    watch([offset, query, () => props.revision, () => props.node.source], load, { immediate: true });
    onScopeDispose(() => { request?.abort(); window.clearTimeout(timer); });
    return () => h("section", [
      h("input", { type: "search", "aria-label": props.node.label ?? t("extensionView.search"), maxlength: 128, value: query.value,
        onInput: (e: Event) => { query.value = (e.target as HTMLInputElement).value; offset.value = 0; } }),
      failed.value ? h("button", { onClick: load }, t("extensionView.retry")) : null,
      ...rows.value.map(row => h("button", { key: row.rowId, class: "cgl-row", "aria-pressed": selected.value === row.rowId,
        style: { paddingInlineStart: `${(row.level ?? 0) + 1}em` }, onClick: () => { selected.value = row.rowId; props.choose(row.rowId); } },
        row.cells.map(cell => h("span", cell)))),
      h("button", { disabled: !offset.value, onClick: () => { offset.value -= pageSize; } }, t("extensionView.prev")),
      h("button", { disabled: offset.value + pageSize >= (props.node.total ?? 0) || rows.value.length < pageSize, onClick: () => { offset.value += pageSize; } }, t("extensionView.next")),
    ]);
  },
});

export function renderer(send: (id: string, event: string, payload: Fields) => Promise<boolean>, range: Range, assetUrl: (name: string) => string) {
  const draft = reactive(new Map<string, string | number | boolean>());
  const pages = reactive(new Map<string, number>());
  const composing = new Set<string>();
  const conflicts = ref(false);
  let epoch = 0;
  function render(tree: Tree, busy: boolean) {
    const nodes = new Map<string, NodeSpec>();
    function collect(n: NodeSpec) { nodes.set(n.id, n); n.children?.forEach(collect); }
    collect(tree.root);
    for (const id of draft.keys()) if (!nodes.has(id)) draft.delete(id);
    function draw(n: NodeSpec): VNode {
      const key = n.id, value = draft.get(key) ?? n.value ?? "";
      const input = { disabled: n.disabled, "aria-label": n.label, autocomplete: "off" };
      const set = (e: Event) => { draft.set(key, (e.target as HTMLInputElement).value); };
      if (n.source) return h(Paged, { key, node: n, revision: tree.revision, range, choose: (rowId: string) => void send(key, "select", { rowId }) });
      switch (n.kind) {
        case "image": return h("img", { key, loading: "lazy", alt: n.label, src: assetUrl(n.asset!), referrerpolicy: "no-referrer" });
        case "icon": return h(new Map([["folder", Folder], ["file", File], ["info", Info]]).get(n.text ?? "") ?? Puzzle, { key, size: 18 });
        case "button": return h(CoButton, { key, disabled: busy || n.disabled, onClick: async () => {
          const fields: Fields = Object.create(null);
          for (const id of n.fields ?? []) {
            if (composing.has(id)) return;
            fields[id] = draft.get(id) ?? nodes.get(id)?.value ?? null;
          }
          const owner = epoch;
          const ok = await send(key, "press", { action: n.action ?? key, fields });
          if (owner !== epoch) return;
          for (const id of Object.keys(fields)) if ((ok || nodes.get(id)?.password) && draft.get(id) === fields[id]) draft.delete(id);
          conflicts.value = !ok && draft.size > 0;
        } }, () => n.label ?? n.text ?? key);
        case "input": case "textarea": return h("label", { key }, [n.label, h(n.kind, { ...input, maxlength: 4096,
          type: n.password ? "password" : "text", value: String(value), onInput: set,
          onCompositionstart: () => composing.add(key), onCompositionend: (e: Event) => { composing.delete(key); set(e); },
        })]);
        case "switch": case "checkbox": return h("label", { key }, [h("input", { ...input, type: "checkbox", role: n.kind === "switch" ? "switch" : undefined,
          checked: value === true, onChange: (e: Event) => draft.set(key, (e.target as HTMLInputElement).checked) }), n.label]);
        case "radio": return h("fieldset", { key }, [h("legend", n.label ?? ""), ...(n.options ?? []).map(option => h("label", { key: option }, [
          h("input", { type: "radio", disabled: n.disabled, checked: option === value, onChange: () => draft.set(key, option) }), option]))]);
        case "select": return h("label", { key }, [n.label, h("select", { ...input, value, onChange: set }, (n.options ?? []).map(v => h("option", { value: v }, v)))]);
        case "progress": return h("progress", { key, max: 100, value: Number(value), "aria-label": n.label });
        case "tabs": {
          const items = n.children ?? []; const index = Math.min(pages.get(key) ?? 0, items.length - 1);
          return h("section", { key }, [h("nav", items.map((child, i) => h("button", { key: child.id, "aria-pressed": index === i, onClick: () => pages.set(key, i) }, child.label ?? child.id))),
            ...items.map((child, i) => h("div", { key: child.id, hidden: i !== index }, [draw(child)]))]);
        }
        case "markdown": return h("section", { key }, (n.text ?? "").split("\n").map(line =>
          line.startsWith("## ") ? h("h3", line.slice(3)) : line.startsWith("# ") ? h("h2", line.slice(2)) : h("p", line)));
        default: return h("div", { key, class: `cgl-${n.kind}`, role: n.kind === "error" ? "alert" : undefined,
          style: n.kind === "grid" ? { "--columns": n.columns ?? 2 } : undefined }, [n.text ?? n.label, ...(n.children ?? []).map(draw)]);
      }
    }
    return h("div", { class: "cgl-host" }, [conflicts.value ? h("p", { role: "alert" }, t("extensionView.conflict")) : null, draw(tree.root)]);
  }
  return { render, clear() { epoch++; draft.clear(); pages.clear(); composing.clear(); conflicts.value = false; } };
}

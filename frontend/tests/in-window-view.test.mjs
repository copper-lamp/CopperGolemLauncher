import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";
import { createRenderer, h, inject, nextTick, ref, shallowRef } from "vue";

const loader = registerHooks({
  resolve(specifier, context, next) {
    if (context.parentURL?.endsWith("/inWindowView.ts")) {
      if (specifier === "./inWindowView.css") return { url: "data:text/javascript,export {}", shortCircuit: true };
      if (specifier.endsWith("/CoButton.vue")) return { url: "data:text/javascript,export default {}", shortCircuit: true };
      if (specifier === "../i18n") return { url: "data:text/javascript,export const useLocaleRef = () => globalThis.__testAddonLocale; export const t = key => key", shortCircuit: true };
    }
    return next(specifier, context);
  },
});
const { inWindowView } = await import("../src/modules/inWindowView.ts");
loader.deregister();

test("route shares host injection and locale, preserves local draft, and cancels on retirement and unmount", async () => {
  const makeNode = (type, text) => ({ type, text, children: [], parent: null });
  const renderer = createRenderer({
    createElement: type => makeNode(type),
    createText: text => makeNode("text", text), createComment: text => makeNode("comment", text),
    setElementText(node, text) { node.text = text; node.children.length = 0; },
    setText(node, text) { node.text = text; },
    patchProp(node, key, _, value) { node[key] = value; },
    parentNode: node => node.parent,
    nextSibling: node => node.parent?.children[node.parent.children.indexOf(node) + 1] ?? null,
    insert(node, parent, anchor) {
      if (node.parent) node.parent.children.splice(node.parent.children.indexOf(node), 1);
      const index = anchor ? parent.children.indexOf(anchor) : parent.children.length;
      parent.children.splice(index, 0, node); node.parent = parent;
    },
    remove(node) { if (node.parent) node.parent.children.splice(node.parent.children.indexOf(node), 1); node.parent = null; },
  });
  const context = Symbol("host context"), locale = ref("en-US"), live = shallowRef();
  globalThis.__testAddonLocale = locale;
  let mounted = 0, retained = 0, released = 0, finish, pending;
  const button = { props: ["view"], setup(props) {
    mounted++; const label = inject(context); const draft = ref("initial");
    return () => h("button", { onClick() { draft.value = "draft"; pending = props.view.call("save", {}).catch(e => e); } },
      [label, props.view.locale, draft.value].join(":"));
  } };
  const owner = () => ({
    component: () => button,
    retain() { retained++; return () => { released++; }; },
    call(_, __, signal) { return new Promise((_, reject) => signal.addEventListener("abort", () => reject(signal.reason), { once: true })); },
  });
  const activation = new Promise(resolve => { finish = resolve; });
  const View = inWindowView("route", "main", () => live.value, () => activation);
  const app = renderer.createApp(View); app.provide(context, "host");
  const root = makeNode("root"); app.mount(root);
  const child = () => root.children[0].children[0];
  try {
    assert.equal(child().role, "status");
    live.value = owner(); finish(); await nextTick();
    assert.equal(child().text, "host:en-US:initial");
    child().onClick(); locale.value = "zh-CN"; await nextTick();
    assert.equal(child().text, "host:zh-CN:draft");
    assert.equal(mounted, 1); assert.equal(retained, 1);
    live.value = owner(); await nextTick();
    assert.equal(child().text, "host:zh-CN:initial");
    assert.equal((await pending).name, "AbortError");
    assert.equal(released, 1); child().onClick();
  } finally { app.unmount(); delete globalThis.__testAddonLocale; }
  assert.equal((await pending).name, "AbortError");
  assert.equal(mounted, 2); assert.equal(released, 2);
});

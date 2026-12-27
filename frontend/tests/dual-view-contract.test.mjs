import assert from "node:assert/strict";
import { test } from "node:test";
import { checkCommandShape } from "../src/modules/addonWorkerHost.ts";
test("command shapes reject foreign fields and invalid revisions", () => {
  const shape = {revision:"integer", conflict:"boolean?"};
  checkCommandShape(shape, {revision:1});
  assert.throws(() => checkCommandShape(shape, {revision:1.5}), /command_shape/);
  assert.throws(() => checkCommandShape(shape, {revision:2, owner:"forged"}), /command_shape/);
});
import { updateTree, validateTree } from "../src/modules/views/hostTree.ts";
import { isWorkerJson } from "../src/modules/addonWorkerProtocol.ts";
const original = {viewId:"view", revision:1, root:{kind:"row",id:"root",children:[{kind:"input",id:"edit"}]}};
const patch = ops => ({viewId:"view",baseRevision:1,revision:2,ops});
test("invalid second operation rolls back the entire batch", () => {
  assert.throws(() => updateTree(original, patch([{op:"set",id:"edit",props:{value:"change"}},{op:"remove",id:"absent"}])));
  assert.equal(original.root.children[0].value, undefined);
  assert.throws(() => updateTree(original,{...patch([]),viewId:"other"}), /stale_revision/);
});
test("host UI never accepts HTML, duplicate IDs, scripts, password defaults or foreign prototype keys", () => {
  for (const node of [{kind:"html",id:"html"},{kind:"text",id:"root"},{kind:"button",id:"ok",onclick:"no"},{kind:"input",id:"pass",password:true,value:"no"}]) {
    assert.throws(() => validateTree({...original,root:{...original.root,children:[node]}},"view"));
  }
  assert.equal(isWorkerJson(JSON.parse('{"__proto__":{}}')), false);
});
test("subtree insertion and movement preserve identity", () => {
  const next = updateTree(original,patch([{op:"insert",parent:"root",index:0,node:{kind:"badge",id:"count"}}, {op:"move",id:"edit",parent:"root",index:0}]));
  assert.deepEqual(next.root.children.map(n=>n.id),["edit","count"]);
});

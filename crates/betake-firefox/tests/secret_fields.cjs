"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

class Node {
  constructor(parentNode) {
    this.parentNode = parentNode;
    this.children = [];
    parentNode?.children.push(this);
  }

  querySelectorAll(tag) {
    return this.children.flatMap(child =>
      child.localName === tag ? [child] : child.querySelectorAll(tag)
    );
  }
}

class Element extends Node {
  constructor(parent, localName = "div") {
    super(parent);
    this.localName = localName;
    this.parentElement = parent instanceof Element ? parent : null;
    this.isConnected = true;
    this.visibility = "visible";
    this.opacity = "1";
  }

  getRootNode() {
    return this.parentElement?.getRootNode() ?? this.parentNode;
  }

  matches(selector) {
    if (selector === ":disabled") return this.disabled;
    return selector.split(", ").includes(this.localName)
      || (this.role && selector.includes(`[role="${this.role}"]`));
  }

  getAttribute(name) {
    return this[name] ?? null;
  }

  getBoundingClientRect() {
    return { ...this.rect, right: this.rect.left + this.rect.width };
  }

  getClientRects() {
    return [this.getBoundingClientRect()];
  }
}

Object.assign(globalThis, { Element, Node, betakeAria: {}, getComputedStyle: node => node });
const source = fs.readFileSync("../../src/betake/firefox_experiment/page.js", "utf8");
const page = vm.runInThisContext(source + "\nbetakePage");
const group = vm.runInThisContext(`(${process.argv[2]})`);
const check = vm.runInThisContext(`(${process.argv[3]})`);
const state = vm.runInThisContext(`(${process.argv[4]})`);

function boxes(count, depth = 2, root = new Element(new Node(), "form")) {
  return Array.from({ length: count }, (_, i) => {
    let parent = root;
    for (let n = 1; n < depth; n++) parent = new Element(parent);
    return Object.assign(new Element(parent, "input"), {
      type: "text", maxLength: 1, form: null, size: 20, value: "",
      rect: { left: i * 48, top: 10, width: 40, height: 36 },
    });
  });
}

const marker = element => page.run(() => element, null, null).value;
const discover = (inputs, length = inputs.length) =>
  page.run(group, marker(inputs[0]), length);

for (const length of [4, 6, 7, 8]) {
  const inputs = boxes(length, 4);
  inputs[0].autocomplete = "one-time-code";
  for (const input of inputs) {
    input.maxLength = length === 4 ? 1 : length;
    input.inputMode = "numeric";
  }
  assert.deepEqual(discover(inputs), { value: inputs.map(marker) });
  assert.deepEqual(discover(inputs.slice(1), length), { value: [] });
}
const shadow = boxes(6, 1, new Node());
assert.deepEqual(discover(shadow), { value: shadow.map(marker) });
const collapsed = boxes(6);
collapsed.forEach((input, i) => { input.rect.left = i * 39; });
assert.deepEqual(discover(collapsed), { value: collapsed.map(marker) });
globalThis.document = {
  hasFocus: () => true,
  activeElement: { shadowRoot: { activeElement: { shadowRoot: { activeElement: shadow[1] } } } },
};
shadow[1].value = "0";
assert.deepEqual(page.run(state, marker(shadow[0]), null), { value: { focused: false, occupied: false } });
assert.deepEqual(page.run(state, marker(shadow[1]), null), { value: { focused: true, occupied: true } });
shadow[1].isConnected = false;
assert.deepEqual(page.run(state, marker(shadow[1]), null), { value: null });
assert.deepEqual(discover(boxes(6, 5)), { value: [] });
assert.deepEqual(discover(boxes(7), 6), { value: [] });
const overlay = boxes(1);
for (let i = 0; i < 6; i++) new Element(overlay[0].parentNode, "span");
assert.deepEqual(discover(overlay, 6), { value: [] });

for (const change of [
  inputs => { inputs[2].rect.left -= 12; },
  inputs => { inputs[2].rect.top += 50; },
  inputs => { inputs[2].rect.width = 20; },
  inputs => { inputs[2].rect.height = 0; },
  inputs => { inputs[2].maxLength = 3; },
  inputs => { inputs[2].form = {}; },
  inputs => { inputs[2].readOnly = true; },
  inputs => { inputs[2].disabled = true; },
  inputs => { inputs[2].type = "email"; },
  inputs => { inputs[2].visibility = "hidden"; },
  inputs => { inputs[2].parentElement.opacity = "0"; },
  inputs => { inputs[0].parentElement.role = "group"; },
  inputs => { inputs[0].parentElement.role = "dialog"; },
  inputs => { inputs[0].parentElement.localName = "fieldset"; },
  inputs => { inputs[2].parentNode = inputs[2].parentNode.parentNode; },
  inputs => inputs.forEach((input, i) => {
    input.maxLength = -1;
    input.rect = { top: 0, left: i * 90, width: 82, height: 30 };
  }),
]) {
  const inputs = boxes(6);
  change(inputs);
  assert.deepEqual(discover(inputs), { value: [] });
}

async function verify() {
  const inputs = boxes(6);
  const fields = discover(inputs).value;
  const expected = "001234";
  const match = (fields, expected, totp = true, complete = true) =>
    page.run(check, null, { fields, expected, totp, complete });
  inputs.forEach((input, i) => { input.value = expected[i]; });
  assert.deepEqual(await match(fields, expected), { value: true });
  assert.deepEqual(await match([fields[0]], "0", true, false), { value: true });
  inputs[0].value = "";
  assert.deepEqual(await match([fields[0]], "0", true, false), { value: false });
  setTimeout(() => { inputs[0].value = "0"; }, 10);
  assert.deepEqual(await match(fields, expected), { value: true });
  inputs[5].value = "4-";
  assert.deepEqual(await match(fields, expected), { value: false });
  inputs[5].isConnected = false;
  assert.deepEqual(await match(fields, expected), { value: null });
  const field = inputs[0];
  field.value = "001 234";
  assert.deepEqual(await match([fields[0]], "001-234"), { value: true });
  assert.deepEqual(await match([fields[0]], expected, false), { value: false });
  field.localName = "textarea";
  field.value = "001";
  assert.deepEqual(await match([fields[0]], expected, false), { value: false });
  field.localName = "div";
  field.textContent = expected;
  assert.deepEqual(await match([fields[0]], expected, false), { value: true });
}

verify().catch(error => {
  console.error(error);
  process.exitCode = 1;
});

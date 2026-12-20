// Build the Node bindings as for smoke.mjs, then run
// node tools/wasm/russian.mjs target/lt-ru.pack
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const pkg = process.env.LT_WASM_PKG ?? resolve(here, "../../target/wasm-pkg/node");
const { LtEngine } = createRequire(import.meta.url)(resolve(pkg, "lt_wasm.js"));
const data = readFileSync(process.argv[2] ?? resolve(here, "../../target/lt-ru.pack"));
const engine = new LtEngine("ru-RU", data, "{}");
assert.deepEqual(JSON.parse(engine.compile_failures_json()), []);

function check(text) {
  const { matches } = JSON.parse(engine.check_json(text));
  // The binding exposes UTF-8 byte ranges, including after a non-BMP scalar.
  const raw = Buffer.from(text);
  return matches.map(({ range, suggestions }) => [
    raw.subarray(range.start, range.end).toString(),
    suggestions[0]?.value,
  ]);
}

for (const [text, replacement] of [
  ["В новой версой появились функции.", "версии"],
  ["Мы работаем над новой версой программы.", "версией"],
  ["Для новой версой нужен тест.", "версии"],
  ["Установили новую версой.", "версию"],
  ["С выходом новой версой исправили ошибку.", "версии"],
  ["Готово. 🙂 Для новой версой нужен тест.", "версии"],
]) {
  assert.deepEqual(check(text), [["версой", replacement]], text);
}
assert.deepEqual(check("Мы идёт домой."), [["Мы идёт", "Мы идём"]]);
assert.deepEqual(check("С выходим новой версии исправили ошибку."), [["С выходим", "С выходом"]]);
assert.deepEqual(check("Готово. 🙂 В новый версиии есть поиск."), [
  ["новый версиии", "новой версии"],
]);
assert.deepEqual(check("В газете «Новости» мы идёт домой."), [["мы идёт", "мы идём"]]);
assert.deepEqual(check("Реплика: «Мы идёт домой»."), [["Мы идёт", undefined]]);
assert.deepEqual(check("Это цщъфщыэую."), [["цщъфщыэую", undefined]]);

const repeated = "В новой версой появились функции, а мы работаем над новой версой программы.";
assert.deepEqual(check(repeated), [["версой", "версии"], ["версой", "версией"]]);

const pair = "С выходим новой версой исправили баг с оплатой.";
assert.deepEqual(check(pair), [["С выходим", "С выходом"], ["версой", "версии"]]);
assert.deepEqual(check(pair.toLowerCase().slice(0, -1)), [
  ["с выходим", "с выходом"], ["версой", "версии"],
]);
assert.deepEqual(check(pair.replace("выходим", "выходом")), [["версой", "версии"]]);
assert.deepEqual(check(pair.replace("версой", "версии")), [["С выходим", "С выходом"]]);

for (const text of [
  "Мы выходим из дома.",
  "С новой вербой всё в порядке.",
  "Мы встретились с Верой.",
  "С выходом новой версии исправили баг с оплатой.",
  "Привет, как дела?",
]) {
  assert.deepEqual(check(text), [], text);
}
engine.free();

const filtered = new LtEngine("ru-RU", data, JSON.stringify({
  disabledRules: ["Verb_and_PREP", "MORFOLOGIK_RULE_RU_RU", "RU_VERB_CONJUGATION"],
}));
const sample = "С выходим новой версой исправили ошибку. Мы идёт домой.";
assert.deepEqual(JSON.parse(filtered.check_json(sample)).matches, []);
filtered.free();
console.log("Russian pack passed correction, byte range and rule activation checks.");

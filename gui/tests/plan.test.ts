// Testes do parser de planos com saídas reais capturadas dos containers
// (PostgreSQL 16, MariaDB 11, MySQL 8.4, SQLite). Rodar: node gui/tests/plan.test.ts
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parsePlan, type PlanNode } from "../src/editor/plan.ts";

const fx = (n: string) => readFileSync(new URL(`./fixtures/${n}`, import.meta.url), "utf8");
const flat = (ns: PlanNode[]): PlanNode[] => ns.flatMap((n) => [n, ...flat(n.children)]);

test("pg explain", () => {
  const p = parsePlan("pg", fx("pg_explain.json"));
  assert.equal(p.nodes.length, 1);
  const all = flat(p.nodes);
  assert.equal(all[0].label, "Limit");
  assert.match(all[0].cost!, /^\d+(\.\d+)?\.\.\d+(\.\d+)?$/);
  const seq = all.filter((n) => n.label === "Seq Scan");
  assert.ok(seq.length > 0 && seq.every((n) => n.warn && n.relation));
  assert.ok(all.some((n) => n.extra.some((e) => e.startsWith("Hash Cond"))));
  assert.ok(all.every((n) => n.actual === undefined));
});

test("pg analyze", () => {
  const p = parsePlan("pg", fx("pg_analyze.json"));
  const all = flat(p.nodes);
  assert.equal(all[0].label, "Bitmap Heap Scan");
  assert.equal(all[0].relation, "ex_ped");
  assert.match(all[0].actual!, /ms, rows=5/);
  assert.equal(all[1].label, "Bitmap Index Scan");
  assert.match(all[1].relation!, /idx ex_ped_cli/);
  assert.ok(p.summary.some((s) => s.startsWith("Execution Time")));
});

test("mariadb explain", () => {
  const all = flat(parsePlan("mysql", fx("maria_explain.json")).nodes);
  assert.deepEqual(all.map((n) => n.label), ["query block #1", "filesort", "temporary table", "ALL", "eq_ref"]);
  const p = all.find((n) => n.relation === "p")!;
  assert.ok(p.warn);
  assert.equal(p.rows, "10016");
  assert.ok(!all.find((n) => n.relation === "c")!.warn);
  assert.ok(all[1].extra.some((e) => e.startsWith("sort_key")));
});

test("mariadb analyze union", () => {
  const p = parsePlan("mysql", fx("maria_analyze.json"));
  const all = flat(p.nodes);
  const u = all.find((n) => n.relation === "<union1,2>")!;
  assert.ok(u && !u.warn);
  assert.equal(u.children.length, 2);
  const ref = all.find((n) => n.label === "ref")!;
  assert.match(ref.actual!, /ms, rows=5/);
  assert.ok(all.some((n) => n.label === "ALL" && n.relation === "ex_ped" && n.warn));
  assert.ok(p.summary[0].startsWith("optimization"));
});

test("mysql 8 explain", () => {
  const all = flat(parsePlan("mysql", fx("mysql_explain.json")).nodes);
  assert.deepEqual(all.map((n) => n.label), ["query block #1", "ordering operation", "grouping operation", "ALL", "ref"]);
  assert.equal(all[0].cost, "0.70");
  assert.ok(all[3].warn && all[3].relation === "c");
  assert.ok(all[1].extra.includes("using_filesort"));
  const two = flat(parsePlan("mysql", fx("mysql_explain2.json")).nodes);
  assert.ok(two.some((n) => n.relation?.startsWith("<union")));
  assert.ok(two.filter((n) => n.label.startsWith("query block")).length >= 2);
});

test("mysql 8 explain analyze (texto)", () => {
  const p = parsePlan("text", fx("mysql_analyze.txt"));
  assert.equal(p.nodes.length, 1);
  assert.equal(p.nodes[0].label, "Index lookup on ex_ped using cli_id (cli_id=5)");
  assert.equal(p.nodes[0].cost, "0.35");
  assert.match(p.nodes[0].actual!, /^time=/);
  const nested = parsePlan("text", "-> Limit: 10 row(s)  (cost=1 rows=2)\n    -> Table scan on t  (cost=1 rows=2)\n    -> Filter: (x = 1)\n        -> Index scan on u");
  assert.equal(nested.nodes[0].children.length, 2);
  assert.ok(nested.nodes[0].children[0].warn);
  assert.equal(nested.nodes[0].children[1].children[0].label, "Index scan on u");
});

test("sqlite eqp", () => {
  const p = parsePlan("sqlite", fx("sqlite_eqp.json"));
  assert.deepEqual(p.nodes.map((n) => n.label), ["SCAN u", "SEARCH t USING INTEGER PRIMARY KEY (rowid=?)", "LIST SUBQUERY 1", "USE TEMP B-TREE FOR ORDER BY"]);
  assert.ok(p.nodes[0].warn && !p.nodes[1].warn);
  assert.equal(p.nodes[2].children.length, 2);
  assert.ok(!parsePlan("sqlite", '[{"id":2,"parent":0,"detail":"SCAN t USING COVERING INDEX ta"}]').nodes[0].warn);
});

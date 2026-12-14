// Marcas de linha modificada na margem do editor SQL (como o VS Code): compara o texto atual
// com o último gravado no arquivo. Verde = linha nova, azul = alterada, vermelho = linhas apagadas.
import { RangeSet, StateEffect, StateField, type Extension, type Text } from "@codemirror/state";
import { EditorView, GutterMarker, gutter } from "@codemirror/view";

type Kind = "add" | "mod" | "del";

class DiffMarker extends GutterMarker {
  constructor(readonly kind: Kind) { super(); }
  eq(o: DiffMarker) { return o.kind === this.kind; }
  toDOM() {
    const d = document.createElement("div");
    d.className = "cm-diff-" + this.kind;
    return d;
  }
}
const MARK: Record<Kind, DiffMarker> = { add: new DiffMarker("add"), mod: new DiffMarker("mod"), del: new DiffMarker("del") };

/** novo texto de referência (ao salvar/abrir); null desliga as marcas */
export const setBaseline = StateEffect.define<string | null>();

// acima disso o trecho do meio não passa pelo LCS (tudo nele vira "alterada")
const MAX_CELLS = 4_000_000;

/** Tipo de cada linha do texto atual (índice 0-based); "del" = linhas apagadas logo acima dela. */
export function diffLines(base: string[], cur: string[]): Map<number, Kind> {
  const out = new Map<number, Kind>();
  let a = 0;
  while (a < base.length && a < cur.length && base[a] === cur[a]) a++;
  let eb = base.length, ec = cur.length;
  while (eb > a && ec > a && base[eb - 1] === cur[ec - 1]) { eb--; ec--; }
  const B = base.slice(a, eb), C = cur.slice(a, ec);
  const n = B.length, m = C.length;
  if (!n && !m) return out;

  // trechos [b0,b1) apagados e [c0,c1) inseridos, na ordem
  const hunks: [number, number, number, number][] = [];
  if (!n || !m || (n + 1) * (m + 1) > MAX_CELLS) {
    hunks.push([0, n, 0, m]);
  } else {
    // LCS por programação dinâmica (de trás para frente)
    const w = m + 1;
    const L = new Int32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i--)
      for (let j = m - 1; j >= 0; j--)
        L[i * w + j] = B[i] === C[j] ? L[(i + 1) * w + j + 1] + 1 : Math.max(L[(i + 1) * w + j], L[i * w + j + 1]);
    let i = 0, j = 0, hb = 0, hc = 0;
    while (i < n || j < m) {
      if (i < n && j < m && B[i] === C[j]) {
        if (hb < i || hc < j) hunks.push([hb, i, hc, j]);
        i++; j++; hb = i; hc = j;
      } else if (j < m && (i >= n || L[i * w + j + 1] >= L[(i + 1) * w + j])) j++;
      else i++;
    }
    if (hb < n || hc < m) hunks.push([hb, n, hc, m]);
  }

  for (const [b0, b1, c0, c1] of hunks) {
    const del = b1 - b0, ins = c1 - c0;
    for (let k = 0; k < ins; k++) out.set(a + c0 + k, k < del ? "mod" : "add");
    // só apagou: marca a linha de baixo (ou a última, se apagou o fim)
    if (!ins && del) {
      const at = Math.min(a + c0, cur.length - 1);
      if (!out.has(at)) out.set(at, "del");
    }
  }
  return out;
}

function compute(doc: Text, base: string | null): RangeSet<DiffMarker> {
  if (base == null) return RangeSet.empty;
  const kinds = diffLines(base.split("\n"), doc.toString().split("\n"));
  const ranges = [...kinds.entries()].sort((x, y) => x[0] - y[0]).map(([ln, k]) => MARK[k].range(doc.line(ln + 1).from));
  return RangeSet.of(ranges);
}

interface S { base: string | null; marks: RangeSet<DiffMarker> }

const field = StateField.define<S>({
  create: () => ({ base: null, marks: RangeSet.empty }),
  update(s, tr) {
    let base = s.base, dirty = tr.docChanged;
    for (const e of tr.effects) if (e.is(setBaseline)) { base = e.value; dirty = true; }
    return dirty ? { base, marks: compute(tr.state.doc, base) } : s;
  },
});

export function lineDiff(): Extension {
  return [
    field,
    gutter({
      class: "cm-diff-gutter",
      markers: (v) => v.state.field(field).marks,
    }),
    EditorView.theme({
      ".cm-diff-gutter": { width: "4px", minWidth: "4px" },
      ".cm-diff-gutter .cm-gutterElement": { padding: "0", position: "relative" },
      ".cm-diff-add, .cm-diff-mod": { position: "absolute", inset: "0 0 0 1px" },
      ".cm-diff-add": { background: "#73c991" },
      ".cm-diff-mod": { background: "#4c9ad8" },
      ".cm-diff-del": {
        position: "absolute", left: "0", top: "-4px", width: "0", height: "0",
        borderTop: "4px solid transparent", borderBottom: "4px solid transparent", borderLeft: "5px solid #e06c6c",
      },
    }),
  ];
}

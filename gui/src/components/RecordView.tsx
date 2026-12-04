import type { QueryResult, Value } from "../api";
import { cellText } from "../grid/format";
import { t } from "../i18n";

interface Props {
  columns: QueryResult["columns"];
  row: Value[] | null;
  pos: number;
  total: number;
  activeCol: number;
  onMove(delta: number): void;
  onCol(c: number): void;
}

// mesma classificação do grid: DECIMAL/NUMERIC e datas chegam como texto
const typeCls = (v: Value, type: string) =>
  v.t === "bool" ? (v.v ? " b-t" : " b-f")
  : v.t !== "text" ? ""
  : /numeric|decimal|^dec\b|number|money|zoned|packed/i.test(type) ? " num"
  : /date|time/i.test(type) ? " dt" : "";

// uma linha na vertical: coluna | tipo | valor
export default function RecordView({ columns, row, pos, total, activeCol, onMove, onCol }: Props) {
  return (
    <div className="record-view">
      <div className="record-nav">
        <button disabled={pos <= 0} onClick={() => onMove(-1)} title={t.gridPrev}>{"\uf053"}</button>
        <span className="muted">{t.gridRow} {total ? pos + 1 : 0} {t.gridOf} {total}</span>
        <button disabled={pos >= total - 1} onClick={() => onMove(1)} title={t.gridNext}>{"\uf054"}</button>
      </div>
      <div className="grid-wrap">
        {row && (
          <table className="grid record">
            <tbody>
              {columns.map((c, j) => (
                <tr key={j} className={j === activeCol ? "active" : ""} onMouseDown={() => onCol(j)}>
                  <th>{c.name}</th>
                  <td className="muted">{c.type_name}</td>
                  <td className={`${row[j].t}${typeCls(row[j], c.type_name)}${j === activeCol ? " sel" : ""}`}>{cellText(row[j])}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}

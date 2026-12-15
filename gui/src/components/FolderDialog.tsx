// Diálogos de pasta: criar/editar (nome + cor) e mover um item para uma pasta.
import { useState } from "react";
import Select from "./Select";
import { t } from "../i18n";
import { TYPE_COLORS } from "../settings";
import { ColorField } from "./ProfileEditor";

/** criar ou editar pasta. `taken`: nomes já usados (não pode repetir) */
export function FolderDialog({ initial, taken, nested, onSave, onClose }: {
  initial: { name: string; color: string } | null;
  /** "/" cria subpasta (conexões); nos scripts a pasta é um nível só */
  nested?: boolean;
  taken: string[];
  onSave(name: string, color: string): void;
  onClose(): void;
}) {
  const [name, setName] = useState(initial?.name ?? "");
  const [color, setColor] = useState(initial?.color ?? TYPE_COLORS[0]);
  // "a / b " vira "a/b"; nome só com espaços não vale
  const n = nested ? name.split("/").map((x) => x.trim()).filter(Boolean).join("/") : name.trim();
  const dup = !!n && n !== initial?.name && taken.includes(n);
  const [tried, setTried] = useState(false);
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <form className="dialog narrow" onSubmit={(e) => { e.preventDefault(); setTried(true); if (n && !dup) onSave(n, color); }}
        onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <h3>{initial ? t.fldEdit : t.fldNew}</h3>
        <label>
          {t.name}
          <input autoFocus value={name} spellCheck={false} onChange={(e) => setName(e.target.value)} />
        </label>
        {dup && <span className="err small">{t.fldExists}</span>}
        {!n && (tried || name.length > 0) && <span className="err small">{t.fldBlank}</span>}
        {nested && <span className="muted small">{t.fldSlashHint}</span>}
        <span className="fld-cap">{t.profColor}</span>
        <div className="fld-colors">
          <span className="swatches">
            <button type="button" className={"color-none" + (color === "" ? " on" : "")} title={t.setNoColor} onClick={() => setColor("")}>{"\uf05e"}</button>
            {TYPE_COLORS.map((c) => (
              <button key={c} type="button" className={"swatch" + (color === c ? " on" : "")} style={{ background: c }} title={c} onClick={() => setColor(c)} />
            ))}
          </span>
          <ColorField value={color} onChange={setColor} />
        </div>
        <div className="buttons">
          <button type="button" onClick={onClose}>{t.cancel}</button>
          <button type="submit" className="primary" disabled={dup}>{t.save}</button>
        </div>
      </form>
    </div>
  );
}

/** mover para pasta ("" = sem pasta) */
export function MoveDialog({ what, folders, current, onMove, onClose }: {
  what: string;
  folders: string[];
  current: string;
  onMove(folder: string): void;
  onClose(): void;
}) {
  const [v, setV] = useState(current);
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <form className="dialog narrow" onSubmit={(e) => { e.preventDefault(); onMove(v); }} onKeyDown={(e) => e.key === "Escape" && onClose()}>
        <h3>{t.fldMoveTitle.replace("{0}", what)}</h3>
        <Select value={v} autoFocus onChange={(e) => setV(e.target.value)}>
          <option value="">{t.fldNone}</option>
          {folders.map((f) => <option key={f} value={f}>{f}</option>)}
        </Select>
        <div className="buttons">
          <button type="button" onClick={onClose}>{t.cancel}</button>
          <button type="submit" className="primary">{t.fldMove}</button>
        </div>
      </form>
    </div>
  );
}

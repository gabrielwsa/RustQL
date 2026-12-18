import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import Select from "./Select";
import { t } from "../i18n";
import { ACCENTS, DEFAULTS, fontStack, save, settings, SUGGESTED_FONTS, type Settings } from "../settings";
import type { ConnectionConfig, Profile } from "../api";
import { deleteProfile, useProfiles } from "../profiles";
import { policyLabel, ProfileChip, ProfileForm } from "./ProfileEditor";
import { ask } from "./Confirm";
import { AboutPane } from "../Update";
import { formatSql } from "../editor/format";

// exemplo da prévia de Formatação SQL (formatSql lê as configurações já aplicadas na pré-visualização)
const FMT_SAMPLE = "select c.id, c.nome, count(p.id) as pedidos from clientes c left join pedidos p on p.cliente_id = c.id where c.ativo = 1 group by c.id, c.nome order by pedidos desc";
import { systemTitlebarActive } from "../windowChrome";
import { ACTIONS, binding, comboOf, conflicts, normalize, type KeyArea } from "../keymap";

// linha do formulário (mesmo padrão do diálogo de conexão)
function F({ label, children }: { label?: string; children: React.ReactNode }) {
  return (
    <>
      <span className="f-label">{label}</span>
      <div className="f-field">{children}</div>
    </>
  );
}

/** Fontes instaladas (fontconfig), lidas uma vez por sessão */
let fontCache: Promise<string[]> | null = null;
const systemFonts = () => (fontCache ??= invoke<string[]>("system_fonts").catch(() => []));

/** Escolha de fonte: a embutida, as sugeridas instaladas e todas as instaladas (cada uma no próprio desenho) */
function FontPick({ value, onChange }: { value: string; onChange(v: string): void }) {
  const [all, setAll] = useState<string[]>([]);
  useEffect(() => { void systemFonts().then(setAll); }, []);
  const have = new Set(all.map((f) => f.toLowerCase()));
  const sug = SUGGESTED_FONTS.filter((f) => have.has(f.toLowerCase()));
  const sugSet = new Set(sug.map((f) => f.toLowerCase()));
  const rest = all.filter((f) => !sugSet.has(f.toLowerCase()));
  const opt = (f: string) => <option key={f} value={f}><span style={{ fontFamily: fontStack(f) }}>{f}</span></option>;
  return (
    <Select className="font-pick" value={value} onChange={(e) => onChange(e.target.value)}>
      <option value="">{t.setFontDefault}</option>
      {value && !have.has(value.toLowerCase()) && <option value={value}>{value}</option>}
      {sug.length > 0 && <optgroup label={t.setFontSuggested}>{sug.map(opt)}</optgroup>}
      {rest.length > 0 && <optgroup label={t.setFontInstalled}>{rest.map(opt)}</optgroup>}
    </Select>
  );
}

function Num({ value, min, max, step = 1, onChange }: { value: number; min: number; max: number; step?: number; onChange(v: number): void }) {
  return (
    <span className="stepper">
      <button type="button" disabled={value <= min} onClick={() => onChange(Math.max(min, value - step))}>-</button>
      <span className="stepper-val">{value}</span>
      <button type="button" disabled={value >= max} onClick={() => onChange(Math.min(max, value + step))}>+</button>
    </span>
  );
}

// linha das Configurações: nome (e frase curta) à esquerda, controle à direita
function Row({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="set-row">
      <span className="set-lbl">{label}{hint && <span className="muted small">{hint}</span>}</span>
      <span className="set-ctl">{children}</span>
    </div>
  );
}

// liga/desliga
function Switch({ on, onChange }: { on: boolean; onChange(v: boolean): void }) {
  return <button type="button" role="switch" aria-checked={on} className={"switch" + (on ? " on" : "")} onClick={() => onChange(!on)} />;
}

// botões lado a lado (escolha única)
function Seg<T extends string | number>({ value, opts, onChange }: { value: T; opts: [T, string][]; onChange(v: T): void }) {
  return (
    <span className="seg">
      {opts.map(([v, l]) => (
        <button key={String(v)} type="button" className={v === value ? "on" : ""} onClick={() => onChange(v)}>{l}</button>
      ))}
    </span>
  );
}

/** Perfis de conexão: lista + edição inline (grava direto no backend). */
function ProfilesPane({ conns, onConnsChanged }: { conns: ConnectionConfig[]; onConnsChanged?(): void }) {
  const list = useProfiles();
  const [edit, setEdit] = useState<Profile | "new" | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const used = (id: string) => conns.filter((c) => c.profile_id === id).length;
  const remove = async (p: Profile) => {
    const n = used(p.id);
    const msg = `${t.profDelete} "${p.name}"?` + (n ? `\n\n${n} ${t.profInUse}` : "");
    if (!(await ask(msg, true))) return;
    try { await deleteProfile(p.id); setErr(null); if (n) onConnsChanged?.(); } catch (e) { setErr(String(e)); }
  };
  return (
    <>
      <div className="set-grp set-grp-act">
        <span>{t.profList}</span>
        {edit !== "new" && <button type="button" onClick={() => setEdit("new")}>{"\uf067"} {t.profNew}</button>}
      </div>
      <div className="prof-list">
        {list.length === 0 && edit !== "new" && <div className="muted prof-empty">{t.profNone}</div>}
        {edit === "new" && (
          <div className="prof-edit">
            <ProfileForm auto initial={null} onDone={() => setEdit(null)} />
          </div>
        )}
        {list.map((p) => (edit !== "new" && edit?.id === p.id ? (
          <div key={p.id} className="prof-edit">
            <ProfileForm auto initial={p} onDone={() => setEdit(null)} />
          </div>
        ) : (
          <div key={p.id} className="prof-card" title={t.edit} onClick={() => setEdit(p)}>
            <ProfileChip name={p.name} color={p.color} />
            <span className="prof-main">
              <span className="prof-name">{p.name}</span>
              <span className="muted small">{used(p.id)} {t.profConns}</span>
            </span>
            <span className="prof-tag">{policyLabel(p.policy)}</span>
            <span className="prof-acts">
              <button type="button" className="icon" title={t.edit} onClick={(e) => { e.stopPropagation(); setEdit(p); }}>{"\uf040"}</button>
              <button type="button" className="icon danger" title={t.remove} onClick={(e) => { e.stopPropagation(); remove(p); }}>{"\uf1f8"}</button>
            </span>
          </div>
        )))}
        {err && <div className="err small">{err}</div>}
      </div>
    </>
  );
}

const AREAS: [KeyArea, () => string][] = [["general", () => t.kGeneral], ["editor", () => t.kEditor], ["grid", () => t.kGrid]];

/** Atalhos: clique grava a próxima combinação; Esc cancela, Backspace limpa. */
function KeysPane({ keys, onChange }: { keys: Record<string, string>; onChange(k: Record<string, string>): void }) {
  const [rec, setRec] = useState<string | null>(null);
  const [q, setQ] = useState("");
  // busca pelo nome da ação ou pela tecla (ex.: "ctrl+s", "colar")
  const hit = (a: (typeof ACTIONS)[number]) => {
    const s = q.trim().toLowerCase().replace(/\s+/g, "");
    if (!s) return true;
    return a.label().toLowerCase().replace(/\s+/g, "").includes(s) || binding(a.id, keys).toLowerCase().replace(/\s+/g, "").includes(s);
  };
  // N11: tecla de outro comando (gravar ou restaurar o padrão): pergunta e tira de lá;
  // dois comandos com a mesma tecla faziam o primeiro ganhar e o outro sumir
  const setKey = (id: string, combo: string | null) => {
    const n = { ...keys };
    const def = normalize(ACTIONS.find((a) => a.id === id)?.def ?? "");
    if (combo == null || combo === def) delete n[id]; else n[id] = combo;
    const cf = conflicts(id, n);
    if (!cf.length) { onChange(n); return; }
    const names = cf.map((x) => `"${x.label()}"`).join(", ");
    void ask(t.kTakeFrom.replace("{0}", binding(id, n)).replace(/\{1\}/g, names)).then((ok) => {
      if (!ok) return;
      for (const x of cf) n[x.id] = "";
      onChange(n);
    });
  };
  const onKey = (id: string, e: React.KeyboardEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const plain = !e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey;
    if (plain && e.key === "Escape") { setRec(null); return; }
    if (plain && e.key === "Backspace") { setKey(id, ""); setRec(null); return; }
    const c = comboOf(e);
    if (!c) return;
    setRec(null);
    setKey(id, c);
  };
  return (
    <div className="keys-pane">
      <div className="keys-search">
        <span className="muted">{"\uf002"}</span>
        <input autoFocus value={q} spellCheck={false} placeholder={t.keysSearch} onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Escape" && q) { e.preventDefault(); e.stopPropagation(); setQ(""); } }} />
      </div>
      {ACTIONS.filter(hit).length === 0 && <div className="muted pad">{t.keysNone}</div>}
      {AREAS.filter(([area]) => ACTIONS.some((a) => a.area === area && hit(a))).map(([area, label]) => (
        <div key={area} className="keys-group">
          <div className="f-section">{label()}</div>
          {ACTIONS.filter((a) => a.area === area && hit(a)).map((a) => {
            const b = binding(a.id, keys);
            const cf = conflicts(a.id, keys);
            const custom = keys[a.id] !== undefined;
            return (
              <div key={a.id} className="key-row">
                <span className="key-label">{a.label()}</span>
                <button type="button" className={"key-rec" + (rec === a.id ? " on" : "") + (custom ? " custom" : "") + (cf.length ? " conflict" : "")}
                  title={t.kRecordHint}
                  onClick={() => setRec(rec === a.id ? null : a.id)}
                  onBlur={() => setRec((r) => (r === a.id ? null : r))}
                  onKeyDown={(e) => { if (rec === a.id) onKey(a.id, e); }}>
                  {rec === a.id ? t.kPress : b || <span className="muted">{t.kNone}</span>}
                </button>
                <button type="button" className="icon" title={t.kResetOne} disabled={!custom}
                  onClick={() => setKey(a.id, null)}>{"\uf0e2"}</button>
                {cf.length > 0 && <span className="key-warn">{"\uf071"} {t.kConflict}: {cf.map((x) => x.label()).join(", ")}</span>}
              </div>
            );
          })}
        </div>
      ))}
    </div>
  );
}

interface DialogProps {
  onClose(): void;
  /** contagem de uso dos perfis */
  conns?: ConnectionConfig[];
  /** excluir perfil muda conexões no backend */
  onConnsChanged?(): void;
}

export default function SettingsDialog({ onClose, conns = [], onConnsChanged }: DialogProps) {
  // o original é lido UMA vez: a pré-visualização já grava, e reler a cada render
  // fazia o Cancelar "restaurar" o valor novo
  const [original] = useState<Settings>(() => settings());
  const [s, setS] = useState<Settings>(original);
  const [tab, setTab] = useState("appearance");
  // pré-visualiza na hora; Cancelar volta ao que era
  const set = (p: Partial<Settings>) => {
    const n = { ...s, ...p };
    setS(n);
    if (p.lang === undefined) save({ ...n, lang: original.lang });
  };
  const cancel = () => { save(original); onClose(); };
  const ok = () => { save(s); onClose(); };

  return (
    <div className="overlay" onMouseDown={cancel}>
      <form className="dialog wide settings" onMouseDown={(e) => e.stopPropagation()}
        onSubmit={(e) => { e.preventDefault(); ok(); }}
        onKeyDown={(e) => e.key === "Escape" && cancel()}>
        <h3>{"\uf013"} {t.setTitle}</h3>
        <div className="set-body">
          <nav className="set-nav">
            <button type="button" className={tab === "appearance" ? "on" : ""} onClick={() => setTab("appearance")}>
              <span className="set-ico">{"\uf1fc"}</span>{t.setAppearance}
            </button>
            <button type="button" className={tab === "behavior" ? "on" : ""} onClick={() => setTab("behavior")}>
              <span className="set-ico">{"\uf0ad"}</span>{t.setBehavior}
            </button>
            <button type="button" className={tab === "format" ? "on" : ""} onClick={() => setTab("format")}>
              <span className="set-ico">{"\uf121"}</span>{t.setFormat}
            </button>
            <button type="button" className={tab === "profiles" ? "on" : ""} onClick={() => setTab("profiles")}>
              <span className="set-ico">{"\uf043"}</span>{t.setProfiles}
            </button>
            <button type="button" className={tab === "keys" ? "on" : ""} onClick={() => setTab("keys")}>
              <span className="set-ico">{"\uf11c"}</span>{t.setKeys}
            </button>
            <button type="button" className={tab === "about" ? "on" : ""} onClick={() => setTab("about")}>
              <span className="set-ico">{"\uf05a"}</span>{t.setAbout}
            </button>
          </nav>
          <div className="set-pane">
            {tab === "appearance" && (
              <div className="set-rows">
                <div className="set-grp">{t.setGrpGeneral}</div>
                <Row label={t.setLang} hint={s.lang !== original.lang ? t.setLangReload : undefined}>
                  <Select className="lang" value={s.lang} onChange={(e) => set({ lang: e.target.value as Settings["lang"] })}>
                    <option value="auto">{t.setLangAuto}</option>
                    <option value="pt">Português</option>
                    <option value="es">Español</option>
                    <option value="en">English</option>
                  </Select>
                </Row>
                <Row label={t.setAccent}>
                  <span className="swatches">
                    {ACCENTS.map((c) => (
                      <button key={c} type="button" className={"swatch" + (s.accent === c ? " on" : "")}
                        style={{ background: c }} title={c} onClick={() => set({ accent: c })} />
                    ))}
                  </span>
                </Row>
                <Row label={t.setRadius}>
                  <Seg value={s.radius} onChange={(v) => set({ radius: v })}
                    opts={[[0, t.setRadiusNone], [4, t.setRadiusSmall], [6, t.setRadiusMedium], [10, t.setRadiusLarge]]} />
                </Row>

                <div className="set-grp">{t.setGrpFonts}</div>
                <Row label={t.setFontUi}>
                  <FontPick value={s.uiFamily} onChange={(v) => set({ uiFamily: v })} />
                  <Num value={s.uiFont} min={11} max={18} onChange={(v) => set({ uiFont: v })} />
                </Row>
                <Row label={t.setFontEditor}>
                  <FontPick value={s.editorFamily} onChange={(v) => set({ editorFamily: v })} />
                  <Num value={s.editorFont} min={10} max={24} onChange={(v) => set({ editorFont: v })} />
                </Row>
                <Row label={t.setFontGrid}>
                  <Num value={s.gridFont} min={10} max={18} onChange={(v) => set({ gridFont: v })} />
                </Row>

                <div className="set-grp">{t.setGrpEditorGrid}</div>
                <Row label={t.setCursor}>
                  <Seg value={s.cursorStyle} onChange={(v) => set({ cursorStyle: v })}
                    opts={[["block", t.setCursorBlock], ["line", t.setCursorLine], ["underline", t.setCursorUnderline]]} />
                </Row>
                <Row label={t.setTypeColorsShort} hint={t.setTypeColorsHint}>
                  <Switch on={s.typeColors} onChange={(v) => set({ typeColors: v })} />
                </Row>
                <Row label={t.setAnimations} hint={t.setAnimationsHint}>
                  <Switch on={s.animations} onChange={(v) => set({ animations: v })} />
                </Row>

                <div className="set-grp">{t.setGrpWindow}</div>
                <Row label={t.setTitlebar} hint={t.setTitlebarHint}>
                  <Seg value={s.systemTitlebar ? "system" : s.ownTitlebar}
                    onChange={(v) => set(v === "system" ? { systemTitlebar: true } : { systemTitlebar: false, ownTitlebar: v })}
                    opts={[["system", t.setTbSystem], ["bar", t.setTbBar], ["tabs", t.setTbTabs]]} />
                </Row>
                {s.systemTitlebar !== systemTitlebarActive && (
                  <div className="set-note-bar">
                    <span>{t.winRestartNote}</span>
                    <button type="button" onClick={() => window.dispatchEvent(new Event("rustql:restart-app"))}>{"\uf021"} {t.winRestartNow}</button>
                  </div>
                )}
              </div>
            )}
            {tab === "profiles" && (
              <div className="set-rows">
                <div className="set-grp">{t.setGrpTint}</div>
                <Row label={t.setTintOnShort} hint={t.setTintOnHint}>
                  <Switch on={s.tintOn} onChange={(v) => set({ tintOn: v })} />
                </Row>
                <Row label={t.setTintStyle}>
                  <span className={s.tintOn ? "" : "set-off"}>
                    <Seg value={s.tintStyle} onChange={(v) => set({ tintStyle: v })}
                      opts={[["frame", t.setTintFrame], ["fill", t.setTintFill]]} />
                  </span>
                </Row>
                {s.tintStyle === "fill" && (
                  <Row label={t.setTintStrength}>
                    <span className={"tint-range" + (s.tintOn ? "" : " set-off")}>
                      <input type="range" min={5} max={60} step={1} value={s.tintPct} disabled={!s.tintOn}
                        onChange={(e) => set({ tintPct: Number(e.target.value) })} />
                      <span className="tint-val">{s.tintPct}%</span>
                      <span className="tint-sample" style={{ background: `color-mix(in srgb, #d05050 ${s.tintOn ? s.tintPct : 0}%, #1b1e23)` }} title={t.setTintSample}>Produção</span>
                    </span>
                  </Row>
                )}
                <ProfilesPane conns={conns} onConnsChanged={onConnsChanged} />
              </div>
            )}
            {tab === "behavior" && (
              <div className="set-rows">
                <div className="set-grp">{t.setGrpOpen}</div>
                <Row label={t.setTableClick}>
                  <Seg value={s.tableClick} onChange={(v) => set({ tableClick: v })}
                    opts={[["data", t.setTableClickData], ["entity", t.setTableClickEntity]]} />
                </Row>
                <Row label={t.setRestoreShort} hint={t.setRestoreHint}>
                  <Switch on={s.restoreSession} onChange={(v) => set({ restoreSession: v })} />
                </Row>

                <div className="set-grp">{t.setGrpResults}</div>
                <Row label={t.setPageSize} hint={t.setPageSizeHint}>
                  <Seg value={s.pageSize} onChange={(v) => set({ pageSize: v })}
                    opts={[...new Set([50, 100, 200, 500, 1000, 5000, s.pageSize])].sort((a, b) => a - b).map((n) => [n, String(n)] as [number, string])} />
                </Row>
                <Row label={t.setInfiniteShort} hint={t.setInfiniteHint}>
                  <Switch on={s.infiniteScroll} onChange={(v) => set({ infiniteScroll: v })} />
                </Row>

                <div className="set-grp">{t.setGrpSafety}</div>
                <Row label={t.setNoWhereShort} hint={t.setNoWhereHint}>
                  <Switch on={s.confirmNoWhere} onChange={(v) => set({ confirmNoWhere: v })} />
                </Row>
              </div>
            )}
            {tab === "format" && (
              <div className="set-rows">
                <div className="set-grp">{t.setFormat}</div>
                <Row label={t.setKeywords} hint={t.setKeywordsHint}>
                  <Seg value={s.keywordUpper ? "upper" : "lower"} onChange={(v) => set({ keywordUpper: v === "upper" })}
                    opts={[["upper", "SELECT"], ["lower", "select"]]} />
                </Row>
                <Row label={t.setIndent}>
                  <Seg value={s.indent} onChange={(v) => set({ indent: v })}
                    opts={[[2, `2 ${t.setSpaces}`], [4, `4 ${t.setSpaces}`]]} />
                </Row>
                <div className="set-fmt-prev">
                  <pre key={`${s.keywordUpper}${s.indent}`}>{formatSql(FMT_SAMPLE, null)}</pre>
                </div>
              </div>
            )}
            {tab === "keys" && (
              <div className="form labels-wide">
                <div className="f-section keys-head">
                  <span>{t.setKeys}</span>
                  <button type="button" disabled={Object.keys(s.keys).length === 0} onClick={() => set({ keys: {} })}>{t.kResetAll}</button>
                </div>
                <div className="prof-wrap"><KeysPane keys={s.keys} onChange={(keys) => set({ keys })} /></div>
              </div>
            )}
            {tab === "about" && (
              <div className="form labels-wide">
                <div className="f-section">{t.setAbout}</div>
                <AboutPane />
              </div>
            )}
          </div>
        </div>
        <div className="buttons">
          <button type="button" onClick={() => setS(() => { const n = { ...DEFAULTS, lang: s.lang }; save({ ...n, lang: original.lang }); return n; })}>
            {t.setReset}
          </button>
          <span className="grow" />
          <button type="button" onClick={cancel}>{t.cancel}</button>
          <button type="submit" className="primary">{t.save}</button>
        </div>
      </form>
    </div>
  );
}

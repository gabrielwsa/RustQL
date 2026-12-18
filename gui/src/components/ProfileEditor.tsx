import { useEffect, useRef, useState } from "react";
import type { ConnectionConfig, EditPolicy, Profile } from "../api";
import { t } from "../i18n";
import { TYPE_COLORS } from "../settings";
import { profileOf, saveProfile, useProfiles } from "../profiles";

const HEX = /^#[0-9a-fA-F]{6}$/;

/** cor livre: seletor do sistema + campo hex */
export function ColorField({ value, onChange }: { value: string; onChange(c: string): void }) {
  const [text, setText] = useState(value);
  useEffect(() => setText(value), [value]);
  const custom = value !== "" && !TYPE_COLORS.includes(value);
  return (
    <span className="color-field">
      <label className={"swatch picker" + (custom ? " on" : "")} style={{ background: value || "transparent" }} title={t.setPickColor}>
        <input type="color" value={HEX.test(value) ? value : "#808080"}
          onChange={(e) => { setText(e.target.value); onChange(e.target.value); }} />
        {!custom && <span className="picker-plus">+</span>}
      </label>
      <input className="hex" value={text} placeholder="#rrggbb" spellCheck={false} maxLength={7}
        onChange={(e) => {
          const v = e.target.value.startsWith("#") ? e.target.value : "#" + e.target.value;
          setText(v);
          if (HEX.test(v)) onChange(v.toLowerCase());
        }}
        onBlur={() => setText(value)} />
    </span>
  );
}

export const policyLabel = (p: EditPolicy) => (p === "confirm" ? t.polConfirm : p === "block" ? t.polBlock : t.polAllow);

/** Formulário de perfil (sem <form>: vive dentro de outros formulários). */
/** `auto`: grava sozinho a cada mudança (Configurações), sem botão Salvar. */
export function ProfileForm({ initial, onDone, auto }: { initial: Profile | null; onDone(p: Profile | null): void; auto?: boolean }) {
  const [p, setP] = useState<Profile>(initial ?? { id: crypto.randomUUID(), name: "", color: TYPE_COLORS[0], policy: "confirm" });
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const set = (x: Partial<Profile>) => { setP({ ...p, ...x }); setErr(null); };
  // gravação automática (com nome); digitação no nome espera um pouco
  const first = useRef(true);
  useEffect(() => {
    if (!auto) return;
    if (first.current) { first.current = false; return; }
    const v = { ...p, name: p.name.trim() };
    if (!v.name) return;
    const h = setTimeout(() => { saveProfile(v).catch((e) => setErr(String(e))); }, 350);
    return () => clearTimeout(h);
  }, [auto, p]);
  const ok = async () => {
    const v = { ...p, name: p.name.trim() };
    if (!v.name) { setErr(t.profNameReq); return; }
    setBusy(true);
    try { await saveProfile(v); onDone(v); } catch (e) { setErr(String(e)); } finally { setBusy(false); }
  };
  const polHint = p.policy === "confirm" ? t.polConfirmHint : p.policy === "block" ? t.polBlockHint : t.polAllowHint;
  return (
    <div className="prof-form2"
      onKeyDown={(e) => {
        if (e.key === "Enter" && (e.target as HTMLElement).tagName === "INPUT") { e.preventDefault(); if (auto) { if (p.name.trim()) saveProfile({ ...p, name: p.name.trim() }).then(() => onDone(p)).catch((x) => setErr(String(x))); } else ok(); }
        else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); onDone(null); }
      }}>
      <div className="pf-head">
        <ProfileChip name={p.name} color={p.color} />
        <input className="grow pf-name" autoFocus value={p.name} placeholder={t.name} onChange={(e) => set({ name: e.target.value })} />
      </div>
      <div className="pf-row">
        <span className="pf-lbl">{t.profColor}</span>
        <span className="pf-ctl">
          <span className="swatches">
            <button type="button" className={"color-none" + (p.color === "" ? " on" : "")} title={t.setNoColor}
              onClick={() => set({ color: "" })}>{"\uf05e"}</button>
            {TYPE_COLORS.map((c) => (
              <button key={c} type="button" className={"swatch" + (p.color === c ? " on" : "")}
                style={{ background: c }} title={c} onClick={() => set({ color: c })} />
            ))}
          </span>
          <ColorField value={p.color} onChange={(c) => set({ color: c })} />
        </span>
      </div>
      <div className="pf-row">
        <span className="pf-lbl">{t.profPolicy}<span className="muted small">{polHint}</span></span>
        <span className="pf-ctl">
          <span className="seg">
            {(["allow", "confirm", "block"] as EditPolicy[]).map((v) => (
              <button key={v} type="button" className={p.policy === v ? "on" : ""} onClick={() => set({ policy: v })}>{policyLabel(v)}</button>
            ))}
          </span>
        </span>
      </div>
      <div className="pf-foot">
        <span className="muted small grow">{err ? <span className="err">{err}</span> : auto ? t.profAutoNote : t.profPolicyNote}</span>
        {auto && <button type="button" onClick={() => onDone(p)}>{"\uf00c"} {t.profDone}</button>}
        {!auto && <button type="button" onClick={() => onDone(null)}>{t.cancel}</button>}
        {!auto && <button type="button" className="primary" disabled={busy} onClick={ok}>{t.save}</button>}
      </div>
    </div>
  );
}

/** Quadradinho com a inicial do perfil na cor dele (lista e edição de perfis). */
export function ProfileChip({ name, color }: { name: string; color: string }) {
  const c = color || "var(--muted)";
  return (
    <span className="prof-chip" style={{ color: c, borderColor: c, background: color ? `color-mix(in srgb, ${color} 18%, transparent)` : "transparent" }}>
      {(name.trim()[0] ?? "?").toUpperCase()}
    </span>
  );
}

/** Diálogo pequeno para criar perfil a partir da conexão. */
export function ProfileDialog({ onDone }: { onDone(p: Profile | null): void }) {
  return (
    // fora do <form> da conexão, mas dentro do overlay dela: não deixa o clique fechar as duas
    <div className="overlay" onMouseDown={(e) => { e.stopPropagation(); onDone(null); }}>
      <div className="dialog prof-dialog" onMouseDown={(e) => e.stopPropagation()}>
        <h3>{t.profNew}</h3>
        <ProfileForm initial={null} onDone={onDone} />
      </div>
    </div>
  );
}

/** Selo com o nome e a cor do perfil da conexão (nada se não tiver perfil). */
export function ProfileBadge({ conn }: { conn: ConnectionConfig | null | undefined }) {
  const p = profileOf(conn, useProfiles());
  if (!p) return null;
  return <span className="badge" style={{ color: p.color || "var(--muted)" }} title={policyLabel(p.policy)}>{p.name}</span>;
}

/** Bolinha com a cor do perfil. */
export function ProfileDot({ conn }: { conn: Pick<ConnectionConfig, "profile_id"> | null | undefined }) {
  const p = profileOf(conn, useProfiles());
  if (!p) return null;
  return <span className="pdot" style={{ background: p.color || "var(--muted)" }} title={p.name} />;
}

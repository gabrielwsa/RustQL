import Spinner from "./Spinner";
import Select from "./Select";
import { useRef, useState } from "react";
import { open as openFile } from "@tauri-apps/plugin-dialog";
import { api, ConnectionConfig, DriverInfo, DriverKind, PASSWORD_REQUIRED, SshAuth, SshTunnel, UNREACHABLE } from "../api";
import { unreachableText } from "../errors";
import { isHostKey, SSH_PASSWORD_REQUIRED, trustHostKey } from "./SshPrompt";
import { t } from "../i18n";
import { useProfiles } from "../profiles";
import { ProfileDialog } from "./ProfileEditor";

interface Props {
  initial: ConnectionConfig | null;
  drivers: DriverInfo[];
  onSave(c: ConnectionConfig, password: string | undefined, sshPassword: string | undefined): void;
  onClose(): void;
}

const blank = (d: DriverInfo | undefined): ConnectionConfig => ({
  id: crypto.randomUUID(),
  name: "",
  driver: d?.kind ?? "postgres",
  host: d?.file_based ? "" : "localhost",
  port: d?.default_port ?? null,
  database: "",
  user: "",
  folder: null,
  profile_id: null,
  read_only: false,
  ssh: null,
  save_password: true,
  properties: {},
});

const blankSsh: SshTunnel = { host: "", port: 22, user: "", auth: "password", key_path: null };

// uma linha do formulário: rótulo à esquerda, campo(s) à direita
// (fora do componente: definido dentro, o React recriaria os inputs a cada tecla)
function F({ label, children }: { label?: string; children: React.ReactNode }) {
  return (
    <>
      <span className="f-label">{label}</span>
      <div className="f-field">{children}</div>
    </>
  );
}

const MASK = "********";

/** senha: se já existe no cofre, mostra ******** até o usuário focar para trocar */
function PasswordField({ value, saved, onChange }: { value: string; saved: boolean; onChange(v: string): void }) {
  const [editing, setEditing] = useState(false);
  const masked = saved && !editing && value === "";
  return (
    <input className="grow" type="password" autoComplete="new-password"
      value={masked ? MASK : value}
      placeholder={saved ? t.passwordKeptHint : ""}
      title={saved ? t.passwordKeptHint : undefined}
      onFocus={() => setEditing(true)}
      onBlur={() => setEditing(false)}
      onChange={(e) => onChange(e.target.value)} />
  );
}

export default function ConnectionDialog({ initial, drivers, onSave, onClose }: Props) {
  const usable = drivers.filter((d) => d.available);
  const [c, setC] = useState<ConnectionConfig>(initial ?? blank(usable[0] ?? drivers[0]));
  const [password, setPassword] = useState("");
  const [sshPassword, setSshPassword] = useState("");
  // desmarcar e marcar de novo não perde o que foi digitado
  const [sshKeep, setSshKeep] = useState<SshTunnel>(initial?.ssh ?? blankSsh);
  const [url, setUrl] = useState("");
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [testing, setTesting] = useState(false);
  const profiles = useProfiles();
  const [newProfile, setNewProfile] = useState(false);
  const drv = drivers.find((d) => d.kind === c.driver);
  const isDb2i = c.driver === "db2i";
  const setProp = (k: string, v: string) => {
    const properties = { ...c.properties };
    if (v.trim()) properties[k] = v; else delete properties[k];
    set({ properties });
  };
  const set = (p: Partial<ConnectionConfig>) => { setC({ ...c, ...p }); setMsg(null); };

  const setSsh = (p: Partial<SshTunnel>) => {
    const ssh = { ...(c.ssh ?? sshKeep), ...p };
    setSshKeep(ssh);
    set({ ssh });
  };
  const pickKey = async () => {
    const f = await openFile({ multiple: false, directory: false });
    if (typeof f === "string") setSsh({ key_path: f });
  };

  const changeDriver = (kind: DriverKind) => {
    const d = drivers.find((x) => x.kind === kind)!;
    set({ driver: kind, port: d.default_port, host: d.file_based ? "" : c.host || "localhost" });
  };

  // nome que veio da última URL: enquanto o usuário não o mudar, acompanha a URL nova
  const urlName = useRef<string | null>(null);
  const urlPw = useRef<string | null>(null);
  const fromUrl = async () => {
    try {
      const r = await api.parseUrl(url);
      const keepName = !!c.name && c.name !== urlName.current;
      urlName.current = r.cfg.name;
      setC({ ...r.cfg, id: c.id, name: keepName ? c.name : r.cfg.name, folder: c.folder, profile_id: c.profile_id, save_password: c.save_password });
      setMsg(null);
      // a senha da URL anterior não fica no formulário (a digitada à mão fica, se a URL não trouxer outra)
      if (r.password) setPassword(r.password);
      else if (urlPw.current !== null && password === urlPw.current) setPassword("");
      urlPw.current = r.password ?? null;
      setUrl("");
      setMsg(null);
    } catch (e) { setMsg({ ok: false, text: String(e) }); }
  };

  const final = () => ({ ...c, name: c.name.trim() || `${drv?.label} ${c.host || c.database}`.trim() });

  /** `emptyPw`: sem senha digitada nem no cofre, testa com a senha vazia (servidor
   *  trust/peer), como o Enter vazio no pedido de senha do Conectar */
  const test = async (trust?: string, emptyPw = false) => {
    setTesting(true);
    setMsg(null);
    try {
      const r = await api.testConnection(final(), emptyPw ? "" : password || undefined, sshPassword || undefined, trust);
      setMsg({ ok: true, text: `${t.testOk}: ${r.version}` });
    } catch (e) {
      const m = String(e);
      // servidor SSH novo: pergunta e repete aceitando a chave
      if (isHostKey(m)) {
        setTesting(false);
        const fp = await trustHostKey(m);
        if (fp) return await test(fp, emptyPw);
        return;
      }
      if (m === PASSWORD_REQUIRED && !emptyPw) return await test(trust, true);
      const text = m === SSH_PASSWORD_REQUIRED ? (c.ssh?.auth === "key" ? t.cdNeedSshPassphrase : t.cdNeedSshPassword)
        : m.startsWith(UNREACHABLE) ? unreachableText(m, c)
        : emptyPw ? `${t.cdTestEmptyPw}\n${m}` : m;
      setMsg({ ok: false, text });
    } finally { setTesting(false); }
  };

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    // nada de conexão vazia: SQLite precisa do arquivo; os outros, de servidor e usuário
    const missing = c.driver === "sqlite" ? (!c.database.trim() ? t.cdNeedFile : null)
      : !c.host.trim() ? t.cdNeedHost : !c.user.trim() ? t.cdNeedUser : null;
    if (missing) { setMsg({ ok: false, text: missing }); return; }
    onSave(final(), password || undefined, sshPassword || undefined);
  };

  return (
    <div className="overlay" onMouseDown={onClose}>
      <form className="dialog wide conn-dialog" onMouseDown={(e) => e.stopPropagation()} onSubmit={submit}>
        <h3>{initial ? t.edit : t.newConnection}</h3>
        <div className="form">
          <F label={t.urlShort}>
            <input className="grow" value={url} placeholder="jdbc:as400://host/LIB  |  postgres://user@host:5432/db"
              onChange={(e) => setUrl(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); fromUrl(); } }} />
            <button type="button" disabled={!url.trim()} onClick={fromUrl}>{t.fill}</button>
          </F>

          <div className="f-section">{t.secConnection}</div>
          <F label={t.driver}>
            <Select className="grow" value={c.driver} onChange={(e) => changeDriver(e.target.value as DriverKind)}>
              <optgroup label={t.driversReady}>
                {drivers.filter((d) => d.available).map((d) => <option key={d.kind} value={d.kind}>{d.label}</option>)}
              </optgroup>
              <optgroup label={t.driverPending}>
                {drivers.filter((d) => !d.available).map((d) => (
                  <option key={d.kind} value={d.kind} disabled={d.kind !== c.driver}>{d.label}</option>
                ))}
              </optgroup>
            </Select>
          </F>
          <F label={t.name}>
            <input className="grow" value={c.name} onChange={(e) => set({ name: e.target.value })} autoFocus />
          </F>
          {!drv?.file_based && (
            <F label={t.host}>
              <input className="grow" value={c.host} onChange={(e) => set({ host: e.target.value })} />
              <span className="f-inline">{t.port}</span>
              <input className="port" type="number" value={c.port ?? ""}
                placeholder={drv?.default_port == null ? (isDb2i && c.ssh ? "8471" : t.portAuto) : ""}
                onChange={(e) => set({ port: e.target.value ? Number(e.target.value) : null })} />
            </F>
          )}
          {isDb2i ? (
            <>
              <F label={t.libraries}>
                <input className="grow" value={c.properties.libraries ?? ""} placeholder="APP, WEBSITE"
                  onChange={(e) => setProp("libraries", e.target.value.toUpperCase())} />
              </F>
              <F label={t.naming}>
                <Select className="grow" value={c.properties.naming ?? "sql"} onChange={(e) => setProp("naming", e.target.value === "sql" ? "" : e.target.value)}>
                  <option value="sql">{t.namingSql}</option>
                  <option value="system">{t.namingSystem}</option>
                </Select>
              </F>
            </>
          ) : (
            <F label={drv?.file_based ? t.file : t.database}>
              <input className="grow" value={c.database} placeholder={drv?.file_based ? "/caminho/arquivo.db" : ""}
                onChange={(e) => set({ database: e.target.value })} />
            </F>
          )}

          {!drv?.file_based && (
            <>
              <div className="f-section">{t.secAuth}</div>
              <F label={t.user}>
                <input className="grow" value={c.user} onChange={(e) => set({ user: e.target.value })} />
              </F>
              <F label={t.password}>
                <PasswordField value={password} saved={!!initial && initial.save_password}
                  onChange={(v) => { setPassword(v); setMsg(null); }} />
              </F>
            </>
          )}

          <div className="f-section">{t.secGeneral}</div>
          <F label={t.profile}>
            <Select className="type" value={c.profile_id && profiles.some((x) => x.id === c.profile_id) ? c.profile_id : ""}
              style={{ color: profiles.find((x) => x.id === c.profile_id)?.color || undefined }}
              onChange={(e) => (e.target.value === "+" ? setNewProfile(true) : set({ profile_id: e.target.value || null }))}>
              <option value="">{t.profNoneOpt}</option>
              {profiles.map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
              <option value="+">{t.profNewOpt}</option>
            </Select>
            <span className="f-inline">{t.folder}</span>
            <input className="grow" value={c.folder ?? ""} onChange={(e) => set({ folder: e.target.value.trim() || null })} />
          </F>
          <F>
            <label className="check">
              <input type="checkbox" checked={c.read_only} onChange={(e) => set({ read_only: e.target.checked })} />
              {t.readOnly}
            </label>
          </F>

          {!drv?.file_based && (
            <>
              <div className="f-section">{t.secSsh}</div>
              <F>
                <label className="check">
                  <input type="checkbox" checked={!!c.ssh} onChange={(e) => set({ ssh: e.target.checked ? sshKeep : null })} />
                  {t.sshUse}
                </label>
              </F>
              {c.ssh && (
                <>
                  <F label={t.sshServer}>
                    <input className="grow" value={c.ssh.host} placeholder={t.sshHostPh}
                      onChange={(e) => setSsh({ host: e.target.value.trim() })} />
                    <span className="f-inline">{t.port}</span>
                    <input className="port" type="number" value={c.ssh.port}
                      onChange={(e) => setSsh({ port: Number(e.target.value) || 22 })} />
                  </F>
                  <F label={t.user}>
                    <input className="grow" value={c.ssh.user} onChange={(e) => setSsh({ user: e.target.value.trim() })} />
                  </F>
                  <F label={t.sshAuth}>
                    <Select className="grow" value={c.ssh.auth} onChange={(e) => setSsh({ auth: e.target.value as SshAuth })}>
                      <option value="password">{t.sshAuthPassword}</option>
                      <option value="key">{t.sshAuthKey}</option>
                      <option value="agent">{t.sshAuthAgent}</option>
                    </Select>
                  </F>
                  {c.ssh.auth === "key" && (
                    <F label={t.sshKeyFile}>
                      <input className="grow" value={c.ssh.key_path ?? ""} placeholder={t.sshKeyDefault}
                        onChange={(e) => setSsh({ key_path: e.target.value.trim() || null })} />
                      <button type="button" onClick={pickKey}>{t.sshPick}</button>
                    </F>
                  )}
                  {c.ssh.auth !== "agent" && (
                    <F label={c.ssh.auth === "key" ? t.sshPassphrase : t.sshPassword}>
                      <PasswordField value={sshPassword} saved={!!(initial?.ssh && initial.save_password)}
                        onChange={(v) => { setSshPassword(v); setMsg(null); }} />
                    </F>
                  )}
                  <F>
                    <span className="f-inline" style={{ flex: 1, minWidth: 0 }}>{t.sshHint}{isDb2i ? ` ${t.sshDb2iPort}` : ""}</span>
                  </F>
                </>
              )}
            </>
          )}
        </div>
        {msg && <div className={msg.ok ? "msg ok" : "msg err"}>{msg.text}</div>}
        <div className="buttons">
          <button type="button" disabled={testing || !drv?.available} onClick={() => test()}>
            {testing ? <><Spinner size={11} /> {t.testing}</> : t.test}
          </button>
          <span className="grow" />
          <button type="button" onClick={onClose}>{t.cancel}</button>
          <button type="submit" className="primary">{t.save}</button>
        </div>
      </form>
      {newProfile && <ProfileDialog onDone={(p) => { setNewProfile(false); if (p) set({ profile_id: p.id }); }} />}
    </div>
  );
}

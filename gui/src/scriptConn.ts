// Conexão de cada script salvo (caminho do .sql -> id da conexão), como no DBeaver:
// ao abrir o script ele já vem com a conexão em que foi usado.
const KEY = "scriptConn";

function all(): Record<string, string> {
  try { return JSON.parse(localStorage.getItem(KEY) ?? "{}"); } catch { return {}; }
}

export function scriptConn(path: string): string | null {
  return all()[path] ?? null;
}

export function setScriptConn(path: string, connId: string | null) {
  const a = all();
  if ((a[path] ?? null) === connId) return;
  if (connId) a[path] = connId; else delete a[path];
  localStorage.setItem(KEY, JSON.stringify(a));
}

/** script renomeado: a conexão vai junto */
export function moveScriptConn(from: string, to: string) {
  const a = all();
  if (!(from in a)) return;
  a[to] = a[from];
  delete a[from];
  localStorage.setItem(KEY, JSON.stringify(a));
}

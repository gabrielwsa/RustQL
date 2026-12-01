# RustQL

Cliente SQL desktop em Rust + Tauri 2 (frontend React/TypeScript), inspirado nas funcionalidades do DBeaver.
O mapa de funcionalidades está em [docs/FUNCIONALIDADES.md](docs/FUNCIONALIDADES.md).

Bancos: Db2 for IBM i (AS/400, driver próprio em Rust puro), PostgreSQL, MySQL, MariaDB, SQL Server e SQLite.

## Instalar

Baixe o pacote da sua distro em [Releases](../../releases/latest):

| Sistema | Arquivo | Instalar |
|---|---|---|
| Arch | `rustql-X-1-x86_64.pkg.tar.zst` | `sudo pacman -U rustql-*.pkg.tar.zst` |
| Debian, Ubuntu, Mint… | `rustql_X_amd64.deb` | `sudo apt install ./rustql_*.deb` |
| Fedora, openSUSE… | `rustql-X-1.x86_64.rpm` | `sudo dnf install ./rustql-*.rpm` |
| Qualquer distro | `rustql_X_amd64.AppImage` | `chmod +x rustql_*.AppImage` e abrir |

Os arquivos são conferíveis pelo `SHA256SUMS` do release.

## Atualizações

O RustQL procura uma versão nova nos releases do GitHub 5 s depois de abrir e a cada 4 h (pré-lançamentos
`X.Y.Z-algo` são ignorados). Havendo uma, aparece **Atualizar para X** na barra de status; também dá para
verificar em Configurações > Sobre. Todo download é conferido com o `SHA256SUMS` do release; se não conferir,
é descartado.

| Instalado como | O que acontece |
|---|---|
| AppImage | baixa a nova ao lado da atual, troca o arquivo e abre de novo (sem senha) |
| pacote do Arch (pacman) | baixa o `.pkg.tar.zst` e instala com `pkexec pacman -U` (pede a senha do sistema) |
| `.deb` (apt) | baixa e instala com `pkexec apt-get install` |
| `.rpm` (dnf, zypper ou rpm) | baixa e instala com `pkexec dnf install` / `zypper install` / `rpm -U` |
| compilado à mão / build de desenvolvimento | só avisa (**Nova versão X - baixar**) e abre a página do release |

Com conexões abertas, scripts abertos ou alterações no grid não gravadas, o app pede confirmação antes de reiniciar.
Para testar o fluxo: `RUSTQL_UPDATE_API` / `RUSTQL_UPDATE_SITE` apontam para um servidor de teste,
`RUSTQL_UPDATE_CURRENT` finge outra versão instalada e `APPIMAGE` força o modo AppImage (também no build de desenvolvimento).

## Lançar uma versão

A tag define a versão; o workflow `.github/workflows/release.yml` compila no Ubuntu 22.04, roda os testes
e publica deb, rpm, AppImage e o pacote do Arch no release da tag.

```sh
git tag -a v0.2.0 -m "RustQL v0.2.0" && git push origin v0.2.0
```

## Estrutura

```
core/              crate sem GUI e sem banco
  src/model.rs     conexões (e leitura de URL), objetos do navegador, valores e resultados
  src/driver.rs    traits Driver / Session / CancelHandle + registro de drivers
  src/store.rs     conexões salvas (~/.config/dbviwear/connections.json, sem senhas)
  src/sql.rs       divisor de scripts SQL (strings, comentários, $tag$)
drivers/           um módulo por banco, cada um atrás de uma feature
  src/postgres.rs  tokio-postgres
  src/mysql.rs     mysql_async (MySQL e MariaDB)
  src/sqlite.rs    rusqlite (SQLite embutido)
  tests/live.rs    roteiro único contra bancos reais
gui/
  src-tauri/       app Tauri: comandos, sessões abertas, cofre de senhas (keyring)
  src/             React: navegador, diálogo de conexão, editor (CodeMirror), grid
docs/              mapa de funcionalidades
```

## Rodar

```sh
cd gui && npm install && npm run tauri dev
```

## Testes

```sh
cargo test -p dbviwear-core -p dbviwear-drivers       # SQLite roda sempre

# PostgreSQL e MariaDB descartáveis em docker
docker run -d --rm --name dbviwear-test-pg -e POSTGRES_PASSWORD=test -p 127.0.0.1:55432:5432 postgres:16-alpine
docker run -d --rm --name dbviwear-test-my -e MARIADB_ROOT_PASSWORD=test -e MARIADB_DATABASE=app -p 127.0.0.1:53306:3306 mariadb:11
DBVIWEAR_TEST_PG=postgres://postgres:test@127.0.0.1:55432/postgres \
DBVIWEAR_TEST_MY=mysql://root:test@127.0.0.1:53306/app \
  cargo test -p dbviwear-drivers -- --nocapture

cargo test -p dbviwear-gui -- --ignored               # cofre de senhas real da sessão
```

## Atalhos

| Atalho | Ação |
|---|---|
| Ctrl+Enter | executa a seleção ou a instrução sob o cursor |
| Alt+X | executa o script inteiro |
| Ctrl+/ | comenta a linha |
| duplo clique na conexão | conecta |
| duplo clique na tabela | ver dados |

## Adicionar um banco

1. Novo módulo em `drivers/src/` implementando `Driver`, `Session` e `CancelHandle`, atrás de uma feature.
2. Registrar em `drivers::register_all`.
3. Acrescentar o caso em `drivers/tests/live.rs` (o roteiro `scenario` já cobre tipos, paginação, navegador, DDL, erro e cancelamento).

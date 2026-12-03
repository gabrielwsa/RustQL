# Funcionalidades de referência (DBeaver CE 26.2.5.1)

Levantamento feito sobre a instalação local do DBeaver (`/usr/lib/dbeaver/plugins`, 369 bundles OSGi).
O DBeaver é Java/Eclipse RCP; cada recurso é declarado no `plugin.xml` de um bundle, com os rótulos no
`plugin.properties`. O catálogo bruto (comandos, views, editores e páginas de preferência por bundle)
está em [`dbeaver-catalog.json`](dbeaver-catalog.json).

Evidência REA: inventário do `org.jkiss.dbeaver.ui.editors.sql_1.0.191` (sha256 `93256dfb…f574f5`,
630 entradas, 547 classes) — `ev_e8fffe16…` / pai `ev_0d1e9c85…`. O REA não decompila bytecode Java;
o mapeamento de funcionalidades veio dos descritores declarativos, não de execução.

Isto é referência de **o que** o DBeaver faz. Não copiamos código nem textos dele; a implementação aqui é própria, em Rust.

## Legenda
- [x] feito no esqueleto
- [ ] pendente — fase indicada entre colchetes

## 1. Conexões (`ui.editors.connection`, `registry`)
- [x] Cadastro de conexões salvo em JSON (equivalente ao `data-sources.json`)
- [x] Pastas no navegador
- [x] Perfis de conexão do usuário (nome, cor, política de alteração: confirmar / bloquear / permitir) em `profiles.json`; bloqueio aplicado também no backend; migração única dos tipos Dev/Test/Prod antigos; importação do DBeaver associa por nome do perfil
- [x] Somente leitura aplicado na sessão (PG/MySQL: transação read only; SQLite: arquivo aberto read-only)
- [x] Senha no cofre do sistema (Secret Service / Keychain / Credential Manager), nunca no JSON; pede a senha quando não há
- [x] Testar conexão (mostra a versão do servidor)
- [x] Preencher a partir de URL (`postgres://…`, `mysql://…`, `sqlite:///…`, prefixo `jdbc:` aceito)
- [x] [F2] Túnel SSH (russh, `gui/src-tauri/src/tunnel.rs`): senha / chave (com passphrase) / ssh-agent, alias do ~/.ssh/config, known_hosts com confirmação de servidor novo, senha SSH no cofre (`id:ssh`); Db2 for i com túnel usa porta fixa (8471)
- [ ] [F3] Perfis de rede, SSL/TLS, proxy
- [x] Confirmar antes de executar instruções que alteram dados em conexões Prod
- [ ] [F3] Timeouts, auto-commit, isolamento de transação

## 2. Drivers (`ext.*` — 53 bancos no DBeaver)
Contrato em `core/src/driver.rs` (`Driver` + `Session` + `CancelHandle`); drivers no crate `drivers/`, um por feature.
- [x] PostgreSQL (`tokio-postgres`; tipos: numeric, json, uuid, datas, arrays, enums, domains). TLS pendente [F2]
- [x] MySQL / MariaDB (`mysql_async`). TLS pendente [F2]
- [x] SQLite (`rusqlite`, SQLite embutido)
- [x] [F2] SQL Server (`tiberius`, TLS por rustls; cancelar reabre a sessão — limite do tiberius 0.13)
- [ ] [F2] DuckDB, ClickHouse
- [ ] [F3] Oracle (`oracle` crate, precisa do Instant Client), Db2 (ODBC)

Lista do DBeaver para referência: altibase, athena, bigquery, cdata, clickhouse, cloudflare.d1, cubrid, dameng,
databend, databricks, db2 (LUW, i, z/OS), denodo, derby, doris, duckdb, exasol, firebird, gaussdb, gbase8s, generic (JDBC),
greenplum, greptime, h2, hana, hive, hsqldb, informix, iotdb, kingbase, manticore, mimer, mssql, mysql, netezza,
oceanbase, ocient, oracle, phoenix, postgresql, snowflake, spanner, sqlite, starrocks, teradata, tidb, tidblake,
timeplus, trino, vertica, wmi, yashandb.

## 3. Navegador de objetos (`ui.navigator`, `model`)
- [x] Árvore lazy: schemas/bancos > tabelas, views, funções, procedures, sequências > colunas, índices
- [x] Atualizar a árvore da conexão
- [x] Ver dados (abre aba com SELECT e executa) e DDL de tabela/view/função/sequência
- [x] [F2] Filtro de objetos (texto sobre os nós carregados + schemas/bibliotecas visíveis por conexão, `schema_filter` com `*`)
- [x] [F2] Editor de entidade: propriedades, colunas, índices, constraints, FKs, referências, triggers, DDL (somente leitura; Db2 for i sem validação em servidor real)
- [x] [F2] Criar / renomear / excluir objetos (gerando o script antes): menu "..." do navegador — novo schema, nova tabela (grade de colunas com PK), renomear/excluir/esvaziar tabela, excluir view, nova/renomear/excluir coluna, novo/excluir índice; preview do SQL exato (`core::ddlgen`), copiar, abrir no editor ou executar (confirma em prod e ao excluir). Testado em PG/MariaDB/SQLite (`drivers/tests/ddl_live.rs`); Db2 for i só testes unitários (sem RENAME COLUMN, que o IBM i não tem)
- [ ] [F3] Projetos, scripts vinculados a conexão, "Link with editor"

## 4. Editor SQL (`ui.editors.sql`)
- [x] Abas de script, conexão por aba
- [x] Executar instrução sob o cursor ou seleção (Ctrl+Enter)
- [x] Executar script inteiro (Alt+X) com divisor que respeita strings, comentários e `$tag$`
- [x] Log de execução
- [x] CodeMirror 6: realce por dialeto (PG/MySQL/MariaDB/SQLite), dobra, colchetes, comentar (Ctrl+/), busca, autocompletar de palavras-chave
- [x] Cancelar consulta em execução (PG: cancel request; MySQL: KILL QUERY; SQLite: interrupt)
- [x] [F2] Autocompletar com metadados (schemas, tabelas/views, colunas sob demanda, aliases de FROM/JOIN; Db2 for i só carrega as bibliotecas da conexão e as citadas no texto; palavras-chave por dialeto, inclusive Db2)
- [x] [F2] Formatar SQL (Ctrl+Shift+F, seleção ou tudo, palavras-chave em maiúsculas; LIB/ARQUIVO preservado)
- [x] [F2] Variáveis `${var}` (pedidas antes de executar, ignoradas em strings/comentários)
- [x] [F2] Templates (sel, selc, ins, upd, del, crt, join; Db2 for i: ffr, vct; do usuário em `templates.json` com gerenciador); parâmetros `:param` (texto/literal/NULL por parâmetro, ignora `::tipo` e `:=`)
- [x] [F2] Explain plan (Ctrl+Shift+E; PG JSON com Analisar, MySQL/MariaDB JSON, SQLite QUERY PLAN; aba "Plano" em árvore ou texto; Db2 for i ainda não)
- [x] [F2] Múltiplos resultados em abas (Alt+X: uma aba por conjunto de resultados); "executar em nova aba" (Ctrl+\)
- [x] [F3] Salvar/abrir scripts em disco (Ctrl+S, Ctrl+Shift+S, Ctrl+O)
- [x] Atalhos de teclado configuráveis (Configurações > Atalhos: gravar combinação, conflitos por área, restaurar padrão; `gui/src/keymap.ts`, CodeMirror reconfigurado)
- [x] [F3] Histórico de consultas (Query Manager): `history.jsonl`, até 5000, busca, Ctrl+H, senhas mascaradas
- [ ] [F3] Saída do servidor (RAISE NOTICE / DBMS_OUTPUT)

## 5. Editor de dados / grid (`ui.editors.data`)
- [x] Grid de resultados com tipos e NULL
- [x] Grid virtualizado (testado com 5000 linhas), "buscar mais" / "buscar tudo"
- [x] [F2] Contar linhas
- [x] [F2] Digitar sobre a célula começa a editar (substitui o valor; F2/Enter mantém); células alteradas em âmbar até Ctrl+S; Esc desfaz a célula alterada selecionada
- [x] [F2] Edição inline, adicionar / duplicar / excluir linha, set NULL, salvar / descartar, gerar script das mudanças (tabela única com PK ou UNIQUE NOT NULL; uma transação, exceto Db2 for i)
- [x] [F2] Filtro e ordenação por coluna, filtro por valor (=, <>, >, <, LIKE, IS NULL, IS NOT NULL): no servidor na aba de dados (WHERE/ORDER BY), no cliente nos resultados do editor SQL; "Remover todos os filtros"
- [x] [F2] Clique no cabeçalho seleciona a coluna (Ctrl soma, Shift intervalo); ordenar pelo botão no cabeçalho ou pelos menus
- [x] [F2] Menu de contexto como o do DBeaver (grupos, submenus, atalhos): editar célula, definir NULL, definir padrão (DEFAULT), data/hora atual, gerar UUID, copiar da linha de cima/de baixo, desfazer célula; linha (adicionar, adicionar antes, duplicar, desfazer, excluir); copiar nome(s) da coluna e número(s) da linha; colar (Ctrl+V, TSV); menu próprio no cabeçalho da coluna
- [x] [F2] Colunas: esconder, mostrar todas, esconder colunas sem dados, ajustar largura ao conteúdo, ir para coluna
- [x] [F2] Valor novo como DEFAULT ou CURRENT_TIMESTAMP/DATE/TIME por dialeto (lista fechada; SQLite: coluna DEFAULT fica fora do INSERT)
- [x] [F2] Copiar como (CSV, TSV, SQL INSERT, JSON, Markdown)
- [x] [F2] Visão registro (linha vertical), painel de valor (texto/JSON/hex)
- [ ] [F3] Painel de valor: XML formatado e imagem
- [ ] [F3] Navegar por FK (referências), cores por linha

## 6. Transferência de dados (`data.transfer`)
Formatos de exportação no DBeaver: CSV, XML, DbUnit, JSON, HTML, Markdown, SQL, TXT (+ XLSX via `data.office`).
- [x] [F2] Exportar resultado / tabela para CSV, JSON, SQL, Markdown, XLSX (tabela: "Ver dados" + "todas as linhas")
- [ ] [F3] Importar CSV para tabela
- [ ] [F3] Copiar tabela entre conexões (banco → banco)

## 7. Outros módulos do DBeaver (fase 3+ ou fora de escopo)
- [x] Atualização pelo app (releases do GitHub; AppImage, pacman, apt, dnf/zypper/rpm) e Configurações > Sobre
- [x] ERD — diagrama a partir de FKs (tabela + vizinhas ou schema inteiro, até 60 tabelas)
- [ ] Comparação simples de estrutura (`cmp.simple`)
- [ ] Sessões e locks do servidor (`ui.editors.session`, `ui.editors.locks`)
- [ ] Dashboards de métricas (`ui.dashboard`)
- [ ] Tarefas agendadas e dump/restore nativo (`tasks.*`)
- [ ] Busca de objetos e de dados (`ui.search`)
- [ ] Assistente de IA (`ui.ai`) — provavelmente fora de escopo
- [ ] Git (`team.git.ui`), GIS (`data.gis`) — fora de escopo

## Fases
- **F1 — utilizável no dia a dia:** cofre de senhas, PostgreSQL + MySQL + SQLite, CodeMirror, cancelar, grid virtualizado com paginação. **Concluída.**
- **F2 — paridade com o uso comum do DBeaver:** SSH, SQL Server, autocompletar, edição de dados, filtros, exportação, editor de entidade.
- **F3 — avançado:** importação, ERD, comparação, sessões, histórico.

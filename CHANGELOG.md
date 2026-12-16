# Novidades / Novedades

<!--
Uma seção por versão, a mais nova em cima: "## X.Y.Z - AAAA-MM-DD", depois "### pt" e
"### es" e (opcional) "### en". Dentro: "#### título" e "- item". O app lê este arquivo (Configurações > Sobre >
Ver novidades) e o release do GitHub usa a seção da versão como notas.
-->

## 0.1.44 - 2026-12-16

### pt
#### Ajustes de segurança
- regras do modo somente leitura revisadas no SQL Server
#### Melhorias e correções
- MariaDB 10.x com "Somente leitura" volta a executar consultas
- "Buscar mais" em views e JOINs do MySQL não repete nem perde linhas
- "Contar linhas" funciona com JOIN de colunas repetidas, CTE e colunas sem nome
- o verificador do editor não marca mais COLLATE, N'texto', unidades de data, colunas de sistema e afins como coluna inexistente
- SQL Server em somente leitura aceita DECLARE e procedimentos de consulta (sp_help, sp_helptext, sp_columns...)
- erro de collation do MySQL mostra uma dica de como resolver

### es
#### Ajustes de seguridad
- reglas del modo solo lectura revisadas en SQL Server
#### Mejoras y correcciones
- MariaDB 10.x con "Solo lectura" vuelve a ejecutar consultas
- "Buscar más" en vistas y JOINs de MySQL no repite ni pierde filas
- "Contar filas" funciona con JOIN de columnas repetidas, CTE y columnas sin nombre
- el verificador del editor ya no marca COLLATE, N'texto', unidades de fecha, columnas de sistema y similares como columna inexistente
- SQL Server en solo lectura acepta DECLARE y procedimientos de consulta (sp_help, sp_helptext, sp_columns...)
- el error de collation de MySQL muestra una pista de cómo resolverlo

### en
#### Security fixes
- read-only rules revised for SQL Server
#### Improvements and fixes
- MariaDB 10.x with "Read-only" runs queries again
- "Fetch more" on MySQL views and JOINs no longer repeats or misses rows
- "Count rows" works with JOINs with repeated column names, CTEs and unnamed columns
- the editor checker no longer flags COLLATE, N'text', date units, system columns and similar as missing columns
- read-only SQL Server accepts DECLARE and lookup procedures (sp_help, sp_helptext, sp_columns...)
- MySQL collation errors show a hint on how to fix them

## 0.1.43 - 2026-12-16

### pt
#### Correção no MySQL
- comparar texto com colunas de views (LIKE, =) não dá mais "Illegal mix of collations": a conexão usa a collation padrão do servidor, como o DBeaver

### es
#### Corrección en MySQL
- comparar texto con columnas de vistas (LIKE, =) ya no da "Illegal mix of collations": la conexión usa la collation por defecto del servidor, como DBeaver

### en
#### MySQL fix
- comparing text with view columns (LIKE, =) no longer fails with "Illegal mix of collations": the connection uses the server's default collation, like DBeaver

## 0.1.42 - 2026-12-16

### pt
#### CLOB e BLOB grandes no IBM i
- colunas CLOB/BLOB acima de 32 KB mostram o conteúdo no grid em vez de [LOB]

### es
#### CLOB y BLOB grandes en IBM i
- las columnas CLOB/BLOB de más de 32 KB muestran el contenido en la grilla en vez de [LOB]

### en
#### Large CLOB and BLOB on IBM i
- CLOB/BLOB columns over 32 KB show their content in the grid instead of [LOB]

## 0.1.41 - 2026-12-15

### pt
#### Correção
- colar texto com quebra de linha nos campos WHERE e ORDER BY não joga mais o cursor para o começo

### es
#### Corrección
- pegar texto con saltos de línea en los campos WHERE y ORDER BY ya no lleva el cursor al inicio

### en
#### Fix
- pasting text with line breaks into the WHERE and ORDER BY fields no longer moves the cursor to the start

## 0.1.40 - 2026-12-15

### pt
#### Código de procedures e funções mais rápido
- abrir o código usa uma conexão separada: não espera mais a consulta que está rodando
- no IBM i, se o servidor demorar mais de 8 s para gerar o código (objeto em uso), o app mostra o código do catálogo, sem precisar cancelar nada

### es
#### Código de procedimientos y funciones más rápido
- abrir el código usa una conexión aparte: ya no espera la consulta que está corriendo
- en IBM i, si el servidor tarda más de 8 s en generar el código (objeto en uso), la app muestra el código del catálogo, sin tener que cancelar nada

### en
#### Faster procedure and function code
- opening code uses a separate connection: it no longer waits for the running query
- on IBM i, if the server takes more than 8 s to generate the code (object in use), the app shows the code from the catalog, no need to cancel anything

## 0.1.39 - 2026-12-15

### pt
#### Ajustes de segurança
- reforço do modo somente leitura e dos perfis Bloquear/Confirmar em todos os bancos
- busca rápida (Ctrl+K) e filtros mais protegidos contra textos maliciosos
#### Melhorias e correções
- o editor pergunta antes de UPDATE/DELETE sem WHERE (Configurações > Comportamento)
- aviso na barra de status quando a conexão está ocupada com outra consulta
- erros ao alterar colunas e propriedades aparecem na tela e o que não foi aplicado continua pendente
- "Buscar mais" mais rápido e sem repetir nem perder linhas
- correções no autocompletar, nas pastas, na importação do DBeaver e no preenchimento por URL

### es
#### Ajustes de seguridad
- refuerzo del modo solo lectura y de los perfiles Bloquear/Confirmar en todas las bases
- búsqueda rápida (Ctrl+K) y filtros más protegidos contra textos maliciosos
#### Mejoras y correcciones
- el editor pregunta antes de UPDATE/DELETE sin WHERE (Configuración > Comportamiento)
- aviso en la barra de estado cuando la conexión está ocupada con otra consulta
- los errores al modificar columnas y propiedades aparecen en pantalla y lo no aplicado sigue pendiente
- "Buscar más" más rápido y sin repetir ni perder filas
- correcciones en el autocompletado, las carpetas, la importación de DBeaver y el llenado por URL

### en
#### Security fixes
- stronger read-only mode and Block/Confirm profiles on every database
- quick search (Ctrl+K) and filters better protected against malicious input
#### Improvements and fixes
- the editor asks before UPDATE/DELETE without WHERE (Settings > Behavior)
- status bar notice when the connection is busy with another query
- errors when changing columns and properties show on screen and what wasn't applied stays pending
- faster "Fetch more" with no repeated or missing rows
- fixes in autocomplete, folders, DBeaver import and fill from URL

## 0.1.38 - 2026-12-15

### pt
#### Pastas para conexões e scripts
- crie pastas com nome e cor para organizar conexões e scripts (botão de pasta no topo de cada painel)
- "Mover para pasta..." no menu de cada conexão e script; excluir uma pasta só tira os itens dela, nada é apagado
#### Ctrl+K encontra funções e procedures
- a busca rápida também lista funções e procedures; Enter abre o código
#### Indicador ao abrir código
- ao abrir o código de uma função, procedure ou objeto aparece um indicador de carregamento na árvore e na barra de status
- cliques repetidos no mesmo objeto enquanto carrega não fazem outra consulta
#### Rotinas externas no IBM i
- funções e procedures em RPG/CL sem código SQL mostram a linguagem e o programa em vez de uma aba vazia

### es
#### Carpetas para conexiones y scripts
- cree carpetas con nombre y color para organizar conexiones y scripts (botón de carpeta arriba de cada panel)
- "Mover a carpeta..." en el menú de cada conexión y script; eliminar una carpeta solo saca sus elementos, nada se borra
#### Ctrl+K encuentra funciones y procedimientos
- la búsqueda rápida también lista funciones y procedimientos; Enter abre el código
#### Indicador al abrir código
- al abrir el código de una función, procedimiento u objeto aparece un indicador de carga en el árbol y en la barra de estado
- los clics repetidos en el mismo objeto mientras carga no hacen otra consulta
#### Rutinas externas en IBM i
- las funciones y procedimientos en RPG/CL sin código SQL muestran el lenguaje y el programa en vez de una pestaña vacía

### en
#### Folders for connections and scripts
- create named, colored folders to organize connections and scripts (folder button at the top of each panel)
- "Move to folder..." in every connection and script menu; deleting a folder only moves its items out, nothing is deleted
#### Ctrl+K finds functions and procedures
- quick search also lists functions and procedures; Enter opens their code
#### Indicator while opening code
- opening the code of a function, procedure or object shows a loading indicator in the tree and the status bar
- repeated clicks on the same object while it loads don't run another query
#### External routines on IBM i
- RPG/CL functions and procedures without SQL code show their language and program instead of an empty tab

## 0.1.37 - 2026-12-15

### pt
#### Aviso ao fechar sem salvar
- fechar uma aba com alterações não salvas (Ctrl+W, X, clique do meio, fechar outras) pede confirmação

### es
#### Aviso al cerrar sin guardar
- cerrar una pestaña con cambios sin guardar (Ctrl+W, X, clic del medio, cerrar otras) pide confirmación

### en
#### Warning when closing unsaved tabs
- closing a tab with unsaved changes (Ctrl+W, X, middle click, close others) asks for confirmation

## 0.1.36 - 2026-12-15

### pt
#### Aba ativa em destaque
- a aba selecionada ganha sombra e parece estar acima das outras

### es
#### Pestaña activa destacada
- la pestaña seleccionada tiene sombra y parece estar por encima de las demás

### en
#### Highlighted active tab
- the selected tab casts a shadow and looks raised above the others

## 0.1.35 - 2026-12-15

### pt
#### Ícones centralizados e moldura unida à aba
- ícones sempre centralizados nos botões (fonte de ícones embutida com a largura certa)
- com a moldura do perfil, a aba ativa se une à borda do editor

### es
#### Íconos centrados y marco unido a la pestaña
- íconos siempre centrados en los botones (fuente de íconos incluida con el ancho correcto)
- con el marco del perfil, la pestaña activa se une al borde del editor

### en
#### Centered icons and frame joined to the tab
- icons always centered in buttons (bundled icon font with the right width)
- with the profile frame, the active tab joins the editor border

## 0.1.34 - 2026-12-15

### pt
#### Painel lateral, moldura de produção e Ctrl+K melhor
- Log e Histórico num painel lateral do editor (botões no fim da barra), fora das abas de resultado; histórico agrupado por dia
- perfis da conexão em moldura: borda e faixa no topo do editor com o nome do perfil e o servidor (Configurações > Perfis > Estilo)
- Ctrl+K aceita SCHEMA.NOME (o schema vira etiqueta) e mostra as colunas da tabela selecionada
- abas de resultado com a contagem de linhas; abas do editor com a cor da conexão e bolinha de não salvo
- navegador com filtro por tipo (Tabelas, Views, Rotinas) e tabelas favoritas no topo
- tela inicial com os scripts recentes

### es
#### Panel lateral, marco de producción y Ctrl+K mejor
- Log e Historial en un panel lateral del editor (botones al final de la barra), fuera de las pestañas de resultado; historial agrupado por día
- perfiles de la conexión en marco: borde y franja arriba del editor con el nombre del perfil y el servidor (Configuración > Perfiles > Estilo)
- Ctrl+K acepta ESQUEMA.NOMBRE (el esquema se vuelve etiqueta) y muestra las columnas de la tabla seleccionada
- pestañas de resultado con la cantidad de filas; pestañas del editor con el color de la conexión y punto de no guardado
- navegador con filtro por tipo (Tablas, Vistas, Rutinas) y tablas favoritas arriba
- pantalla inicial con los scripts recientes

### en
#### Side panel, production frame and better Ctrl+K
- Log and History in an editor side panel (buttons at the end of the toolbar), out of the result tabs; history grouped by day
- connection profiles as a frame: border and top strip on the editor with the profile name and server (Settings > Profiles > Style)
- Ctrl+K accepts SCHEMA.NAME (the schema becomes a tag) and shows the columns of the selected table
- result tabs with the row count; editor tabs with the connection color and an unsaved dot
- navigator with a type filter (Tables, Views, Routines) and favorite tables on top
- start screen with recent scripts

## 0.1.33 - 2026-12-14

### pt
#### Arrastar colunas ao vivo
- ao arrastar o cabeçalho, a coluna troca de lugar na hora e fica destacada, como as abas

### es
#### Arrastrar columnas en vivo
- al arrastrar el encabezado, la columna cambia de lugar al instante y queda resaltada, como las pestañas

### en
#### Live column dragging
- dragging a header moves the column in place right away and highlights it, like tabs

## 0.1.32 - 2026-12-14

### pt
#### Inglês e barra do editor alinhada
- interface em inglês (Configurações > Geral > Idioma)
- ícones da barra do editor com o mesmo tamanho e centralizados

### es
#### Inglés y barra del editor alineada
- interfaz en inglés (Configuración > General > Idioma)
- íconos de la barra del editor con el mismo tamaño y centrados

### en
#### English and aligned editor toolbar
- English interface (Settings > General > Language)
- editor toolbar icons with the same size and centered

## 0.1.31 - 2026-12-14

### pt
#### Verificação do SQL, barra do editor nova e salvar direto
- editor SQL sublinha erros enquanto digita: tabela ou coluna que não existe, aspa sem fechar, parêntese sem par, vírgula sobrando
- nomes de tabelas e colunas ficam em cache no disco; antes de acusar, confere no banco
- barra do editor: botão Executar com setinha (nova aba, script, seleção, plano) e ícones agrupados
- guardar script da pasta Scripts grava direto, sem perguntar onde
- cursor com mais destaque; menus e dicas de erro se destacam do fundo
- setinhas de menu fecham ao clicar de novo

### es
#### Verificación del SQL, barra del editor nueva y guardar directo
- el editor SQL subraya errores mientras escribe: tabla o columna que no existe, comilla sin cerrar, paréntesis sin par, coma de más
- los nombres de tablas y columnas quedan en caché en disco; antes de marcar, confirma en la base
- barra del editor: botón Ejecutar con flecha (nueva pestaña, script, selección, plan) e íconos agrupados
- guardar un script de la carpeta Scripts graba directo, sin preguntar dónde
- cursor más destacado; menús y avisos de error se destacan del fondo
- las flechas de menú cierran al hacer clic de nuevo

## 0.1.30 - 2026-12-14

### pt
#### Correção do formato do cursor
- trocar o cursor (bloco, linha ou sublinhado) agora tem efeito no editor e nos campos WHERE/ORDER BY

### es
#### Corrección del formato del cursor
- cambiar el cursor (bloque, línea o subrayado) ahora tiene efecto en el editor y en los campos WHERE/ORDER BY

## 0.1.29 - 2026-12-14

### pt
#### Cursor configurável, edição múltipla e linhas modificadas
- escolha do cursor do editor (bloco, linha ou sublinhado), também nos campos WHERE/ORDER BY
- Ctrl+D seleciona a próxima ocorrência para editar várias de uma vez, como no VS Code
- margem do editor SQL marca linhas novas, alteradas e apagadas em relação ao arquivo salvo
- botão Recarregar mostra o atalho configurado

### es
#### Cursor configurable, edición múltiple y líneas modificadas
- elección del cursor del editor (bloque, línea o subrayado), también en los campos WHERE/ORDER BY
- Ctrl+D selecciona la siguiente coincidencia para editar varias a la vez, como en VS Code
- el margen del editor SQL marca líneas nuevas, cambiadas y borradas respecto al archivo guardado
- el botón Recargar muestra el atajo configurado

## 0.1.28 - 2026-12-14

### pt
#### Busca nova no editor, abas reordenáveis e colunas na ordem da tabela
- Ctrl+F do editor SQL abre um popup no canto, com contador, opções em ícones e substituir recolhível
- abas podem ser reordenadas arrastando
- autocompletar mostra as colunas na ordem da tabela

### es
#### Búsqueda nueva en el editor, pestañas reordenables y columnas en el orden de la tabla
- Ctrl+F del editor SQL abre un popup en la esquina, con contador, opciones en íconos y reemplazar plegable
- las pestañas se pueden reordenar arrastrando
- el autocompletado muestra las columnas en el orden de la tabla

## 0.1.27 - 2026-12-14

### pt
#### Fontes à escolha e arquivo de fora aberto como cópia
- escolha da fonte da interface e da fonte do editor SQL, separadas (Ubuntu, Fira Code, Inter e as instaladas no sistema)
- arquivo .sql aberto de fora da pasta de scripts vira uma cópia em Scripts; o original não muda ao salvar

### es
#### Fuentes a elección y archivo externo abierto como copia
- elección de la fuente de la interfaz y de la fuente del editor SQL, separadas (Ubuntu, Fira Code, Inter y las instaladas en el sistema)
- un archivo .sql abierto fuera de la carpeta de scripts se vuelve una copia en Scripts; el original no cambia al guardar

## 0.1.26 - 2026-12-14

### pt
#### Botão do meio não cola mais no editor
- fechar abas com o botão do meio não cola texto no editor SQL

### es
#### El botón del medio ya no pega en el editor
- cerrar pestañas con el botón del medio no pega texto en el editor SQL

## 0.1.25 - 2026-12-10

### pt
#### Menu de linha sem repetição
- a seta de "Adicionar linha" mostra só Duplicar e Excluir linha

### es
#### Menú de fila sin repetición
- la flecha de "Agregar fila" muestra solo Duplicar y Eliminar fila

## 0.1.24 - 2026-12-10

### pt
#### Duplicar linha e barra do grid mais enxuta
- duplicar linha (Ctrl+D): nova linha com os mesmos dados da selecionada
- "Adicionar linha" com seta: duplicar e excluir linha no mesmo botão
- Visão registro e Painel de valor como dois ícones
- Contar linhas foi para o rodapé, junto do total
- botões da barra do grid maiores

### es
#### Duplicar fila y barra del grid más compacta
- duplicar fila (Ctrl+D): nueva fila con los mismos datos de la seleccionada
- "Agregar fila" con flecha: duplicar y eliminar fila en el mismo botón
- Vista registro y Panel de valor como dos íconos
- Contar filas pasó al pie, junto al total
- botones de la barra del grid más grandes

## 0.1.23 - 2026-12-09

### pt
#### Segurança de Produção e somente leitura, paginação pela chave e ajustes de tela
- Produção/somente leitura barram escrita escondida atrás de espaço Unicode, comentário com CR, U&"..." e funções como dblink
- PostgreSQL somente leitura não pode ser desligado com SET; MySQL somente leitura recusa SET GLOBAL, FLUSH e afins
- WHERE da aba de dados e do Exportar que grava pede a confirmação de Produção e não roda sozinho ao reabrir o app
- "Buscar mais" no MySQL e no SQLite continua pela chave primária (sem repetir nem pular linhas)
- PostgreSQL fecha o cursor parado em 3 s; erro do usuário com código de queda não derruba a sessão
- editor de colunas mantém as alterações que não rodaram e mostra o erro
- Linhas por busca limitado a 10-10.000; "+N linhas" grande pede confirmação
- diálogo de conexão com SSH rola e mostra o resultado do Testar
- pastas com / ficam aninhadas; atalho já usado pergunta se deve trocar
- SQL Server: banco da conexão como nó na árvore; PRINT e RAISERROR nas mensagens
- importação do DBeaver pula arquivo ruim e não duplica conexões
- Novidades mostra só as 5 últimas versões

### es
#### Seguridad de Producción y solo lectura, paginación por la clave y ajustes de pantalla
- Producción/solo lectura bloquean escritura escondida detrás de espacio Unicode, comentario con CR, U&"..." y funciones como dblink
- PostgreSQL solo lectura no se puede desactivar con SET; MySQL solo lectura rechaza SET GLOBAL, FLUSH y similares
- WHERE de la pestaña de datos y de Exportar que escribe pide la confirmación de Producción y no se ejecuta solo al reabrir la app
- "Buscar más" en MySQL y SQLite continúa por la clave primaria (sin repetir ni saltar filas)
- PostgreSQL cierra el cursor inactivo en 3 s; error del usuario con código de caída no tumba la sesión
- el editor de columnas mantiene los cambios que no se ejecutaron y muestra el error
- Filas por búsqueda limitado a 10-10.000; "+N filas" grande pide confirmación
- el diálogo de conexión con SSH se desplaza y muestra el resultado de Probar
- carpetas con / quedan anidadas; atajo ya usado pregunta si cambiarlo
- SQL Server: base de la conexión como nodo en el árbol; PRINT y RAISERROR en los mensajes
- la importación de DBeaver salta el archivo malo y no duplica conexiones
- Novedades muestra solo las 5 últimas versiones

## 0.1.22 - 2026-12-04

### pt
#### Buscar mais sem refazer a consulta e correções do teste ponta a ponta
- "+N linhas" e rolagem infinita continuam de onde pararam, sem refazer a consulta, em todos os bancos
- total de linhas só pelo botão Contar linhas
- erros do editor SQL numa faixa vermelha; a aba Log não abre sozinha
- barra do grid compacta: as opções que não cabem vão para o menu "..."
- fechar a última aba ou desconectar com transação aberta pergunta Commit / Rollback
- proteção de Produção e somente leitura mais forte (escrita escondida em literais, funções que alteram dados)
- divisão de scripts: colunas chamadas begin/delimiter, ALTER TABLE em várias linhas, blocos do SQL Server, GO n
- conexão caída reconhecida pelo código do erro; PostgreSQL não segura travas ao paginar
- SQL Server: money exato, UNION com limite rápido, outros bancos do servidor na árvore
- PostgreSQL: arrays aparecem como text[]
- "Buscar tudo" pede confirmação em resultados grandes; filtro das linhas carregadas mais rápido
- aba de dados ordena pela chave primária; Recarregar volta à primeira página; Linhas por busca + Enter recarrega
- exportar/copiar tabela: filtro conferido antes de rodar e cópia entre bancos sem reler a origem
- editor de colunas aplica tudo ou nada; coluna nova começa como texto
- diagrama ER: schemas grandes em grade e zoom até caber

### es
#### Buscar más sin rehacer la consulta y correcciones de la prueba de punta a punta
- "+N filas" y el desplazamiento infinito continúan donde quedaron, sin rehacer la consulta, en todas las bases
- total de filas solo con el botón Contar filas
- errores del editor SQL en una franja roja; la pestaña Log no se abre sola
- barra del grid compacta: las opciones que no caben van al menú "..."
- cerrar la última pestaña o desconectar con transacción abierta pregunta Commit / Rollback
- protección de Producción y solo lectura más estricta (escritura escondida en literales, funciones que modifican datos)
- división de scripts: columnas llamadas begin/delimiter, ALTER TABLE en varias líneas, bloques de SQL Server, GO n
- conexión caída reconocida por el código del error; PostgreSQL no retiene bloqueos al paginar
- SQL Server: money exacto, UNION con límite rápido, otras bases del servidor en el árbol
- PostgreSQL: los arrays aparecen como text[]
- "Buscar todo" pide confirmación en resultados grandes; filtro de las filas cargadas más rápido
- la pestaña de datos ordena por la clave primaria; Recargar vuelve a la primera página; Filas por búsqueda + Enter recarga
- exportar/copiar tabla: filtro revisado antes de ejecutar y copia entre bases sin releer el origen
- el editor de columnas aplica todo o nada; la columna nueva empieza como texto
- diagrama ER: schemas grandes en cuadrícula y zoom hasta caber

## 0.1.21 - 2026-12-04

### pt
#### Copiar sem aspas, autocompletar visível e novidades no app
- copiar do grid leva só o dado bruto: sem aspas, sem os espaços de preenchimento e sem quebra de linha no fim
- WHERE/ORDER BY: depois do autocompletar o campo rola até o cursor
- novidades de cada versão em Configurações > Sobre; abrem sozinhas na primeira vez que uma versão nova é aberta
- rolagem infinita volta a funcionar depois de Recarregar ou filtrar
- abas em segundo plano não ficam mais buscando páginas sozinhas (o "Executando..." ao voltar para a aba)

### es
#### Copiar sin comillas, autocompletar visible y novedades en la app
- copiar del grid lleva solo el dato: sin comillas, sin los espacios de relleno y sin salto de línea al final
- WHERE/ORDER BY: después del autocompletar el campo se desplaza hasta el cursor
- novedades de cada versión en Configuración > Acerca de; se abren solas la primera vez que se abre una versión nueva
- el desplazamiento infinito vuelve a funcionar después de Recargar o filtrar
- las pestañas en segundo plano ya no buscan páginas solas (el "Ejecutando..." al volver a la pestaña)

## 0.1.20 - 2026-12-04

### pt
#### Conexão caída não reconecta sozinha, rolagem infinita e ajustes no grid
- conexão caiu ou foi desconectada: fecha a sessão, descarrega as abas dessa conexão e só volta pelo botão Conectar; ao conectar, carrega só a aba visível
- rolagem infinita no grid (Configurações > Comportamento)
- aba Histórico com botão de fechar
- erro da aba de dados só na faixa de baixo do grid
- célula de FK não passa mais por cima do cabeçalho ao rolar

### es
#### La conexión caída no se reconecta sola, desplazamiento infinito y ajustes en el grid
- conexión caída o desconectada: cierra la sesión, descarga las pestañas de esa conexión y solo vuelve con el botón Conectar; al conectar, carga solo la pestaña visible
- desplazamiento infinito en el grid (Configuración > Comportamiento)
- pestaña Historial con botón de cerrar
- error de la pestaña de datos solo en la franja de abajo del grid
- la celda de FK ya no pasa por encima del encabezado al desplazar

## 0.1.19 - 2026-12-04

### pt
#### Ctrl+L para o WHERE, nomes de coluna inteiros e atualizar pelo Sobre
- Ctrl+L leva ao WHERE da aba de dados (atalho configurável, mostrado no campo)
- nome da coluna sempre inteiro no cabeçalho; o tipo cede espaço antes
- botão de baixar/reiniciar a atualização também em Configurações > Sobre
- bolinha da aba alinhada ao texto

### es
#### Ctrl+L para el WHERE, nombres de columna completos y actualizar desde Acerca de
- Ctrl+L lleva al WHERE de la pestaña de datos (atajo configurable, mostrado en el campo)
- nombre de la columna siempre completo en el encabezado; el tipo cede espacio antes
- botón de descargar/reiniciar la actualización también en Configuración > Acerca de
- punto de la pestaña alineado con el texto

## 0.1.18 - 2026-12-04

### pt
#### Célula de FK
- valor à esquerda e botão da tabela referenciada à direita

### es
#### Celda de FK
- valor a la izquierda y botón de la tabla referenciada a la derecha

## 0.1.17 - 2026-12-04

### pt
#### Tabela carregada
- bolinha verde/cinza nas abas e na árvore: tabela carregada ou ainda não

### es
#### Tabla cargada
- punto verde/gris en las pestañas y en el árbol: tabla cargada o todavía no

## 0.1.16 - 2026-12-04

### pt
#### Grid
- botão na célula de FK para abrir a tabela referenciada

### es
#### Grid
- botón en la celda de FK para abrir la tabla referenciada

## 0.1.15 - 2026-12-04

### pt
#### Correções do teste ponta a ponta e abas que não recarregam
- abas abertas ficam carregadas: trocar de aba não refaz a consulta nem perde o editor e o resultado
- grid grava dentro da transação aberta no editor (SAVEPOINT), sem COMMIT nem ROLLBACK do trabalho do usuário
- perfil bloqueado/confirmar e Produção: escrita detectada no texto todo, por dialeto; WHERE/ORDER BY da aba de dados não aceitam outra instrução
- divisão de instruções: UPDATE/SET em várias linhas, WITH...INSERT, BEGIN...END, DELIMITER, GO
- PostgreSQL: arrays com aspas, infinity, datas fora do limite, JSON exato, várias instruções, cancelar só a consulta em curso
- MySQL/SQL Server/SQLite: somente leitura mais forte, limite de linhas, money exato, linhas afetadas, avisos no Log
- cópia entre bancos: bit(1), unsigned, data zero, TIME, arrays, fusos
- tela: Cancelar nas Configurações, aba ativa visível, erro de conexão com o motivo, renomear script

### es
#### Correcciones de la prueba de punta a punta y pestañas que no recargan
- las pestañas abiertas quedan cargadas: cambiar de pestaña no rehace la consulta ni pierde el editor y el resultado
- el grid graba dentro de la transacción abierta en el editor (SAVEPOINT), sin COMMIT ni ROLLBACK del trabajo del usuario
- perfil bloqueado/confirmar y Producción: escritura detectada en todo el texto, por dialecto; WHERE/ORDER BY de la pestaña de datos no aceptan otra instrucción
- división de instrucciones: UPDATE/SET en varias líneas, WITH...INSERT, BEGIN...END, DELIMITER, GO
- PostgreSQL: arrays con comillas, infinity, fechas fuera de rango, JSON exacto, varias instrucciones, cancelar solo la consulta en curso
- MySQL/SQL Server/SQLite: solo lectura más estricto, límite de filas, money exacto, filas afectadas, avisos en el Log
- copia entre bases: bit(1), unsigned, fecha cero, TIME, arrays, zonas horarias
- pantalla: Cancelar en Configuración, pestaña activa visible, error de conexión con el motivo, renombrar script

## 0.1.14 - 2026-12-03

### pt
#### Ctrl+K volta a buscar no MySQL e no Db2 for i
- MySQL: a busca falhava e a conexão sumia dos resultados
- Db2 for i: respeita o filtro de bibliotecas da conexão e, sem filtro, deixa de fora as do sistema (Q*, SYS*)
- conexão ocupada espera 2 s antes de ser pulada

### es
#### Ctrl+K vuelve a buscar en MySQL y en Db2 for i
- MySQL: la búsqueda fallaba y la conexión desaparecía de los resultados
- Db2 for i: respeta el filtro de bibliotecas de la conexión y, sin filtro, deja fuera las del sistema (Q*, SYS*)
- conexión ocupada espera 2 s antes de saltarla

## 0.1.13 - 2026-12-03

### pt
#### Editar estrutura da tabela e propriedades
- aba Colunas do editor de tabela editável: tipo e tamanho, nome, nulo, padrão e comentário; adicionar e excluir colunas, com script antes de aplicar
- aba Propriedades: duplo clique edita nome, comentário, engine/collation no MySQL e dono no PostgreSQL
- diagrama ER da tabela no próprio editor e no menu da aba
- duplo clique na aba mostra a tabela na árvore de conexões
- DECIMAL/NUMERIC e datas com a cor do tipo, não de texto
- MySQL: colunas com padrão por expressão voltam a ser editáveis no grid

### es
#### Editar estructura de la tabla y propiedades
- pestaña Columnas del editor de tabla editable: tipo y tamaño, nombre, nulo, valor por defecto y comentario; agregar y eliminar columnas, con script antes de aplicar
- pestaña Propiedades: doble clic edita nombre, comentario, engine/collation en MySQL y dueño en PostgreSQL
- diagrama ER de la tabla en el propio editor y en el menú de la pestaña
- doble clic en la pestaña muestra la tabla en el árbol de conexiones
- DECIMAL/NUMERIC y fechas con el color del tipo, no de texto
- MySQL: columnas con valor por defecto por expresión vuelven a ser editables en el grid

## 0.1.12 - 2026-12-03

### pt
#### Diagrama ER, reabrir abas fechadas e conexão da aba no rodapé
- diagrama ER pelas chaves estrangeiras: de uma tabela (com as ligadas) ou do schema inteiro
- Ctrl+W volta para a última aba usada; Ctrl+Shift+T e botão para reabrir abas fechadas
- rodapé mostra usuário@host:porta e o nome da conexão da aba ativa
- selo FK no cabeçalho e marca nas células de chave estrangeira
- Ctrl+clique só abre tabela em nomes, não em palavras-chave
- busca da árvore de conexões fica fixa ao rolar

### es
#### Diagrama ER, reabrir pestañas cerradas y conexión de la pestaña en el pie
- diagrama ER por las claves foráneas: de una tabla (con las relacionadas) o del schema entero
- Ctrl+W vuelve a la última pestaña usada; Ctrl+Shift+T y botón para reabrir pestañas cerradas
- el pie muestra usuario@host:puerto y el nombre de la conexión de la pestaña activa
- sello FK en el encabezado y marca en las celdas de clave foránea
- Ctrl+clic solo abre tabla en nombres, no en palabras clave
- la búsqueda del árbol de conexiones queda fija al desplazar

## 0.1.11 - 2026-12-03

### pt
#### Colunas fixas, cores por tipo, script novo pela conexão e perfis mais simples
- grid: fixar colunas à esquerda; colunas escondidas e fixadas guardadas por tabela
- dados coloridos pelo tipo (número, texto, booleano, data, binário), desligável em Configurações
- clique direito na conexão: Novo script SQL já nela
- confirmações aceitam Enter e cancelam com Esc
- fundo do perfil mais forte e ajustável (5-60%)
- perfis em Configurações: clique na linha edita e grava sozinho

### es
#### Columnas fijas, colores por tipo, script nuevo desde la conexión y perfiles más simples
- grid: fijar columnas a la izquierda; columnas ocultas y fijadas guardadas por tabla
- datos coloreados por tipo (número, texto, booleano, fecha, binario), desactivable en Configuración
- clic derecho en la conexión: Nuevo script SQL ya en ella
- las confirmaciones aceptan Enter y cancelan con Esc
- fondo del perfil más fuerte y ajustable (5-60%)
- perfiles en Configuración: clic en la fila edita y graba solo

## 0.1.10 - 2026-12-03

### pt
#### Buscar mais, menus e scripts
- "Buscar mais" carrega +N linhas (N = linhas por busca)
- menu de contexto fecha ao clicar fora ou quando a janela perde o foco
- script salvo lembra a conexão em que foi usado
- abas: fechar todas à esquerda / à direita

### es
#### Buscar más, menús y scripts
- "Buscar más" carga +N filas (N = filas por búsqueda)
- el menú contextual se cierra al hacer clic fuera o cuando la ventana pierde el foco
- el script guardado recuerda la conexión en la que se usó
- pestañas: cerrar todas a la izquierda / a la derecha

## 0.1.9 - 2026-12-03

### pt
#### Grid e editor mais fluidos, transação no Db2 for i e colunas geradas
- WHERE/ORDER BY como mini editor SQL (cores, parênteses, desfazer, autocompletar)
- grid: nº da linha fixo ao rolar para o lado, arrastar colunas, largura e ordem guardadas por tabela, células gravadas piscam em verde
- colunas geradas pelo banco só leitura; salvar no Db2 for i dentro de transação
- erros com frase curta (SQLCODE/SQLSTATE comuns)
- JOIN ... ON sugere a condição pela chave estrangeira
- duplo clique junto de parênteses seleciona o conteúdo

### es
#### Grid y editor más fluidos, transacción en Db2 for i y columnas generadas
- WHERE/ORDER BY como mini editor SQL (colores, paréntesis, deshacer, autocompletar)
- grid: nº de fila fijo al desplazar a los lados, arrastrar columnas, ancho y orden guardados por tabla, celdas grabadas parpadean en verde
- columnas generadas por la base solo lectura; guardar en Db2 for i dentro de transacción
- errores con frase corta (SQLCODE/SQLSTATE comunes)
- JOIN ... ON sugiere la condición por la clave foránea
- doble clic junto a paréntesis selecciona el contenido

## 0.1.8 - 2026-12-01

### pt
#### Abas
- barra de abas sem scrollbar; roda do mouse rola para o lado; aba ativa sempre visível
- lista de todas as abas com busca (Ctrl+Shift+A)
- Ctrl+Tab / Ctrl+Shift+Tab para próxima e anterior

### es
#### Pestañas
- barra de pestañas sin scrollbar; la rueda del mouse desplaza a los lados; pestaña activa siempre visible
- lista de todas las pestañas con búsqueda (Ctrl+Shift+A)
- Ctrl+Tab / Ctrl+Shift+Tab para siguiente y anterior

## 0.1.7 - 2026-12-01

### pt
#### Reabrir onde parou, ID virtual e faixa de erro no grid
- abas, textos, cursor e conexões abertas voltam ao reabrir o app
- tabela sem chave primária: escolher colunas como ID virtual para editar
- erros do grid numa faixa acima do rodapé
- executar com a conexão fechada pergunta, conecta e executa
- clique numa célula destaca a linha inteira
- botão direito na aba: copiar nome, SELECT, DDL, exportar, fechar as outras

### es
#### Reabrir donde quedó, ID virtual y franja de error en el grid
- pestañas, textos, cursor y conexiones abiertas vuelven al reabrir la app
- tabla sin clave primaria: elegir columnas como ID virtual para editar
- errores del grid en una franja encima del pie
- ejecutar con la conexión cerrada pregunta, conecta y ejecuta
- clic en una celda resalta la fila entera
- clic derecho en la pestaña: copiar nombre, SELECT, DDL, exportar, cerrar las otras

## 0.1.6 - 2026-12-01

### pt
#### Listas no tema do app e cursor em bloco
- listas de escolha escuras, com teclado e grupos
- editor SQL: cursor em bloco como no terminal
- grid com cantos retos e destaque no cabeçalho e nos números das linhas

### es
#### Listas en el tema de la app y cursor en bloque
- listas de selección oscuras, con teclado y grupos
- editor SQL: cursor en bloque como en la terminal
- grid con esquinas rectas y resaltado en el encabezado y en los números de fila

## 0.1.5 - 2026-12-01

### pt
#### Transação no Db2 for i ao copiar tabela
- exportar para outro banco sempre com transação; no IBM i confere o journal da tabela
- botão de nova versão maior na barra de status

### es
#### Transacción en Db2 for i al copiar tabla
- exportar a otra base siempre con transacción; en IBM i revisa el journal de la tabla
- botón de nueva versión más grande en la barra de estado

## 0.1.4 - 2026-12-01

### pt
#### Exportar tabela e busca em todos os schemas
- exportar tabela/view para arquivo (CSV, XLSX, JSON, SQL, Markdown) ou para outra conexão
- busca do navegador procura em todos os schemas/bibliotecas
- consulta executando: tempo decorrido e cancelar
- painel de valor: formato Automático/Texto/JSON/XML por coluna
- autocompletar de colunas no WHERE e ORDER BY
- Ctrl+G: busca aproximada de coluna

### es
#### Exportar tabla y búsqueda en todos los schemas
- exportar tabla/vista a archivo (CSV, XLSX, JSON, SQL, Markdown) o a otra conexión
- la búsqueda del navegador busca en todos los schemas/bibliotecas
- consulta ejecutando: tiempo transcurrido y cancelar
- panel de valor: formato Automático/Texto/JSON/XML por columna
- autocompletar de columnas en WHERE y ORDER BY
- Ctrl+G: búsqueda aproximada de columna

## 0.1.3 - 2026-12-01

### pt
#### Instrução da linha sem ;, executar seleção e total de linhas
- Ctrl+Enter executa só a instrução do cursor mesmo sem `;`
- executar só o selecionado (Ctrl+Shift+Enter)
- rodapé: Recarregar em destaque e total de linhas sempre visível

### es
#### Instrucción de la línea sin ;, ejecutar selección y total de filas
- Ctrl+Enter ejecuta solo la instrucción del cursor aun sin `;`
- ejecutar solo lo seleccionado (Ctrl+Shift+Enter)
- pie: Recargar destacado y total de filas siempre visible

## 0.1.2 - 2026-12-01

### pt
#### Ctrl+clique abre tabela no editor e cores do SQL
- Ctrl+clique em TABELA, SCHEMA.TABELA ou LIB/ARQ abre a tabela
- cores do SQL mais fortes e realce completo no Db2 for i
- aba Log com botão de fechar

### es
#### Ctrl+clic abre tabla en el editor y colores del SQL
- Ctrl+clic en TABLA, SCHEMA.TABLA o LIB/ARCH abre la tabla
- colores del SQL más fuertes y resaltado completo en Db2 for i
- pestaña Log con botón de cerrar

## 0.1.1 - 2026-12-01

### pt
#### Grid estilo DBeaver e painel de scripts
- grid: edição em várias células, linhas novas em verde e excluídas em vermelho, F4/Ctrl+clique abre a tabela da chave estrangeira
- painel Scripts na barra lateral (Ctrl+S grava) e F3 para buscar scripts

### es
#### Grid estilo DBeaver y panel de scripts
- grid: edición en varias celdas, filas nuevas en verde y eliminadas en rojo, F4/Ctrl+clic abre la tabla de la clave foránea
- panel Scripts en la barra lateral (Ctrl+S graba) y F3 para buscar scripts

## 0.1.0 - 2026-12-01

### pt
#### Primeira versão
- atualização automática pelos releases do GitHub

### es
#### Primera versión
- actualización automática por los releases de GitHub

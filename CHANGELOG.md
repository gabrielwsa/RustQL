# Novidades / Novedades

<!--
Uma seção por versão, a mais nova em cima: "## X.Y.Z - AAAA-MM-DD", depois "### pt" e
"### es" e (opcional) "### en". Dentro: "#### título" e "- item". O app lê este arquivo (Configurações > Sobre >
Ver novidades) e o release do GitHub usa a seção da versão como notas.
-->

## 0.1.58 - 2026-12-29

### pt
#### Grid
- chave única aparece como uma chave vermelha no cabeçalho, ao lado da chave dourada da PK

### es
#### Grilla
- la clave única aparece como una llave roja en el encabezado, junto a la llave dorada de la PK

### en
#### Grid
- unique keys show as a red key in the header, next to the gold PK key

## 0.1.57 - 2026-12-29

### pt
#### Grid
- data/hora atual mostra o valor (dia, hora ou os dois conforme a coluna) em vez de CURRENT_TIMESTAMP
- depois de salvar, as linhas ficam no lugar até recarregar, com os valores como o banco gravou (id automático, DEFAULT, hora do servidor)
- selo UQ no cabeçalho das colunas de chave única (UNIQUE ou índice único), junto com a chave da PK

### es
#### Grilla
- fecha/hora actual muestra el valor (día, hora o ambos según la columna) en vez de CURRENT_TIMESTAMP
- después de guardar, las filas quedan en su lugar hasta recargar, con los valores como los grabó la base (id automático, DEFAULT, hora del servidor)
- sello UQ en el encabezado de las columnas de clave única (UNIQUE o índice único), junto con la llave de la PK

### en
#### Grid
- current date/time shows the value (day, time or both depending on the column) instead of CURRENT_TIMESTAMP
- after saving, rows stay in place until you reload, with the values as the database stored them (auto id, DEFAULT, server time)
- UQ badge in the header of unique key columns (UNIQUE or unique index), next to the PK key

## 0.1.56 - 2026-12-22

### pt
#### Segurança
- atualizações assinadas: o app só instala uma versão nova se a assinatura do pacote bater
- TRUNCATE, DROP e ALTER TABLE ... DROP COLUMN perguntam antes de executar, como UPDATE/DELETE sem WHERE (que voltou a perguntar)
- conexão somente leitura recusa direto, sem perguntar antes
#### Conexão
- senha recusada reconhecida pelo código do banco em todos os drivers; MySQL 8 com usuário inexistente também pede a senha de novo
- diálogo de senha fecha com Esc e bloqueia o app atrás dele
- erros do MySQL/MariaDB começam com "Error" em espanhol e inglês
#### Editor
- verificador não marca mais aspa sem fechar em 'C:\' fora do MySQL nem em "a\"b" no MySQL
#### Interno
- código reorganizado (tela principal, grid de resultados e camada do backend) sem mudar o comportamento

### es
#### Seguridad
- actualizaciones firmadas: la app solo instala una versión nueva si la firma del paquete coincide
- TRUNCATE, DROP y ALTER TABLE ... DROP COLUMN preguntan antes de ejecutar, como UPDATE/DELETE sin WHERE (que volvió a preguntar)
- una conexión de solo lectura rechaza directo, sin preguntar antes
#### Conexión
- contraseña rechazada reconocida por el código de la base en todos los drivers; MySQL 8 con usuario inexistente también pide la contraseña de nuevo
- el diálogo de contraseña se cierra con Esc y bloquea la app detrás
- los errores de MySQL/MariaDB empiezan con "Error" en español e inglés
#### Editor
- el verificador ya no marca comilla sin cerrar en 'C:\' fuera de MySQL ni en "a\"b" en MySQL
#### Interno
- código reorganizado (pantalla principal, grilla de resultados y capa del backend) sin cambiar el comportamiento

### en
#### Security
- signed updates: the app only installs a new version if the package signature matches
- TRUNCATE, DROP and ALTER TABLE ... DROP COLUMN ask before running, like UPDATE/DELETE without WHERE (which asks again)
- a read-only connection refuses right away, without asking first
#### Connection
- rejected password recognized by the database error code in every driver; MySQL 8 with a missing user also asks for the password again
- the password dialog closes with Esc and blocks the app behind it
- MySQL/MariaDB errors start with "Error" in Spanish and English
#### Editor
- the checker no longer flags an unclosed quote in 'C:\' outside MySQL or in "a\"b" on MySQL
#### Internal
- code reorganized (main screen, results grid and backend layer) without changing behavior

## 0.1.55 - 2026-12-22

### pt
#### Idiomas
- mensagens do banco e do app (erros, DDL de rotinas montado pelo catálogo, ALTER, edição e cópia de dados, túnel SSH, exportação) seguem o idioma escolhido em espanhol e inglês
- exemplo do perfil em Configurações e erro do plano de execução traduzidos; senha incorreta em espanhol volta a pedir a senha

### es
#### Idiomas
- los mensajes de la base y de la app (errores, DDL de rutinas armado por el catálogo, ALTER, edición y copia de datos, túnel SSH, exportación) siguen el idioma elegido en español e inglés
- ejemplo del perfil en Configuración y error del plan de ejecución traducidos; contraseña incorrecta en español vuelve a pedir la contraseña

### en
#### Languages
- database and app messages (errors, routine DDL built from the catalog, ALTER, data editing and copy, SSH tunnel, export) follow the chosen language in Spanish and English
- profile sample in Settings and the execution plan error are translated; a wrong password in Spanish asks for the password again

## 0.1.54 - 2026-12-22

### pt
#### Configurações
- nova opção "Rolagem suave" em Aparência: desligada, a roda do mouse rola na hora, sem deslizar

### es
#### Configuración
- nueva opción "Desplazamiento suave" en Apariencia: apagada, la rueda del mouse desplaza al instante, sin deslizar

### en
#### Settings
- new "Smooth scrolling" option under Appearance: when off, the mouse wheel scrolls instantly, without gliding

## 0.1.53 - 2026-12-22

### pt
#### Editor SQL
- Ctrl+clique no nome de uma função ou procedure abre o código dela; com tabela e rotina de mesmo nome, `NOME(` abre a rotina

### es
#### Editor SQL
- Ctrl+clic en el nombre de una función o procedimiento abre su código; con tabla y rutina del mismo nombre, `NOMBRE(` abre la rutina

### en
#### SQL editor
- Ctrl+click on a function or procedure name opens its code; when a table and a routine share the name, `NAME(` opens the routine

## 0.1.52 - 2026-12-18

### pt
#### Interface
- o botão de uma ação acende por um instante quando ela é usada pelo atalho de teclado
- busca do Ctrl+K: o que deixa de corresponder esmaece e o resto desliza para o lugar
- troca de aba com moldura do perfil: a moldura abre embaixo da aba e as laterais sobem, com a sombra no mesmo ritmo
- canto direito da aba ativa alinhado com a moldura e sombra mais leve sobre a aba vizinha

### es
#### Interfaz
- el botón de una acción se ilumina un instante cuando se usa por el atajo de teclado
- búsqueda de Ctrl+K: lo que deja de coincidir se desvanece y el resto se desliza a su lugar
- cambio de pestaña con marco del perfil: el marco se abre debajo de la pestaña y los laterales suben, con la sombra al mismo ritmo
- esquina derecha de la pestaña activa alineada con el marco y sombra más suave sobre la pestaña vecina

### en
#### Interface
- an action's button lights up briefly when it is used through its keyboard shortcut
- Ctrl+K search: entries that stop matching fade out and the rest slide into place
- switching tabs with a profile frame: the frame opens under the tab and the sides rise, with the shadow in sync
- the active tab's right corner lines up with the frame and its shadow is lighter over the neighboring tab

## 0.1.51 - 2026-12-18

### pt
#### Janela
- barra de título à escolha em Aparência: a do sistema (padrão), uma própria no topo ou integrada às abas; os botões da janela ficam no lado que o KDE/GNOME usa e a janela redimensiona pelas bordas
- trocar entre a barra do sistema e a própria pede reiniciar, com o botão "Reiniciar agora"
- aviso de atualização no canto da barra de status

#### Configurações
- janela maior e telas reorganizadas em grupos, com o controle de cada opção à direita e chaves liga/desliga
- Comportamento ganhou "Linhas por busca"; Formatação SQL mostra uma prévia
- Perfis: lista com a inicial na cor do perfil e edição mais clara das alterações permitidas
- Sobre em linhas, com a ação de cada uma à direita
- opção para desligar as animações

#### Interface
- animações na troca de aba e no filtro por tipo das conexões
- cabeçalho das conexões (com recolher tudo) fica preso no topo ao rolar; novo ícone de recolher tudo
- grid não pisca mais ao voltar para uma aba

### es
#### Ventana
- barra de título a elección en Apariencia: la del sistema (predeterminada), una propia arriba o integrada a las pestañas; los botones de la ventana quedan del lado que usa KDE/GNOME y la ventana se redimensiona por los bordes
- cambiar entre la barra del sistema y la propia pide reiniciar, con el botón "Reiniciar ahora"
- aviso de actualización en la esquina de la barra de estado

#### Configuración
- ventana más grande y pantallas reorganizadas en grupos, con el control de cada opción a la derecha e interruptores
- Comportamiento ganó "Filas por búsqueda"; Formato SQL muestra una vista previa
- Perfiles: lista con la inicial en el color del perfil y edición más clara de los cambios permitidos
- Acerca de en filas, con la acción de cada una a la derecha
- opción para desactivar las animaciones

#### Interfaz
- animaciones al cambiar de pestaña y en el filtro por tipo de las conexiones
- el encabezado de las conexiones (con contraer todo) queda fijo arriba al desplazar; nuevo ícono de contraer todo
- el grid ya no parpadea al volver a una pestaña

### en
#### Window
- choose the title bar in Appearance: the system one (default), RustQL's own on top, or merged with the tabs; window buttons follow the KDE/GNOME side and the window resizes from its edges
- switching between the system bar and RustQL's own asks for a restart, with a "Restart now" button
- update notice in the corner of the status bar

#### Settings
- larger dialog and pages reorganized into groups, with each option's control on the right and toggle switches
- Behavior gained "Rows per fetch"; SQL formatting shows a preview
- Profiles: list with the initial in the profile color and clearer editing of allowed changes
- About laid out in rows, each with its action on the right
- option to turn animations off

#### Interface
- animations when switching tabs and in the connections type filter
- the connections header (with collapse all) stays pinned while scrolling; new collapse-all icon
- the grid no longer flickers when going back to a tab

## 0.1.50 - 2026-12-17

### pt
#### Correção
- arrastar a borda do painel de valor ou a largura de uma coluna não acende mais a divisória da barra lateral

### es
#### Corrección
- arrastrar el borde del panel de valor o el ancho de una columna ya no ilumina el divisor de la barra lateral

### en
#### Fix
- dragging the value panel edge or a column width no longer highlights the sidebar divider

## 0.1.49 - 2026-12-17

### pt
#### Painel de valor
- botões separados para indentar e minificar o JSON da célula

### es
#### Panel de valor
- botones separados para indentar y minificar el JSON de la celda

### en
#### Value panel
- separate buttons to indent and minify the cell's JSON

## 0.1.48 - 2026-12-17

### pt
#### Painel de valor
- o valor pode ser editado direto no painel, com cores para JSON, HTML e XML; vai para a célula ao sair do painel, trocar de célula, Ctrl+Enter ou Ctrl+S
- JSON aparece indentado para editar e é gravado do jeito que estava; um botão grava indentado ou numa linha só
- trechos de HTML aparecem renderizados (sem scripts nem conteúdo externo), com botão para ver o código
- valores de LOB cortados no IBM i não podem mais ser editados nem colados, para não gravar o texto pela metade

### es
#### Panel de valor
- el valor se puede editar directo en el panel, con colores para JSON, HTML y XML; pasa a la celda al salir del panel, cambiar de celda, Ctrl+Enter o Ctrl+S
- el JSON aparece indentado para editar y se guarda como estaba; un botón lo guarda indentado o en una sola línea
- los fragmentos de HTML se muestran renderizados (sin scripts ni contenido externo), con botón para ver el código
- los valores de LOB truncados en IBM i ya no se pueden editar ni pegar, para no guardar el texto a medias

### en
#### Value panel
- the value can be edited right in the panel, with colors for JSON, HTML and XML; it goes to the cell when leaving the panel, switching cells, Ctrl+Enter or Ctrl+S
- JSON shows indented for editing and is saved as it was; a button saves it indented or on a single line
- HTML fragments are shown rendered (no scripts or external content), with a button to see the source
- truncated LOB values on IBM i can no longer be edited or pasted, so half the text is never saved

## 0.1.47 - 2026-12-17

### pt
#### Lista de abas
- a lista de abas e a de abas fechadas abrem logo abaixo do botão, como menu, e não mais no meio da tela

### es
#### Lista de pestañas
- la lista de pestañas y la de pestañas cerradas se abren justo debajo del botón, como menú, y ya no en el centro de la pantalla

### en
#### Tab list
- the tab list and the closed tabs list open right below their button, as a menu, instead of in the middle of the screen

## 0.1.46 - 2026-12-16

### pt
#### Melhorias no editor e nos filtros
- apagar uma aspa ou parêntese recém-aberto apaga também o par fechado, inclusive no WHERE e no ORDER BY
- Ctrl+L de novo dentro do WHERE volta o foco para o grid
- Ctrl+L leva o cursor para o fim do texto do WHERE

### es
#### Mejoras en el editor y en los filtros
- borrar una comilla o paréntesis recién abierto borra también el par cerrado, incluso en WHERE y ORDER BY
- Ctrl+L otra vez dentro del WHERE devuelve el foco a la grilla
- Ctrl+L lleva el cursor al final del texto del WHERE

### en
#### Editor and filter improvements
- deleting a just-opened quote or parenthesis also deletes its closing pair, including in WHERE and ORDER BY
- Ctrl+L again inside WHERE moves focus back to the grid
- Ctrl+L puts the cursor at the end of the WHERE text

## 0.1.45 - 2026-12-16

### pt
#### Melhorias e correções
- strings E'...' do PostgreSQL não aparecem mais como "Aspa sem fechar" no editor
- SQL Server em somente leitura aceita SET NOCOUNT ON, SET TRANSACTION ISOLATION LEVEL e outras opções de sessão

### es
#### Mejoras y correcciones
- las cadenas E'...' de PostgreSQL ya no aparecen como "Comilla sin cerrar" en el editor
- SQL Server en solo lectura acepta SET NOCOUNT ON, SET TRANSACTION ISOLATION LEVEL y otras opciones de sesión

### en
#### Improvements and fixes
- PostgreSQL E'...' strings no longer show as "Unclosed quote" in the editor
- read-only SQL Server accepts SET NOCOUNT ON, SET TRANSACTION ISOLATION LEVEL and other session options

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

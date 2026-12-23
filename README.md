# RustQL

Cliente SQL desktop para Linux, inspirado no DBeaver.

Bancos: Db2 for IBM i (AS/400), PostgreSQL, MySQL, MariaDB, SQL Server e SQLite.

Este repositório só publica as versões. O código-fonte é privado.

## Instalar

Baixe o pacote da sua distro em [Releases](../../releases/latest):

| Sistema | Arquivo | Instalar |
|---|---|---|
| Arch | `rustql-X-1-x86_64.pkg.tar.zst` | `sudo pacman -U rustql-*.pkg.tar.zst` |
| Debian, Ubuntu, Mint… | `rustql_X_amd64.deb` | `sudo apt install ./rustql_*.deb` |
| Fedora, openSUSE… | `rustql-X-1.x86_64.rpm` | `sudo dnf install ./rustql-*.rpm` |
| Qualquer distro | `rustql_X_amd64.AppImage` | `chmod +x rustql_*.AppImage` e abrir |

Os arquivos são conferíveis pelo `SHA256SUMS` do release, assinado (`SHA256SUMS.sig`, Ed25519).

## Atualizações

O RustQL procura uma versão nova aqui 5 s depois de abrir e a cada 4 h. Havendo uma, aparece
**Atualizar para X** na barra de status (também em Configurações > Sobre). O app só instala se a
assinatura e o SHA256 conferirem.

As novidades de cada versão estão no [CHANGELOG.md](CHANGELOG.md) e dentro do app.
